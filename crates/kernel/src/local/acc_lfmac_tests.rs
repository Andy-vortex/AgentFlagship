//! LFMAC2: waiters for the supervisor CLI's shared `<project>.cli.lock` must not depend on whom the
//! operating system wakes. On macOS a blocking shared `flock` wakes one waiter when the exclusive
//! holder lets go and queues the rest behind it; [`cli_shared`] therefore looks again by itself.
//!
//! Nothing here races the clock: what a test decides it decides by counts (the hooks
//! [`test_cli_shared_attempt`] and [`test_cli_shared_wait`]); [`BOUND`] only keeps a broken build
//! from hanging and every place that waits on it names itself in its message.

use std::fs::{self, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use super::{FileLock, RUN_ATTEMPTS, cli_file, cli_shared, dir, test_cli_shared_attempt, test_cli_shared_wait, try_no_cli};
use crate::util;

/// Upper bound of any single wait below; a guard against hanging, never what decides a result.
const BOUND: Duration = Duration::from_secs(30);
const WAITER_THREAD: &str = "lfmac-waiter-";

enum Event {
    /// The waiter found the lock held exclusively and is about to look again.
    Waiting(usize),
    /// [`cli_shared`] returned.
    Done(usize, io::Result<FileLock>),
}

fn waiter_index() -> Option<usize> {
    std::thread::current().name()?.strip_prefix(WAITER_THREAD)?.parse().ok()
}

fn spawn_waiter(data: &Path, project: &str, idx: usize, tx: mpsc::Sender<Event>) -> std::thread::JoinHandle<()> {
    let data = data.to_path_buf();
    let project = project.to_string();
    std::thread::Builder::new()
        .name(format!("{WAITER_THREAD}{idx}"))
        .spawn(move || {
            let result = cli_shared(&data, &project);
            let _ = tx.send(Event::Done(idx, result));
        })
        .unwrap()
}

fn arm_waiting(data: &Path, project: &str, tx: mpsc::Sender<Event>) -> test_cli_shared_wait::Guard {
    test_cli_shared_wait::arm(data, project, move |_| {
        if let Some(idx) = waiter_index() {
            let _ = tx.send(Event::Waiting(idx));
        }
    })
}

fn missing(flags: &[bool]) -> Vec<usize> {
    flags.iter().enumerate().filter(|(_, f)| !**f).map(|(i, _)| i).collect()
}

/// 1 (庚): the probe holds `.cli.lock`; N waiters each look again at least once because of it;
/// the probe lets go; every guard taken is kept, and still all N get the shared lock.
#[test]
fn acc_lfmac_geng_all_waiters_get_the_shared_lock_after_the_probe_while_others_keep_it() {
    const N: usize = 8;
    let data = util::test_dir("acc-lfmac-geng");
    let project = "p_geng";
    let probe = try_no_cli(&data, project).unwrap().expect("庚-0：开始时探测方必须拿得到 .cli.lock");
    let (tx, rx) = mpsc::channel();
    let wait_hook = arm_waiting(&data, project, tx.clone());
    let handles: Vec<_> = (0..N).map(|i| spawn_waiter(&data, project, i, tx.clone())).collect();
    drop(tx);

    let mut waited = [false; N];
    while waited.iter().any(|w| !w) {
        match rx.recv_timeout(BOUND) {
            Ok(Event::Waiting(i)) => waited[i] = true,
            Ok(Event::Done(i, r)) => panic!("庚-1：探测方还拿着 .cli.lock 时共享方 #{i} 就返回了（{r:?}），它应当一直等"),
            Err(e) => {
                panic!("庚-1：探测方拿着期间，共享方 {:?} 在上界 {BOUND:?} 内一次也没有因探测方再试（没在等，{e:?}）", missing(&waited))
            }
        }
    }
    drop(probe);

    let mut guards: Vec<Option<FileLock>> = (0..N).map(|_| None).collect();
    while guards.iter().any(Option::is_none) {
        match rx.recv_timeout(BOUND) {
            Ok(Event::Waiting(_)) => {}
            // Kept, not dropped: nobody gets the lock because somebody else let it go.
            Ok(Event::Done(i, Ok(guard))) => guards[i] = Some(guard),
            Ok(Event::Done(i, Err(e))) => panic!("庚-2：探测方放手后共享方 #{i} 报错：{e}"),
            Err(e) => {
                let got: Vec<bool> = guards.iter().map(Option::is_some).collect();
                panic!(
                    "庚-2：探测方放手后，先拿到的 {:?} 都还拿着，共享方 {:?} 在上界 {BOUND:?} 内没拿到共享锁（{e:?}）",
                    got.iter().enumerate().filter(|(_, g)| **g).map(|(i, _)| i).collect::<Vec<_>>(),
                    missing(&got)
                )
            }
        }
    }
    assert!(try_no_cli(&data, project).unwrap().is_none(), "庚-3：{N} 个共享方都拿着时探测方必须拿不到");
    drop(wait_hook);
    for h in handles {
        h.join().unwrap();
    }
    drop(guards);
    assert!(try_no_cli(&data, project).unwrap().is_some(), "庚-4：所有共享方放手后探测方必须拿得到");
}

/// 2 (辛): while the probe holds `.cli.lock`, a waiter looks again more than [`RUN_ATTEMPTS`] times
/// and neither fails nor returns, and all of that is one attempt; once the probe lets go it gets it.
#[test]
fn acc_lfmac_xin_waiter_never_gives_up_while_the_probe_holds_past_run_attempts() {
    let data = util::test_dir("acc-lfmac-xin");
    let project = "p_xin";
    let probe = try_no_cli(&data, project).unwrap().expect("辛-0：开始时探测方必须拿得到 .cli.lock");
    let attempts = Arc::new(AtomicUsize::new(0));
    let attempts_cb = Arc::clone(&attempts);
    let attempt_hook = test_cli_shared_attempt::arm(&data, project, move |_| {
        attempts_cb.fetch_add(1, Ordering::SeqCst);
    });
    let (tx, rx) = mpsc::channel();
    let wait_hook = arm_waiting(&data, project, tx.clone());
    let handle = spawn_waiter(&data, project, 0, tx);

    let target = RUN_ATTEMPTS as usize + 5;
    let mut waits = 0usize;
    while waits < target {
        match rx.recv_timeout(BOUND) {
            Ok(Event::Waiting(_)) => waits += 1,
            Ok(Event::Done(_, r)) => panic!(
                "辛-1：探测方还拿着时，共享方因探测方再试 {waits} 次后返回了（{r:?}）；应当不放弃、不报错（RUN_ATTEMPTS = {RUN_ATTEMPTS}）"
            ),
            Err(e) => panic!("辛-1：探测方拿着期间，共享方因探测方再试 {waits} 次后在上界 {BOUND:?} 内不再再试（没在等，{e:?}）"),
        }
    }
    assert_eq!(attempts.load(Ordering::SeqCst), 1, "辛-2：因探测方再试不计入 I/O 重试次数，取锁尝试只能进入一次");
    drop(probe);

    let guard = loop {
        match rx.recv_timeout(BOUND) {
            Ok(Event::Waiting(_)) => {}
            Ok(Event::Done(_, Ok(guard))) => break guard,
            Ok(Event::Done(_, Err(e))) => panic!("辛-3：探测方放手后共享方报错：{e}"),
            Err(e) => panic!("辛-3：探测方放手后共享方在上界 {BOUND:?} 内没拿到共享锁（{e:?}）"),
        }
    };
    assert!(try_no_cli(&data, project).unwrap().is_none(), "辛-4：拿到之后仍与探测方互斥");
    drop(wait_hook);
    drop(attempt_hook);
    handle.join().unwrap();
    drop(guard);
    assert!(try_no_cli(&data, project).unwrap().is_some(), "辛-4：放手之后探测方拿得到");
}

// --- 3: structural guard ---------------------------------------------------------------------

fn strip_line_comment(line: &str) -> &str {
    line.find("//").map_or(line, |at| &line[..at])
}

/// What follows a `#[cfg(test)]` / `#[cfg(all(test, …))]` attribute on its line, if it is one.
fn is_cfg_test_attr(trimmed: &str) -> Option<&str> {
    if let Some(rest) = trimmed.strip_prefix("#[cfg(test)]") {
        return Some(rest.trim());
    }
    let rest = trimmed.strip_prefix("#[cfg(all(test,")?;
    Some(rest.find(")]").map_or("", |end| rest[end + 2..].trim()))
}

/// Lines of `content` outside every `#[cfg(test)]` item, with comments removed: after such an
/// attribute the next item (up to its `;` or `,`, or its braces closing) is skipped, and what
/// follows it is product code again.
fn product_lines(content: &str) -> Vec<(usize, String)> {
    let mut out = Vec::new();
    let mut skipping = false;
    let mut started = false;
    let mut saw_brace = false;
    let mut depth: i64 = 0;
    for (idx, line) in content.lines().enumerate() {
        let mut code = strip_line_comment(line).trim();
        if !skipping {
            match is_cfg_test_attr(code) {
                Some(rest) => {
                    skipping = true;
                    started = false;
                    saw_brace = false;
                    depth = 0;
                    code = rest;
                }
                None => {
                    out.push((idx + 1, code.to_string()));
                    continue;
                }
            }
        }
        if !started && (code.is_empty() || code.starts_with("#[")) {
            continue;
        }
        started = true;
        let opens = code.matches('{').count() as i64;
        depth += opens - code.matches('}').count() as i64;
        saw_brace |= opens > 0;
        if depth < 0 || (saw_brace && depth == 0) || (!saw_brace && (code.ends_with(';') || code.ends_with(','))) {
            skipping = false;
        }
    }
    out
}

/// Lines that take a shared lock by blocking: `.lock_shared(` or `File::lock_shared`, never
/// `try_lock_shared`.
fn blocking_shared_lock_lines(content: &str) -> Vec<(usize, String)> {
    product_lines(content)
        .into_iter()
        .filter(|(_, code)| {
            let squashed: String = code.chars().filter(|c| !c.is_whitespace()).collect();
            squashed.match_indices("lock_shared").any(|(at, word)| {
                let before = squashed[..at].chars().next_back();
                let after = squashed[at + word.len()..].chars().next();
                matches!(before, Some('.' | ':')) && !matches!(after, Some(c) if c.is_alphanumeric() || c == '_')
            })
        })
        .collect()
}

fn is_test_file(rel: &str) -> bool {
    rel.ends_with("_tests.rs") || rel.ends_with("/tests.rs") || rel == "tests.rs"
}

#[test]
fn acc_lfmac_guard_finds_blocking_shared_locks_in_sample_text() {
    let sample = "\
fn take(file: &File) -> io::Result<()> {
    file.lock_shared()?;
    Ok(())
}
";
    assert_eq!(
        blocking_shared_lock_lines(sample).iter().map(|(n, _)| *n).collect::<Vec<_>>(),
        vec![2],
        "守卫-自测-1：应检出 .lock_shared()"
    );
    assert_eq!(
        blocking_shared_lock_lines("let take = File::lock_shared;\nfile . lock_shared ()?;").iter().map(|(n, _)| *n).collect::<Vec<_>>(),
        vec![1, 2],
        "守卫-自测-2：应检出 File::lock_shared 与带空格的写法"
    );
    let clean = "\
match file.try_lock_shared() {}
let take = File::try_lock_shared;
// file.lock_shared() in a comment
let lock_shared_count = 1;
";
    assert!(blocking_shared_lock_lines(clean).is_empty(), "守卫-自测-3：try_lock_shared、注释、别的名字不应检出");
    let cfg_test = "\
impl Drop for X {
    fn drop(&mut self) {
        #[cfg(test)]
        hook();
        self.file.lock_shared();
    }
}
#[cfg(test)]
fn helper(file: &File) {
    file.lock_shared().unwrap();
}
#[cfg(test)]
#[path = \"x_tests.rs\"]
mod tests;
fn product(file: &File) {
    file.lock_shared().unwrap();
}
#[cfg(all(test, unix))]
mod unix_tests {
    fn t(file: &File) { file.lock_shared().unwrap(); }
}
";
    assert_eq!(
        blocking_shared_lock_lines(cfg_test).iter().map(|(n, _)| *n).collect::<Vec<_>>(),
        vec![5, 16],
        "守卫-自测-4：#[cfg(test)] 项本身跳过，它后面的产品代码照扫"
    );
}

#[test]
fn acc_lfmac_guard_no_blocking_shared_lock_in_kernel_product_code() {
    let src_root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut stack = vec![src_root.clone()];
    let mut scanned = 0usize;
    let mut lock_rs_lines = Vec::new();
    let mut hits = Vec::new();
    while let Some(folder) = stack.pop() {
        for entry in fs::read_dir(&folder).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                stack.push(path);
                continue;
            }
            if path.extension().and_then(|e| e.to_str()) != Some("rs") {
                continue;
            }
            let rel = path.strip_prefix(&src_root).unwrap().to_string_lossy().replace('\\', "/");
            if is_test_file(&rel) {
                continue;
            }
            let content = fs::read_to_string(&path).unwrap();
            scanned += 1;
            if rel == "local/lock.rs" {
                lock_rs_lines = product_lines(&content);
            }
            hits.extend(blocking_shared_lock_lines(&content).into_iter().map(|(n, code)| format!("{rel}:{n}: {code}")));
        }
    }
    assert!(scanned > 50, "守卫-0：只扫到 {scanned} 个产品源文件");
    let once_at = lock_rs_lines
        .iter()
        .position(|(_, c)| c.contains("fn cli_shared_once("))
        .expect("守卫-0：local/lock.rs 的产品代码里应扫到 cli_shared_once");
    assert!(
        lock_rs_lines[once_at..].iter().take_while(|(_, c)| !c.contains("fn cli_shared(")).any(|(_, c)| c.contains(".try_lock_shared()")),
        "守卫-0：cli_shared_once 的函数体应被当作产品代码扫到（含 try_lock_shared）"
    );
    assert!(
        hits.is_empty(),
        "守卫-1：内核产品代码不许用阻塞的共享锁（macOS 只叫醒一个等待方），改用 try_lock_shared：\n{}",
        hits.join("\n")
    );
}

/// 4: the I/O error path is what it was: [`RUN_ATTEMPTS`] attempts (one hook call each), then the
/// error of opening the lock file itself, word for word; none of it counts as waiting for the probe.
#[test]
fn acc_lfmac_io_errors_retry_run_attempts_times_then_fail_with_the_same_error() {
    let data = util::test_dir("acc-lfmac-io");
    let project = "p_io";
    let locks = dir(&data);
    // `local-locks` is a regular file: opening `<project>.cli.lock` in it fails on every platform.
    fs::write(&locks, b"lfmac-io-blocker").unwrap();
    // Opened the way `cli_shared_once` opens it (it never truncates either).
    let expected = OpenOptions::new().read(true).write(true).create(true).truncate(false).open(locks.join(cli_file(project))).unwrap_err();

    let seen = Arc::new(Mutex::new(Vec::new()));
    let seen_cb = Arc::clone(&seen);
    let blocker = locks.clone();
    let attempt_hook = test_cli_shared_attempt::arm(&data, project, move |attempt| {
        let mut seen = seen_cb.lock().unwrap();
        seen.push(attempt);
        // Only so that a broken retry limit ends instead of hanging: past the limit the blocker goes.
        if seen.len() > RUN_ATTEMPTS as usize + 2 {
            let _ = fs::remove_file(&blocker);
        }
    });
    let waits = Arc::new(AtomicUsize::new(0));
    let waits_cb = Arc::clone(&waits);
    let wait_hook = test_cli_shared_wait::arm(&data, project, move |_| {
        waits_cb.fetch_add(1, Ordering::SeqCst);
    });

    let result = cli_shared(&data, project);
    drop(attempt_hook);
    drop(wait_hook);
    let seen = seen.lock().unwrap().clone();
    let err = match result {
        Err(err) => err,
        Ok(_) => panic!("I/O-1：I/O 错误应在 RUN_ATTEMPTS = {RUN_ATTEMPTS} 次尝试后报错，实际进入 {} 次尝试后拿到了锁", seen.len()),
    };
    assert_eq!(seen, (0..RUN_ATTEMPTS).collect::<Vec<_>>(), "I/O-2：I/O 错误按原样重试 RUN_ATTEMPTS 次，每次进入尝试报一次钩子");
    assert_eq!(err.kind(), expected.kind(), "I/O-3：报错种类与打开锁文件本身的错误相同");
    assert_eq!(err.to_string(), expected.to_string(), "I/O-3：报错原文与打开锁文件本身的错误逐字相同");
    assert_eq!(waits.load(Ordering::SeqCst), 0, "I/O-4：I/O 错误不许当成探测方在");
}
