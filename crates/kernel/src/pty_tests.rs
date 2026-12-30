use super::*;
use std::path::Path;

type Seen = Arc<Mutex<Vec<(String, String, String)>>>;
type Exits = Arc<Mutex<Vec<(String, Arc<PtyExit>)>>>;
type Order = Arc<Mutex<Vec<(String, &'static str)>>>;

fn manager() -> (PtyManager, Seen, Exits, Order) {
    let data: Seen = Arc::default();
    let exits: Exits = Arc::default();
    let order: Order = Arc::default();
    let (d, e, o) = (data.clone(), exits.clone(), order.clone());
    let manager = PtyManager::new(Arc::new(move |event| match event {
        PtyEvent::Data { id, session_id, data } => lock(&d).push((id, session_id, data)),
        PtyEvent::LeaderExited { id, .. } => lock(&o).push((id, "leader")),
        PtyEvent::Exit { id, exit, .. } => {
            lock(&o).push((id.clone(), "exit"));
            lock(&e).push((id, exit));
        }
    }));
    (manager, data, exits, order)
}

fn node(id: &str, script: &str, args: &[&str]) -> PtySpec {
    let mut all = vec!["-e".to_string(), script.to_string()];
    all.extend(args.iter().map(|a| a.to_string()));
    PtySpec::new(id, "session-a", "node", all, std::env::temp_dir())
}

fn output(seen: &Seen, id: &str) -> String {
    lock(seen).iter().filter(|(i, _, _)| i == id).map(|(_, _, d)| d.as_str()).collect()
}

async fn wait_for_output(seen: &Seen, id: &str, needle: &str) -> bool {
    for _ in 0..400 {
        if output(seen, id).contains(needle) {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    false
}

async fn until(limit: Duration, mut done: impl FnMut() -> bool) -> bool {
    let start = Instant::now();
    while start.elapsed() < limit {
        if done() {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    done()
}

fn expected_containment() -> Containment {
    if cfg!(windows) {
        Containment::Job
    } else if cfg!(target_os = "linux") {
        Containment::Subreaper
    } else {
        Containment::Group
    }
}

/// Processes a test watches, taken while they are known to run, so that a later pid reuse
/// (frequent on Windows while tests run in parallel) cannot pass for them: on Windows an open
/// handle pins each pid; on POSIX the start time is compared.
struct Tracked {
    #[cfg(windows)]
    processes: Vec<contain::windows::Process>,
    #[cfg(unix)]
    ids: Vec<contain::common::Identity>,
}

impl Tracked {
    fn take(pids: &[u32]) -> Tracked {
        #[cfg(windows)]
        {
            Tracked { processes: pids.iter().map(|&p| contain::windows::Process::open(p).expect("a running process")).collect() }
        }
        #[cfg(unix)]
        {
            Tracked { ids: pids.iter().map(|&p| contain::posix::identity_of(p).unwrap().expect("a running process")).collect() }
        }
    }

    /// The tracked processes still running (zombies count as gone).
    fn alive(&self) -> Vec<u32> {
        #[cfg(windows)]
        {
            self.processes.iter().filter(|p| p.is_running()).map(|p| p.pid()).collect()
        }
        #[cfg(unix)]
        {
            let table = contain::posix::process_table().unwrap();
            self.ids
                .iter()
                .filter(|id| table.entries.iter().any(|e| e.pid == id.pid && e.start == id.start && !e.zombie))
                .map(|id| id.pid)
                .collect()
        }
    }

    /// The processor time each of them has used for itself.
    #[cfg(windows)]
    fn used(&self) -> Vec<u64> {
        self.processes.iter().map(|p| p.user_time().unwrap()).collect()
    }

    /// Test clean-up only: ends what a failed assertion left running.
    fn end(&self) {
        #[cfg(windows)]
        for process in self.processes.iter().filter(|p| p.is_running()) {
            let _ = process.terminate(1);
        }
        #[cfg(unix)]
        for id in &self.ids {
            if let Ok(Some(verified)) = contain::posix::Verified::open(id) {
                let _ = verified.signal(contain::posix::Signal::Kill);
            }
        }
    }
}

/// The tracked processes that survived an exit. POSIX: the ones still running then. Windows:
/// a Job counts a process as gone (`ActiveProcesses`, the confirmation of design 2.1) once its
/// termination has begun, but a process attached to the pseudoconsole finishes terminating
/// only when the pseudoconsole closes (measured: up to the drain after the exit); so there the
/// ones still running 10 s after the exit. The probe files show separately that nothing ran on.
async fn survivors_at_exit(tracked: &Tracked) -> Vec<u32> {
    if cfg!(windows) {
        until(Duration::from_secs(10), || tracked.alive().is_empty()).await;
    }
    tracked.alive()
}

/// A probe file that no longer grows: three looks, 300 ms apart (design 7.1 "存活判断").
async fn stopped_growing(file: &Path) -> bool {
    let size = || std::fs::metadata(file).map(|m| m.len()).unwrap_or(0);
    let first = size();
    for _ in 0..3 {
        tokio::time::sleep(Duration::from_millis(300)).await;
        if size() != first {
            return false;
        }
    }
    true
}

/// A stand-in CLI: `node -e SPAWNER <pids file> <probe base> <kinds> <stay>`. For each kind
/// (`same`: same process group; `setsid`: node's `detached`, a new session on POSIX) it starts a
/// writer that ignores SIGTERM, SIGHUP and SIGINT and appends to `<probe base>.<i>` every
/// 100 ms, waits until every writer has written, writes `{child, writers}` to the pids file,
/// then exits 0 once `<pids file>.go` exists (`stay` = 0) or keeps running and ignores those
/// signals itself (`stay` = 1).
/// The writers outlive it as orphans. Nothing opens a window (`windowsHide`, and on Windows no
/// `detached`, which would give the writer a console of its own).
const SPAWNER: &str = concat!(
    "const fs=require('fs'),{spawn}=require('child_process');",
    "const [pids,probe,kinds,stay]=process.argv.slice(1);",
    "const w=`for(const s of ['SIGTERM','SIGHUP','SIGINT'])process.on(s,()=>{});",
    "setInterval(()=>require('fs').appendFileSync(process.argv[1],'x'),100)`;",
    "const writers=kinds.split(',').map((k,i)=>{const g=spawn(process.execPath,['-e',w,probe+'.'+i],",
    "{stdio:'ignore',windowsHide:true,detached:k==='setsid'&&process.platform!=='win32'});g.unref();return g.pid});",
    "if(stay==='1'){for(const s of ['SIGTERM','SIGHUP','SIGINT'])process.on(s,()=>{});setInterval(()=>{},1000)}",
    "const t=setInterval(()=>{if(writers.every((_,i)=>{try{return fs.statSync(probe+'.'+i).size>0}catch{return false}})){",
    "clearInterval(t);fs.writeFileSync(pids,JSON.stringify({child:process.pid,writers}));",
    "if(stay!=='1')setInterval(()=>{if(fs.existsSync(pids+'.go'))process.exit(0)},50)}},50);"
);

struct Spawned {
    child: u32,
    writers: Vec<u32>,
}

fn read_spawned(file: &Path) -> Option<Spawned> {
    let value: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(file).ok()?).ok()?;
    let writers = value["writers"].as_array()?.iter().filter_map(|p| p.as_u64()).map(|p| p as u32).collect();
    Some(Spawned { child: value["child"].as_u64()? as u32, writers })
}

fn spawner(id: &str, dir: &Path, kinds: &str, stay: bool) -> PtySpec {
    let pids = dir.join("pids.json");
    let probe = dir.join("probe");
    node(id, SPAWNER, &[&pids.to_string_lossy(), &probe.to_string_lossy(), kinds, if stay { "1" } else { "0" }])
}

#[test]
fn line_breaks_become_the_enter_key() {
    assert_eq!(enter_keys("继续写\n"), "继续写\r");
    assert_eq!(enter_keys("a\r\nb\nc\r"), "a\rb\rc\r");
    assert!(matches!(enter_keys("plain\r"), std::borrow::Cow::Borrowed("plain\r")));
}

#[test]
fn only_the_first_cursor_query_is_answered_and_kept_out_of_the_output() {
    let mut query = FirstCursorQuery::new(true);
    let (out, asked) = query.filter(b"\x1b[?9001h\x1b");
    assert_eq!((&*out, asked), (&b"\x1b[?9001h"[..], false), "a possible start is held back");
    let (out, asked) = query.filter(b"[6nhello");
    assert_eq!((&*out, asked), (&b"hello"[..], true));
    let (out, asked) = query.filter(b"\x1b[6n");
    assert_eq!((&*out, asked), (&b"\x1b[6n"[..], false), "the program's own question passes");
    let mut query = FirstCursorQuery::new(true);
    assert_eq!(&*query.filter(b"ab\x1b[").0, b"ab");
    assert_eq!(query.finish(), b"\x1b[", "held bytes are not lost at the end");
    let mut off = FirstCursorQuery::new(false);
    assert_eq!(off.filter(b"\x1b[6n"), (std::borrow::Cow::Borrowed(&b"\x1b[6n"[..]), false));
}

#[tokio::test]
async fn output_and_exit_are_reported_for_the_session() {
    let (manager, data, exits, order) = manager();
    let (_, watched) = manager.create_watched(node("t1", "console.log('你好 terminal');process.exit(3)", &[])).unwrap();
    let exit = manager.wait("t1").await.unwrap();
    assert_eq!(exit.code, Some(3));
    assert!(!exit.stopped && !exit.timed_out && !exit.abandoned);
    assert_eq!(exit.containment, Some(expected_containment()));
    assert!(output(&data, "t1").contains("你好 terminal"));
    assert!(lock(&data).iter().all(|(_, session, _)| session == "session-a"));
    assert_eq!(lock(&exits).len(), 1, "one exit notice");
    let events: Vec<&str> = lock(&order).iter().filter(|(id, _)| id == "t1").map(|(_, kind)| *kind).collect();
    assert_eq!(events, ["leader", "exit"], "the leader's exit comes first, once");
    assert_eq!(watched.leader_exited().await.unwrap().code, Some(3));
    assert_eq!(*watched.confirmation().borrow(), Confirmation::Confirmed);
    assert!(!manager.has("t1"), "released after the exit");
    assert!(!manager.write("t1", "x"), "an unknown terminal takes no input");
    assert!(manager.stop("t1").await.is_none());
}

/// 0d2cbf7, second half (handoff 7.4): after the exit the pseudoterminal is closed, so the
/// reader thread (and on Windows conhost) ends instead of living as long as the kernel.
#[tokio::test]
async fn the_terminal_is_closed_after_the_exit() {
    let (manager, _, _, _) = manager();
    let (_, watched) = manager.create_watched(node("tc", "process.stdout.write('bye');process.exit(0)", &[])).unwrap();
    let (exit, scrollback) = watched.wait().await;
    assert_eq!(exit.code, Some(0));
    assert!(scrollback.contains("bye"), "the last output is drained before the exit: {scrollback:?}");
    assert!(lock(&watched.0.master).is_none(), "the pseudoterminal is closed");
    assert!(lock(&watched.0.writer).is_none(), "the input is closed");
    assert!(until(Duration::from_secs(10), || watched.0.output_ended.load(Ordering::SeqCst)).await, "the output reader ended");
}

#[tokio::test]
async fn input_reaches_the_program_and_resize_is_seen() {
    let (manager, data, _, _) = manager();
    let script = "process.stdout.write('size '+process.stdout.columns+'x'+process.stdout.rows+'\\n');\
                  process.stdout.on('resize',()=>process.stdout.write('size '+process.stdout.columns+'x'+process.stdout.rows+'\\n'));\
                  process.stdin.setRawMode(true);process.stdin.on('data',d=>{const s=String(d);process.stdout.write('got '+s.toUpperCase()+'\\n');if(s.includes('q'))process.exit(0)})";
    let mut spec = node("t2", script, &[]);
    spec.cols = 90;
    spec.rows = 30;
    manager.create(spec).unwrap();
    assert!(wait_for_output(&data, "t2", "size 90x30").await, "{}", output(&data, "t2"));
    assert!(manager.resize("t2", 100, 40));
    assert!(!manager.resize("t2", 0, 40), "a zero size is ignored");
    assert!(wait_for_output(&data, "t2", "size 100x40").await, "{}", output(&data, "t2"));
    assert!(manager.write("t2", "ab"));
    assert!(wait_for_output(&data, "t2", "got AB").await, "{}", output(&data, "t2"));
    assert!(manager.write("t2", "q"));
    let exit = manager.wait("t2").await.unwrap();
    assert_eq!(exit.code, Some(0));
}

#[tokio::test]
async fn a_line_of_input_reaches_a_program_that_reads_whole_lines() {
    let (manager, data, exits, _) = manager();
    let script = "process.stdin.setEncoding('utf8');process.stdout.write('ready\\n');\
                  process.stdin.on('data',d=>{process.stdout.write('line '+d.trim()+'\\n');process.exit(0)})";
    manager.create(node("t8", script, &[])).unwrap();
    assert!(wait_for_output(&data, "t8", "ready").await, "{}", output(&data, "t8"));
    assert!(manager.write("t8", "继续写\n"));
    assert!(wait_for_output(&data, "t8", "line 继续写").await, "{}", output(&data, "t8"));
    for _ in 0..400 {
        if let Some((_, exit)) = lock(&exits).iter().find(|(id, _)| id == "t8") {
            assert_eq!(exit.code, Some(0));
            return;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("no exit notice: {}", output(&data, "t8"));
}

#[tokio::test]
async fn a_terminal_id_runs_once() {
    let (manager, _, _, _) = manager();
    manager.create(node("t3", "setInterval(()=>{},1000)", &[])).unwrap();
    assert!(matches!(manager.create(node("t3", "", &[])), Err(PtyError::Exists)));
    assert!(manager.stop("t3").await.unwrap().stopped);
    assert!(matches!(manager.create(PtySpec::new("t4", "s", "af-no-such-program", vec![], std::env::temp_dir())), Err(PtyError::Spawn(_))));
}

#[tokio::test]
async fn scrollback_is_bounded() {
    let (manager, _, _, _) = manager();
    manager.create(node("t5", "process.stdout.write('x'.repeat(50000)+'END');setInterval(()=>{},1000)", &[])).unwrap();
    for _ in 0..400 {
        if manager.scrollback("t5").is_some_and(|s| s.ends_with("END")) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    let tail = manager.scrollback("t5").unwrap();
    assert!(tail.ends_with("END"));
    assert!(tail.chars().count() <= SCROLLBACK_CHARS);
    manager.stop("t5").await;
}

#[tokio::test]
async fn the_time_limit_stops_a_terminal() {
    let (manager, _, _, _) = manager();
    let mut spec = node("t6", "setInterval(()=>{},1000)", &[]);
    spec.time_limit = Some(Duration::from_millis(300));
    manager.create(spec).unwrap();
    let exit = manager.wait("t6").await.unwrap();
    assert!(exit.timed_out && !exit.stopped);
}

/// Design 7.3: a child that ignores the polite step, with a grandchild that does too, is ended
/// after the grace period; at the exit both are gone (all platforms).
#[tokio::test]
async fn a_stubborn_terminal_child_and_its_grandchild_are_ended_after_the_grace_period() {
    let dir = crate::util::test_dir("pty-stubborn");
    let (manager, _, exits, order) = manager();
    let mut spec = spawner("t7", &dir, "same", true);
    spec.grace = Duration::from_millis(300);
    manager.create(spec).unwrap();
    let pids = dir.join("pids.json");
    assert!(until(Duration::from_secs(30), || read_spawned(&pids).is_some()).await, "the stand-in did not start");
    let spawned = read_spawned(&pids).unwrap();
    let mut all = spawned.writers.clone();
    all.push(spawned.child);
    let tracked = Tracked::take(&all);
    let requested = Instant::now();
    let stopping = {
        let manager = manager.clone();
        tokio::spawn(async move { manager.stop("t7").await })
    };
    let child = Tracked::take(&[spawned.child]);
    while !stopping.is_finished() {
        assert!(requested.elapsed() < Duration::from_secs(60), "the stop does not end");
        // In this order: once released, it has exited.
        let released = !manager.has("t7");
        let exited = lock(&order).iter().any(|(id, kind)| id == "t7" && *kind == "leader");
        assert!(!released || exited, "released before the exit");
        assert!(!(released && cfg!(unix)) || child.alive().is_empty(), "released while the child still runs");
        tokio::task::yield_now().await;
    }
    let exit = stopping.await.unwrap().unwrap();
    let survivors = survivors_at_exit(&tracked).await;
    tracked.end();
    assert!(requested.elapsed() >= Duration::from_millis(250));
    assert!(exit.stopped && !exit.abandoned);
    assert!(!manager.has("t7"));
    assert_eq!(lock(&exits).len(), 1);
    assert!(survivors.is_empty(), "alive at the exit: {survivors:?} (child {}, writers {:?}); {exit:?}", spawned.child, spawned.writers);
    assert!(stopped_growing(&dir.join("probe.0")).await);
}

async fn descendants_are_gone_at_the_exit(id: &str, kinds: &str) {
    let dir = crate::util::test_dir("pty-natural");

    let (manager, _, _, order) = manager();
    let (_, watched) = manager.create_watched(spawner(id, &dir, kinds, false)).unwrap();
    let pids = dir.join("pids.json");
    if !until(Duration::from_secs(30), || read_spawned(&pids).is_some()).await {
        manager.stop(id).await;
        panic!("the stand-in did not start: {}", manager.scrollback(id).unwrap_or_default());
    }
    let spawned = read_spawned(&pids).unwrap();
    let tracked = Tracked::take(&spawned.writers);
    std::fs::write(dir.join("pids.json.go"), "").unwrap();
    let (exit, out) = watched.wait().await;
    let probes: Vec<PathBuf> = (0..spawned.writers.len()).map(|i| dir.join(format!("probe.{i}"))).collect();
    let size = |p: &PathBuf| std::fs::metadata(p).map(|m| m.len()).unwrap_or(0);
    let at_exit: Vec<u64> = probes.iter().map(size).collect();
    let survivors = survivors_at_exit(&tracked).await;
    tracked.end();
    assert_eq!(exit.code, Some(0), "{out}");
    assert!(!exit.abandoned, "confirmed, not abandoned: {exit:?}");
    assert!(survivors.is_empty(), "writers alive at the exit: {survivors:?} of {:?}; {exit:?}", spawned.writers);
    for (i, probe) in probes.iter().enumerate() {
        assert!(stopped_growing(probe).await, "probe {i} still grows");
        assert_eq!(size(probe), at_exit[i], "probe {i} grew after the exit");
    }
    let events: Vec<&str> = lock(&order).iter().filter(|(t, _)| t == id).map(|(_, kind)| *kind).collect();
    assert_eq!(events, ["leader", "exit"]);
}

/// Design 0 B, 7.3 "自然退出": a same-group writer that ignores SIGHUP and SIGTERM and outlives
/// the CLI as an orphan is ended before the exit is reported.
#[tokio::test]
async fn a_natural_exit_ends_an_orphaned_writer_before_the_exit() {
    descendants_are_gone_at_the_exit("t9", "same").await;
}

/// Design 0 C, 7.3 "setsid 孙进程": a writer in a session of its own (node `detached`) is
/// ended too (Linux: the shim's subtree; macOS: the token).
#[cfg(unix)]
#[tokio::test]
async fn a_natural_exit_ends_a_setsid_writer_before_the_exit() {
    descendants_are_gone_at_the_exit("t10", "setsid,same").await;
}

/// CT1: the same for one of the system's own programs, whose environment macOS withholds with
/// System Integrity Protection on (then descent finds it, not the token). `sleep` ends on its own
/// long after the confirmation would have been given up.
#[cfg(unix)]
#[tokio::test]
async fn a_natural_exit_ends_a_setsid_system_program_before_the_exit() {
    let dir = crate::util::test_dir("pty-system-program");
    let pid_file = dir.join("sleep.pid");
    let script = "const fs=require('fs'),cp=require('child_process');\
                  const c=cp.spawn('/bin/sleep',['300'],{detached:true,stdio:'ignore'});c.unref();\
                  fs.writeFileSync(process.argv[1]+'.tmp',String(c.pid));fs.renameSync(process.argv[1]+'.tmp',process.argv[1]);\
                  const t=setInterval(()=>{if(fs.existsSync(process.argv[1]+'.go')){clearInterval(t);process.exit(0)}},20)";
    let (manager, _, _, _) = manager();
    let (_, watched) = manager.create_watched(node("t13", script, &[&pid_file.to_string_lossy()])).unwrap();
    let read = || std::fs::read_to_string(&pid_file).ok().and_then(|t| t.parse::<u32>().ok());
    if !until(Duration::from_secs(30), || read().is_some()).await {
        manager.stop("t13").await;
        panic!("the stand-in did not start: {}", manager.scrollback("t13").unwrap_or_default());
    }
    let tracked = Tracked::take(&[read().unwrap()]);
    std::fs::write(dir.join("sleep.pid.go"), "").unwrap();
    let (exit, out) = watched.wait().await;
    let survivors = survivors_at_exit(&tracked).await;
    tracked.end();
    assert_eq!(exit.code, Some(0), "{out}");
    assert!(!exit.abandoned, "confirmed, not abandoned: {exit:?}");
    assert!(survivors.is_empty(), "alive at the exit: {survivors:?}; {exit:?}");
}

/// Design 5: pause and resume reach the tree only while the leader runs.
#[tokio::test]
async fn pause_and_resume_reach_the_tree_only_while_the_leader_runs() {
    let (manager, data, _, _) = manager();
    let script = "process.stdin.setEncoding('utf8');process.stdout.write('ready\\n');process.stdin.on('data',()=>process.exit(0))";
    let (_, watched) = manager.create_watched(node("t11", script, &[])).unwrap();
    assert!(wait_for_output(&data, "t11", "ready").await, "{}", output(&data, "t11"));
    assert_eq!(manager.pause("t11"), Halted::Done);
    assert_eq!(manager.resume("t11"), Halted::Done);
    assert!(manager.write("t11", "go\n"));
    assert!(watched.leader_exited().await.is_some());
    // The terminal may be gone by now, too.
    assert!(matches!(manager.pause("t11"), Halted::Ended | Halted::NoTerminal), "no pause after the leader exited");
    assert!(matches!(manager.resume("t11"), Halted::Ended | Halted::NoTerminal));
    let (exit, _) = watched.wait().await;
    assert_eq!(exit.code, Some(0));
}

#[tokio::test]
async fn stop_all_ends_every_terminal() {
    let (manager, _, _, _) = manager();
    manager.create(node("a", "setInterval(()=>{},1000)", &[])).unwrap();
    manager.create(node("b", "process.on('SIGTERM',()=>{});setInterval(()=>{},1000)", &[])).unwrap();
    assert_eq!(manager.stop_all(Duration::from_secs(10)).await, 0);
}

/// Security review: a child started by another thread while a terminal is being opened must
/// not inherit that terminal's master or slave (portable-pty sets `FD_CLOEXEC` only after
/// `openpty`). Every spawn takes `containment::spawn_lock`; with it, plain children started
/// throughout a series of terminal starts see no `/dev/ptmx` and no `/dev/pts/*`.
#[cfg(target_os = "linux")]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_child_started_while_terminals_open_inherits_no_terminal() {
    use std::process::{Command, Stdio};
    let (manager, _, _, _) = manager();
    let stop = Arc::new(AtomicBool::new(false));
    let plain = {
        let stop = stop.clone();
        std::thread::spawn(move || {
            let (mut runs, mut leaks) = (0, Vec::new());
            while !stop.load(Ordering::SeqCst) || runs < 20 {
                // The product's own way, which takes the lock.
                let mut ls = Command::new("/bin/ls");
                ls.args(["-l", "/proc/self/fd/"]).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null());
                let (child, _known) = crate::process::create(&mut ls).unwrap();
                let listing = String::from_utf8_lossy(&child.wait_with_output().unwrap().stdout).into_owned();
                if listing.contains("/dev/ptmx") || listing.contains("/dev/pts/") {
                    leaks.push(listing);
                }
                runs += 1;
            }
            (runs, leaks)
        })
    };
    for i in 0..8 {
        let id = format!("fd{i}");
        manager.create(PtySpec::new(&id, "s", "sh", vec!["-c".into(), "exit 0".into()], std::env::temp_dir())).unwrap();
        manager.wait(&id).await;
    }
    stop.store(true, Ordering::SeqCst);
    let (runs, leaks) = plain.join().unwrap();
    assert!(runs >= 20);
    assert!(leaks.is_empty(), "a plain child held a terminal descriptor: {leaks:?}");
}

/// The output tap (`worker_tap`) has no exhaustive match: the new leader event reaches the
/// sockets' sink unchanged.
#[test]
fn the_output_tap_passes_the_leader_exit_on() {
    let seen: Arc<Mutex<Vec<String>>> = Arc::default();
    let log = seen.clone();
    let events = crate::orchestrator::worker_tap::wrap(Arc::new(move |event| {
        if let PtyEvent::LeaderExited { id, exit, .. } = event {
            lock(&log).push(format!("{id} {:?}", exit.code));
        }
    }));
    let exit = Arc::new(PtyExit { code: Some(4), ..PtyExit::default() });
    events(PtyEvent::LeaderExited { id: "tap-leader".into(), session_id: "s".into(), exit });
    assert_eq!(*lock(&seen), ["tap-leader Some(4)"]);
}

const MINI_KERNEL: &str = "AF_KERNEL_TEST_MINI_KERNEL";

/// Not a test of its own: the body of the "kernel" that `a_killed_kernel_takes_the_executor_tree_with_it`
/// kills. Does nothing in a normal run.
#[test]
fn mini_kernel_entry() {
    let Some(dir) = std::env::var_os(MINI_KERNEL) else { return };
    let dir = PathBuf::from(dir);
    let runtime = tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap();
    runtime.block_on(async move {
        let manager = PtyManager::new(Arc::new(|_| {}));
        let kinds = if cfg!(windows) { "same" } else { "same,setsid" };
        let (_, watched) = manager.create_watched(spawner("d2", &dir, kinds, true)).unwrap();
        std::fs::write(dir.join("shim.pid"), watched.pid().unwrap().to_string()).unwrap();
        std::future::pending::<()>().await;
    });
}

/// Design 7.2 D2 at the cargo level: the kernel is killed while an executor runs with a
/// same-group and (POSIX) a setsid writer; the whole tree is gone within 10 s (Windows: the
/// Job's kill-on-close; Linux: the shim sees end of file, kills its subtree and exits).
#[cfg(any(target_os = "linux", windows))]
#[tokio::test]
async fn a_killed_kernel_takes_the_executor_tree_with_it() {
    let dir = crate::util::test_dir("pty-d2");
    let mut command = std::process::Command::new(std::env::current_exe().unwrap());
    command
        .args(["pty::tests::mini_kernel_entry", "--exact", "--nocapture", "--test-threads=1", "-q"])
        .env(MINI_KERNEL, &*dir)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(contain::windows::CREATE_NO_WINDOW);
    }
    let mut kernel = command.spawn().unwrap();
    // Ended through contain (a pinned handle, or pidfd), like every signal of the kernel.
    let mini_kernel = Tracked::take(&[kernel.id()]);
    let (pids, shim_file) = (dir.join("pids.json"), dir.join("shim.pid"));
    let shim_pid = || std::fs::read_to_string(&shim_file).ok().and_then(|t| t.trim().parse::<u32>().ok());
    let ready = until(Duration::from_secs(60), || read_spawned(&pids).is_some() && shim_pid().is_some()).await;
    if !ready {
        mini_kernel.end();
        let _ = kernel.wait();
        panic!("the mini kernel did not start its executor");
    }
    let spawned = read_spawned(&pids).unwrap();
    let mut tree: Vec<u32> = spawned.writers.clone();
    tree.push(spawned.child);
    tree.push(shim_pid().unwrap());
    let tracked = Tracked::take(&tree);
    mini_kernel.end();
    let _ = kernel.wait();
    let gone = until(Duration::from_secs(10), || tracked.alive().is_empty()).await;
    let left = tracked.alive();
    tracked.end();
    assert!(gone, "still alive 10 s after the kernel was killed: {left:?} (tree {tree:?})");
    for i in 0..spawned.writers.len() {
        assert!(stopped_growing(&dir.join(format!("probe.{i}"))).await, "probe {i} still grows");
    }
}

#[test]
fn undrained_release_marks_terminal_abandoned() {
    let (tx, rx) = watch::channel(Confirmation::Confirming);
    assert!(!finalize_confirmation(false, &[], containment::ReleaseOutcome::confirmed(), &tx));
    assert_eq!(*rx.borrow(), Confirmation::Confirmed);

    let (tx, rx) = watch::channel(Confirmation::Confirming);
    assert!(finalize_confirmation(false, &[], containment::ReleaseOutcome::unconfirmed(Some(2)), &tx));
    assert_eq!(
        *rx.borrow(),
        Confirmation::Abandoned { reason: format!("{EXIT_UNCONFIRMED}（垫片报告仍有 2 个进程未退出）"), pids: Vec::new() }
    );

    let (tx, rx) = watch::channel(Confirmation::Confirming);
    assert!(finalize_confirmation(false, &[], containment::ReleaseOutcome::unconfirmed(None), &tx));
    // The shim said nothing, or that it saw nobody: that a process is left is not said then.
    assert_eq!(*rx.borrow(), Confirmation::Abandoned { reason: EXIT_UNSURE.into(), pids: Vec::new() });
    let (tx, rx) = watch::channel(Confirmation::Confirming);
    assert!(finalize_confirmation(false, &[], containment::ReleaseOutcome::unconfirmed(Some(0)), &tx));
    assert_eq!(*rx.borrow(), Confirmation::Abandoned { reason: EXIT_UNSURE.into(), pids: Vec::new() });

    // Already abandoned with surviving pids: keep the existing abandoned state intact.
    let existing = Confirmation::Abandoned { reason: STOP_UNCONFIRMED.into(), pids: vec![42] };
    let (tx, rx) = watch::channel(existing.clone());
    assert!(finalize_confirmation(true, &[42], containment::ReleaseOutcome::unconfirmed(Some(1)), &tx));
    assert_eq!(*rx.borrow(), existing);
}

#[tokio::test]
async fn pty_all_unconfirmed_and_stop_all_skips_unconfirmed_terminals() {
    let (manager, _, _, _) = manager();
    assert!(manager.all_unconfirmed(), "empty manager vacuously has all terminals unconfirmed");

    // Start a stubborn terminal whose leader ignores signals and has a long grace period so
    // waiting on it during `stop_all` would take > 3 s.
    let mut spec = node("t-unconf", "for(const s of ['SIGTERM','SIGHUP','SIGINT'])process.on(s,()=>{});setInterval(()=>{},60000)", &[]);
    spec.grace = Duration::from_secs(4);
    let (_, watched) = manager.create_watched(spec).unwrap();
    assert!(!manager.all_unconfirmed(), "running terminal is not unconfirmed");

    assert!(manager.set_confirmation_for_test(
        "t-unconf",
        Confirmation::Unconfirmed { since_ms: 1000, reason: EXIT_UNCONFIRMED.into(), pids: vec![1234] },
    ));
    assert!(manager.all_unconfirmed(), "all terminals are now unconfirmed");

    // `stop_all` must skip waiting on the already-Unconfirmed terminal and return promptly
    // instead of waiting for the 4 s grace / 5 s deadline.
    let started = Instant::now();
    let _left = manager.stop_all(Duration::from_secs(5)).await;
    assert!(started.elapsed() < Duration::from_secs(2), "stop_all must skip waiting on unconfirmed terminal");

    // Clean up via `abandon_all` (skips grace and kills the tree).
    let _ = manager.abandon_all(Duration::from_secs(10)).await;
    let _ = tokio::time::timeout(Duration::from_secs(10), watched.wait()).await.expect("terminal should exit after abandon_all");
}

#[tokio::test]
async fn pty_abandon_all_zero_deadline_still_signals_abandon_and_stop() {
    let (manager, _, _, _) = manager();
    let mut spec = node("t-zero-abandon", "setInterval(()=>{},60000)", &[]);
    spec.grace = Duration::from_secs(4);
    let (_, watched) = manager.create_watched(spec).unwrap();

    let started = Instant::now();
    let _ = manager.abandon_all(Duration::ZERO).await;
    assert!(started.elapsed() < Duration::from_secs(2), "zero-deadline abandon_all must not wait");

    // Even though deadline was 0, abandon + stop were signalled before returning, so the terminal exits.
    let (exit, _) =
        tokio::time::timeout(Duration::from_secs(10), watched.wait()).await.expect("terminal must exit after zero-deadline abandon_all");
    assert!(exit.stopped || exit.abandoned, "expected stopped or abandoned exit, got {exit:?}");
}

#[tokio::test]
async fn containment_finish_with_budget_selects_cap_from_all_unconfirmed() {
    let (_dir, state) = crate::orchestrator::exit_confirm::test_state("containment-finish-cap");
    let mut spec_a = node("t-cap-a", "setInterval(()=>{},60000)", &[]);
    spec_a.grace = Duration::from_secs(4);
    let mut spec_b = node("t-cap-b", "setInterval(()=>{},60000)", &[]);
    spec_b.grace = Duration::from_secs(4);
    state.pty.create(spec_a).unwrap();
    state.pty.create(spec_b).unwrap();

    // Two normal terminals -> normal cap (3 s).
    assert!(!state.pty.all_unconfirmed());
    assert_eq!(crate::containment::finish_wait_cap(&state.pty), crate::shutdown::FINISH_ABANDON_WAIT);

    // One unconfirmed + one normal -> still normal cap (3 s).
    assert!(state.pty.set_confirmation_for_test(
        "t-cap-a",
        Confirmation::Unconfirmed { since_ms: 1000, reason: EXIT_UNCONFIRMED.into(), pids: vec![111] },
    ));
    assert!(!state.pty.all_unconfirmed());
    assert_eq!(crate::containment::finish_wait_cap(&state.pty), crate::shutdown::FINISH_ABANDON_WAIT);

    // Both unconfirmed -> short unconfirmed cap (250 ms).
    assert!(state.pty.set_confirmation_for_test(
        "t-cap-b",
        Confirmation::Unconfirmed { since_ms: 1000, reason: EXIT_UNCONFIRMED.into(), pids: vec![222] },
    ));
    assert!(state.pty.all_unconfirmed());
    assert_eq!(crate::containment::finish_wait_cap(&state.pty), crate::shutdown::ABANDON_UNCONFIRMED_WAIT);

    // `finish_with_budget` runs against the real PtyManager and releases/signals both terminals.
    let budget = crate::shutdown::ShutdownBudget::start();
    crate::containment::finish_with_budget(&state, budget).await;
    // Wait briefly for both terminals to finish releasing if 250 ms was shorter than OS process teardown.
    assert!(until(Duration::from_secs(10), || !state.pty.has("t-cap-a") && !state.pty.has("t-cap-b")).await);
    crate::orchestrator::exit_confirm::clear_for_test(&state);
}

struct BrokenPipeWriter;

impl std::io::Write for BrokenPipeWriter {
    fn write(&mut self, _buf: &[u8]) -> std::io::Result<usize> {
        Err(std::io::Error::from(std::io::ErrorKind::BrokenPipe))
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Err(std::io::Error::from(std::io::ErrorKind::BrokenPipe))
    }
}

#[tokio::test]
async fn pty_write_error_closes_input_and_leaves_manager_usable() {
    let (manager, data, _, _) = manager();
    let (_, watched) = manager.create_watched(node("t-err", "process.stdout.write('ready\\n');setInterval(()=>{},1000)", &[])).unwrap();
    assert!(wait_for_output(&data, "t-err", "ready").await, "{}", output(&data, "t-err"));

    let _real_writer = lock(&watched.0.writer).replace(Box::new(BrokenPipeWriter));

    assert!(!manager.write("t-err", "x"), "a broken pipe returns false");
    assert!(lock(&watched.0.writer).is_none(), "writer is cleared after a write error");
    assert!(watched.0.input_closed_logged.load(Ordering::SeqCst), "first write error is logged");
    assert!(!manager.write("t-err", "y"), "subsequent writes still return false");
    assert!(manager.has("t-err"), "a write error does not end the terminal");

    let script = "process.stdout.write('ready\\n');\
                  process.stdin.setRawMode(true);process.stdin.on('data',d=>{const s=String(d);process.stdout.write('got '+s.toUpperCase()+'\\n');if(s.includes('q'))process.exit(0)})";
    let (_, alive) = manager.create_watched(node("t-alive", script, &[])).unwrap();
    assert!(wait_for_output(&data, "t-alive", "ready").await, "{}", output(&data, "t-alive"));
    assert!(manager.write("t-alive", "ab"));
    assert!(wait_for_output(&data, "t-alive", "got AB").await, "{}", output(&data, "t-alive"));
    assert!(manager.write("t-alive", "q"));
    let (exit, _) = alive.wait().await;
    assert_eq!(exit.code, Some(0));

    assert!(manager.stop("t-err").await.unwrap().stopped);
}

#[tokio::test]
async fn writing_while_terminal_exits_and_after_exit_leaves_manager_usable() {
    let (manager, data, _, _) = manager();
    let (_, watched) = manager.create_watched(node("t-exiting", "setTimeout(()=>process.exit(0),100)", &[])).unwrap();

    loop {
        if watched.0.done.borrow().is_some() || !manager.write("t-exiting", "input after exit\r") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(1)).await;
    }

    let (exit, _) = watched.wait().await;
    assert_eq!(exit.code, Some(0));
    assert!(!manager.write("t-exiting", "input after exit\r"), "writing after exit must return false");

    let (_, after) = manager.create_watched(node("t-after", "console.log('survived');process.exit(0)", &[])).unwrap();
    let (after_exit, _) = after.wait().await;
    assert_eq!(after_exit.code, Some(0));
    assert!(output(&data, "t-after").contains("survived"), "{}", output(&data, "t-after"));
}

// TS: exit-confirm.test.ts — 进程池放弃退出确认后，迟到的退出、重试与超时都不再回调
#[tokio::test]
async fn abandon_all_freezes_confirmation_and_emits_exit_only_once() {
    let (manager, _, exits, order) = manager();
    let mut spec = node("t-aband-once", "for(const s of ['SIGTERM','SIGHUP','SIGINT'])process.on(s,()=>{});setInterval(()=>{},60000)", &[]);
    spec.grace = Duration::from_secs(4);
    let (_, watched) = manager.create_watched(spec).unwrap();
    let mut confirm_rx = watched.confirmation();

    let _ = manager.abandon_all(Duration::from_secs(10)).await;
    let (first_exit, _) =
        tokio::time::timeout(Duration::from_secs(10), watched.wait()).await.expect("terminal must exit after abandon_all");
    assert!(first_exit.stopped || first_exit.abandoned, "expected stopped/abandoned, got {first_exit:?}");

    let final_confirm = confirm_rx.borrow_and_update().clone();
    // Waiting again returns the same single exit without emitting any further confirmation or exit event.
    let (second_exit, _) = watched.wait().await;
    assert!(Arc::ptr_eq(&first_exit, &second_exit), "wait() must resolve to the same single exit");
    // Observe longer than `EXIT_CONFIRM_RETRY` (2 s) to verify late retry timers never fire again.
    let observe = contain::common::EXIT_CONFIRM_RETRY + Duration::from_millis(300);
    assert!(
        tokio::time::timeout(observe, confirm_rx.changed()).await.is_err() || *confirm_rx.borrow() == final_confirm,
        "confirmation state must not change after abandon_all"
    );
    let exit_events: Vec<_> = lock(&order).iter().filter(|(id, kind)| id == "t-aband-once" && *kind == "exit").cloned().collect();
    assert_eq!(exit_events.len(), 1, "exit event must fire exactly once");
    assert_eq!(lock(&exits).iter().filter(|(id, _)| id == "t-aband-once").count(), 1);
}

// TS: pty-exit.test.ts — 终端：子进程正常响应 SIGTERM 后不留下孙进程
#[cfg(unix)]
#[tokio::test]
async fn terminal_child_obeying_sigterm_leaves_no_grandchild() {
    let dir = crate::util::test_dir("pty-sigterm-gc");
    let pids = dir.join("pids.json");
    let probe = dir.join("probe.0");
    let script = concat!(
        "const fs=require('fs'),{spawn}=require('child_process');",
        "const [pids,probe]=process.argv.slice(1);",
        "const w=`for(const s of ['SIGTERM','SIGHUP','SIGINT'])process.on(s,()=>{});",
        "setInterval(()=>require('fs').appendFileSync(process.argv[1],'x'),100)`;",
        "const g=spawn(process.execPath,['-e',w,probe],{stdio:'ignore'});g.unref();",
        "process.on('SIGTERM',()=>process.exit(0));",
        "const t=setInterval(()=>{try{if(fs.statSync(probe).size>0){clearInterval(t);",
        "fs.writeFileSync(pids,JSON.stringify({child:process.pid,writers:[g.pid]}));}}catch{}},50);",
        "setInterval(()=>{},1000);"
    );
    let (manager, _, _, _) = manager();
    let spec = node("t-obey-gc", script, &[&pids.to_string_lossy(), &probe.to_string_lossy()]);
    manager.create(spec).unwrap();
    assert!(until(Duration::from_secs(30), || read_spawned(&pids).is_some()).await, "stand-in did not start");
    let spawned = read_spawned(&pids).unwrap();
    let mut all = spawned.writers.clone();
    all.push(spawned.child);
    let tracked = Tracked::take(&all);

    let exit = manager.stop("t-obey-gc").await.unwrap();
    let survivors = survivors_at_exit(&tracked).await;
    tracked.end();
    assert!(exit.stopped && !exit.abandoned, "expected stopped exit: {exit:?}");
    assert!(survivors.is_empty(), "grandchild survived SIGTERM stop: {survivors:?}");
    assert!(stopped_growing(&probe).await, "grandchild probe kept growing after stop");
}

// TS: pty-windows-exit.test.ts — Windows: 自然退出的伪终端只关闭控制台，不 fork 进程列表助手、不杀旧 PID、不留工作线程和管道
#[cfg(windows)]
const HANDLE_PROBE: &str = "AF_PTY_HANDLE_PROBE";

/// Runs `windows_natural_exit_handle_probe_entry` in a test process of its own, so the process
/// HandleCount it measures holds only this test's terminals, not handles of sibling tests running
/// in parallel in the same cargo test process.
#[cfg(windows)]
#[test]
fn windows_natural_exit_closes_console_without_leaking_workers_or_handles() {
    use std::os::windows::process::CommandExt;
    let out = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["pty::tests::windows_natural_exit_handle_probe_entry", "--exact", "--nocapture", "--test-threads=1"])
        .env(HANDLE_PROBE, "1")
        .stdin(std::process::Stdio::null())
        .creation_flags(contain::windows::CREATE_NO_WINDOW)
        .output()
        .unwrap();
    let (stdout, stderr) = (String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    assert!(out.status.success(), "handle probe failed: stdout={stdout} stderr={stderr}");
    assert!(stdout.contains("1 passed"), "handle probe did not run: stdout={stdout}");
    assert!(stdout.contains("AF_HANDLE_PROBE_MEASURED"), "handle probe skipped its measurement: stdout={stdout}");
}

/// Not a test of its own: the body that `windows_natural_exit_closes_console_without_leaking_workers_or_handles`
/// runs in a separate process. Does nothing in a normal run.
#[cfg(windows)]
#[tokio::test]
async fn windows_natural_exit_handle_probe_entry() {
    if std::env::var_os(HANDLE_PROBE).is_none() {
        return;
    }
    // `#![forbid(unsafe_code)]` and no `windows-sys` dependency in `agentflagship-kernel`:
    // query the current process HandleCount via PowerShell (without spawning a window) and also
    // verify every terminal closes its master/writer and stops its reader thread.
    let handle_count = || -> u32 {
        use std::os::windows::process::CommandExt;
        let out = std::process::Command::new("powershell")
            .args(["-NoProfile", "-Command", &format!("(Get-Process -Id {}).HandleCount", std::process::id())])
            .creation_flags(contain::windows::CREATE_NO_WINDOW)
            .output()
            .expect("powershell HandleCount query failed");
        assert!(out.status.success(), "HandleCount query failed: {}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8_lossy(&out.stdout).trim().parse::<u32>().expect("numeric HandleCount")
    };

    let (manager, data, _, _) = manager();
    let run_batch = |batch: usize| {
        let manager = manager.clone();
        let data = data.clone();
        async move {
            let mut group = Vec::new();
            for idx in 0..4 {
                let id = format!("tw-{batch}-{idx}");
                let (_, watched) = manager.create_watched(node(&id, "process.stdout.write('bye');process.exit(0)", &[])).unwrap();
                group.push((id, watched));
            }
            for (id, watched) in group {
                let (exit, scrollback) = watched.wait().await;
                assert_eq!(exit.code, Some(0), "terminal {id} exit: {exit:?}");
                assert!(!manager.has(&id), "terminal {id} still registered after exit");
                assert!(scrollback.contains("bye") || output(&data, &id).contains("bye"), "missing output for {id}");
                assert!(lock(&watched.0.master).is_none(), "master still open for {id}");
                assert!(lock(&watched.0.writer).is_none(), "writer still open for {id}");
                assert!(
                    until(Duration::from_secs(10), || watched.0.output_ended.load(Ordering::SeqCst)).await,
                    "reader thread still running for {id}"
                );
            }
        }
    };

    // Run batch 0 (4 concurrent terminals) first so all one-time ConPTY / worker-pool handles are
    // established before taking the baseline.
    run_batch(0).await;
    let handles_after_batch1 = handle_count();

    // Run 5 more batches (20 terminals total). +12 absorbs tokio blocking-pool thread churn inside
    // the probe process (measured 0..+4); a leak of 1 handle per terminal grows HandleCount by >= 20.
    for batch in 1..=5 {
        run_batch(batch).await;
    }

    assert!(
        until(Duration::from_secs(10), || handle_count() <= handles_after_batch1.saturating_add(12)).await,
        "process handle count leaked across 20 terminals: after_batch1={handles_after_batch1}, after_batch6={}",
        handle_count()
    );
    println!("AF_HANDLE_PROBE_MEASURED after_batch1={handles_after_batch1}");
}

// TS: program-launch.test.ts — node-pty: a prompt with line breaks, quotes and cmd.exe characters reaches an installed CLI byte for byte
#[tokio::test]
async fn pty_prompt_with_line_breaks_quotes_and_special_chars_reaches_cli_byte_for_byte() {
    let dir = crate::util::test_dir("pty-argv-exact");
    let out = dir.join("argv.json");
    let rec = dir.join("rec.cjs");
    std::fs::write(
        &rec,
        format!(
            "require('fs').writeFileSync({}, JSON.stringify(process.argv.slice(2)));\n",
            serde_json::to_string(&out.to_string_lossy()).unwrap()
        ),
    )
    .unwrap();

    const PROMPT: &str =
        "写入 src/core.ts\n第二行: \"quoted\" & | < > ^ % ! (x) 100% !VAR! %PATH%\r\nemoji 👨\u{200d}💻 tab\there \\\"\\ trailing\\";
    let args = ["-p", PROMPT, "\"starts and ends with quotes\"", "", "C:\\dir\\", "plain"];

    #[cfg(windows)]
    let program = {
        let shim = dir.join("fake-cli.cmd");
        let content = "@ECHO off\r\nGOTO start\r\n:find_dp0\r\nSET dp0=%~dp0\r\nEXIT /b\r\n:start\r\nSETLOCAL\r\nCALL :find_dp0\r\nSET \"_prog=node\"\r\nendLocal & goto #_undefined_# 2>NUL || title %COMSPEC% & \"%_prog%\"  \"%dp0%\\rec.cjs\" %*\r\n";
        std::fs::write(&shim, content).unwrap();
        shim
    };
    #[cfg(unix)]
    let program = {
        use std::os::unix::fs::PermissionsExt;
        let script = dir.join("fake-cli");
        std::fs::write(&script, format!("#!/bin/sh\nexec node \"{}\" \"$@\"\n", rec.display())).unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        script
    };

    let (manager, _, _, _) = manager();
    let spec = PtySpec::new(
        "t-argv-exact",
        "session-a",
        program.to_string_lossy().into_owned(),
        args.iter().map(|s| s.to_string()).collect(),
        dir.to_path_buf(),
    );
    let (_, watched) = manager.create_watched(spec).unwrap();
    let (exit, scrollback) = watched.wait().await;
    assert_eq!(exit.code, Some(0), "pty scrollback: {scrollback}");
    let got: Vec<String> = serde_json::from_str(&std::fs::read_to_string(&out).unwrap()).unwrap();
    assert_eq!(got, args);
}

// TS: program-launch.test.ts — Windows launches: npm shim as node, other batch files only through the narrow cmd.exe path, the rest refused
#[cfg(windows)]
#[tokio::test]
async fn pty_refuses_non_shim_batch_file() {
    // Intentional difference from TS (documented in platforms.md:56): PTY mode refuses all
    // non-shim batch files at launch instead of routing them through cmd.exe.
    let dir = crate::util::test_dir("pty-refuse-bat");
    let bat = dir.join("tool.bat");
    std::fs::write(&bat, "@echo off\r\necho hi\r\n").unwrap();
    let (manager, _, _, _) = manager();
    let spec = PtySpec::new("t-bat", "session-a", bat.to_string_lossy().into_owned(), vec![], dir.to_path_buf());
    assert!(matches!(manager.create(spec), Err(PtyError::Spawn(_))));
}

struct TestSurvivor(std::process::Child);

impl TestSurvivor {
    fn spawn() -> TestSurvivor {
        let mut cmd = std::process::Command::new("node");
        cmd.args(["-e", "setInterval(()=>{},1e9)"])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(contain::windows::CREATE_NO_WINDOW);
        }
        TestSurvivor(cmd.spawn().expect("spawn survivor node process"))
    }

    fn pid(&self) -> u32 {
        self.0.id()
    }

    fn is_alive(&mut self) -> bool {
        matches!(self.0.try_wait(), Ok(None))
    }
}

impl Drop for TestSurvivor {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn tuned_manager(timing: ConfirmTiming, hooks: TestHooks) -> (PtyManager, Seen, Exits, Order) {
    let data: Seen = Arc::default();
    let exits: Exits = Arc::default();
    let order: Order = Arc::default();
    let (d, e, o) = (data.clone(), exits.clone(), order.clone());
    let manager = PtyManager::with_test_tuning(
        Arc::new(move |event| match event {
            PtyEvent::Data { id, session_id, data } => lock(&d).push((id, session_id, data)),
            PtyEvent::LeaderExited { id, .. } => lock(&o).push((id, "leader")),
            PtyEvent::Exit { id, exit, .. } => {
                lock(&o).push((id.clone(), "exit"));
                lock(&e).push((id, exit));
            }
        }),
        timing,
        hooks,
    );
    (manager, data, exits, order)
}

#[test]
fn default_confirm_timing_matches_constants() {
    let (manager, _, _, _) = manager();
    assert_eq!(manager.timing, ConfirmTiming::DEFAULT);
    assert_eq!(ConfirmTiming::DEFAULT.quick, CONFIRM_QUICK);
    assert_eq!(ConfirmTiming::DEFAULT.retry, contain::common::EXIT_CONFIRM_RETRY);
    assert_eq!(ConfirmTiming::DEFAULT.limit, contain::common::EXIT_CONFIRM_LIMIT);
}

// TS: exit-confirm.test.ts — 超过确认时限仍有存活进程：放弃等待，只回调 onExit，不回调 onClosed
#[tokio::test]
async fn confirm_abandons_after_the_injected_limit_with_survivors() {
    let mut survivor = TestSurvivor::spawn();
    let spid = survivor.pid();
    let timing = ConfirmTiming { quick: Duration::from_millis(50), retry: Duration::from_millis(30), limit: Duration::from_millis(300) };
    let hooks =
        TestHooks { check: Some(Arc::new(move |_| containment::Check { confirmed: false, pids: vec![spid] })), ..Default::default() };
    let (manager, _, exits, order) = tuned_manager(timing, hooks);

    let started = Instant::now();
    let (_, watched) = manager.create_watched(node("t-e7-abandon", "", &[])).unwrap();
    let mut confirm_rx = watched.confirmation();
    let states = Arc::new(Mutex::new(vec![confirm_rx.borrow().clone()]));
    let states_bg = states.clone();
    let collector = tokio::spawn(async move {
        while confirm_rx.changed().await.is_ok() {
            lock(&states_bg).push(confirm_rx.borrow().clone());
        }
    });

    let (exit, _) =
        tokio::time::timeout(Duration::from_secs(15), watched.wait()).await.expect("confirm_abandons should settle within 15 s");
    let elapsed = started.elapsed();
    let _ = tokio::time::timeout(Duration::from_secs(2), collector).await;

    let seen_states = lock(&states).clone();
    let unconf_pos = seen_states
        .iter()
        .position(|s| matches!(s, Confirmation::Unconfirmed { reason, pids, .. } if reason == EXIT_UNCONFIRMED && pids == &[spid]))
        .unwrap_or_else(|| panic!("expected Unconfirmed with pid {spid}, saw: {seen_states:?}"));
    let aband_pos = seen_states
        .iter()
        .position(|s| matches!(s, Confirmation::Abandoned { pids, .. } if pids == &[spid]))
        .unwrap_or_else(|| panic!("expected Abandoned with pid {spid}, saw: {seen_states:?}"));
    assert!(unconf_pos < aband_pos, "Unconfirmed must precede Abandoned: {seen_states:?}");

    assert!(exit.abandoned, "expected abandoned=true, got {exit:?}");
    assert_eq!(exit.survivors, vec![spid]);
    assert_eq!(exit.code, Some(0));

    let events: Vec<&'static str> = lock(&order).iter().filter(|(id, _)| id == "t-e7-abandon").map(|(_, kind)| *kind).collect();
    assert_eq!(events, vec!["leader", "exit"], "LeaderExited must precede single Exit");
    assert_eq!(lock(&exits).iter().filter(|(id, _)| id == "t-e7-abandon").count(), 1);

    assert!(elapsed >= Duration::from_millis(300), "must wait full limit, elapsed={elapsed:?}");
    assert!(elapsed < Duration::from_secs(10), "took too long: {elapsed:?}");
    assert!(survivor.is_alive(), "unrelated survivor process must remain alive");
    assert!(!manager.has("t-e7-abandon"));
}

// TS: exit-confirm.test.ts — 超过确认时限仍有存活进程：放弃等待，只回调 onExit，不回调 onClosed
#[tokio::test]
async fn confirm_succeeds_once_members_are_gone_with_the_injected_timing() {
    let mut survivor = TestSurvivor::spawn();
    let spid = survivor.pid();
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let calls_hook = calls.clone();
    let timing = ConfirmTiming { quick: Duration::from_millis(50), retry: Duration::from_millis(30), limit: Duration::from_secs(5) };
    let hooks = TestHooks {
        check: Some(Arc::new(move |real| {
            let n = calls_hook.fetch_add(1, Ordering::SeqCst);
            if n < 3 { containment::Check { confirmed: false, pids: vec![spid] } } else { real.clone() }
        })),
        ..Default::default()
    };
    let (manager, _, _, _) = tuned_manager(timing, hooks);

    let (_, watched) = manager.create_watched(node("t-e7-recover", "", &[])).unwrap();
    let mut confirm_rx = watched.confirmation();
    let states = Arc::new(Mutex::new(vec![confirm_rx.borrow().clone()]));
    let states_bg = states.clone();
    let collector = tokio::spawn(async move {
        while confirm_rx.changed().await.is_ok() {
            lock(&states_bg).push(confirm_rx.borrow().clone());
        }
    });

    let (exit, _) =
        tokio::time::timeout(Duration::from_secs(15), watched.wait()).await.expect("confirm_succeeds should settle within 15 s");
    let _ = tokio::time::timeout(Duration::from_secs(2), collector).await;

    let seen_states = lock(&states).clone();
    assert!(
        seen_states.iter().any(|s| matches!(s, Confirmation::Unconfirmed { pids, .. } if pids == &[spid])),
        "expected intermediate Unconfirmed state, saw: {seen_states:?}"
    );
    assert_eq!(seen_states.last(), Some(&Confirmation::Confirmed), "expected final Confirmed, saw: {seen_states:?}");
    assert!(!exit.abandoned, "expected abandoned=false, got {exit:?}");
    assert!(survivor.is_alive(), "unrelated survivor must remain alive");
    assert!(!manager.has("t-e7-recover"));
}

/// Nobody is seen, and it cannot be confirmed that nobody is there: neither state says that a process is left.
#[tokio::test]
async fn an_exit_that_is_unsure_does_not_speak_of_survivors() {
    let timing = ConfirmTiming { quick: Duration::from_millis(50), retry: Duration::from_millis(30), limit: Duration::from_millis(300) };
    let hooks = TestHooks { check: Some(Arc::new(|_| containment::Check { confirmed: false, pids: Vec::new() })), ..Default::default() };
    let (manager, _, _, _) = tuned_manager(timing, hooks);
    let (_, watched) = manager.create_watched(node("t-unsure", "", &[])).unwrap();
    let mut states = watched.confirmation();
    let seen = tokio::spawn(async move {
        let mut seen = Vec::new();
        while states.changed().await.is_ok() {
            seen.push(states.borrow().clone());
        }
        seen
    });
    let (exit, _) = tokio::time::timeout(Duration::from_secs(15), watched.wait()).await.expect("it settles");
    assert!(exit.abandoned && exit.survivors.is_empty(), "{exit:?}");
    drop(watched);
    let seen = tokio::time::timeout(Duration::from_secs(5), seen).await.expect("the terminal is gone").unwrap();
    let said = |s: &Confirmation| match s {
        Confirmation::Unconfirmed { reason, .. } | Confirmation::Abandoned { reason, .. } => Some(reason.clone()),
        _ => None,
    };
    assert!(matches!(seen.last(), Some(Confirmation::Abandoned { .. })), "{seen:?}");
    let said: Vec<String> = seen.iter().filter_map(said).collect();
    assert!(said.len() >= 2 && said.iter().all(|reason| reason == EXIT_UNSURE), "{said:?}");
}

// TS: exit-confirm.test.ts — 停止请求未得到退出回报时进入退出未确认状态，重试结束进程组；确认后照常结算
#[cfg(unix)]
#[tokio::test]
async fn stop_enters_stop_unconfirmed_until_the_forced_kill_lands() {
    let dir = crate::util::test_dir("pty-e6-stop-unconf");
    let pid_file = dir.join("leader.pid");
    let script = concat!(
        "const fs=require('fs');",
        "for(const s of ['SIGTERM','SIGHUP','SIGINT'])process.on(s,()=>{});",
        "fs.writeFileSync(process.argv[1], String(process.pid));",
        "setInterval(()=>{}, 60000);"
    );

    let skip_kill = Arc::new(AtomicBool::new(true));
    let timing = ConfirmTiming { quick: Duration::from_millis(50), retry: Duration::from_millis(50), limit: Duration::from_secs(5) };
    let hooks = TestHooks { skip_kill: Some(skip_kill.clone()), ..Default::default() };
    let (manager, _, _, _) = tuned_manager(timing, hooks);

    let mut spec = node("t-e6-stop", script, &[&pid_file.to_string_lossy()]);
    spec.grace = Duration::from_millis(100);
    let (_, watched) = manager.create_watched(spec).unwrap();
    let mut confirm_rx = watched.confirmation();

    assert!(
        until(Duration::from_secs(10), || std::fs::read_to_string(&pid_file).ok().and_then(|s| s.trim().parse::<u32>().ok()).is_some())
            .await,
        "stubborn leader did not write its pid"
    );
    let leader_pid: u32 = std::fs::read_to_string(&pid_file).unwrap().trim().parse().unwrap();
    let tracked = Tracked::take(&[leader_pid]);

    let mgr_stop = manager.clone();
    let stop_handle = tokio::spawn(async move { mgr_stop.stop("t-e6-stop").await });

    let saw_stop_unconfirmed = tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            let state = confirm_rx.borrow().clone();
            if let Confirmation::Unconfirmed { reason, pids, .. } = state
                && reason == STOP_UNCONFIRMED
                && pids.contains(&leader_pid)
            {
                return true;
            }
            if confirm_rx.changed().await.is_err() {
                return false;
            }
        }
    })
    .await
    .expect("timed out waiting for STOP_UNCONFIRMED");
    assert!(saw_stop_unconfirmed, "expected Unconfirmed with STOP_UNCONFIRMED and leader pid {leader_pid}");

    skip_kill.store(false, Ordering::SeqCst);
    let exit = tokio::time::timeout(Duration::from_secs(15), stop_handle)
        .await
        .expect("stop did not finish within 15 s")
        .unwrap()
        .expect("terminal should exist");

    let alive = survivors_at_exit(&tracked).await;
    tracked.end();
    assert!(exit.stopped, "expected stopped=true, got {exit:?}");
    assert!(!exit.abandoned, "expected abandoned=false, got {exit:?}");
    assert_eq!(*confirm_rx.borrow(), Confirmation::Confirmed);
    assert!(alive.is_empty(), "leader {leader_pid} should no longer be alive: {alive:?}");
}

#[cfg(windows)]
#[test]
fn pty_refuses_a_command_line_over_budget() {
    let (manager, _, _, _) = manager();
    let big = "a".repeat(33_000);
    let spec = node("t-too-long", "process.exit(0)", &[&big]);
    let err = manager.create(spec).expect_err("expected CommandLineTooLong");
    assert!(matches!(err, PtyError::CommandLineTooLong(_)), "expected CommandLineTooLong, got: {err:?}");
    assert_eq!(manager.running(), 0);
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn pty_refuses_an_argument_longer_than_linux_takes() {
    use crate::process::cmdline::{LINUX_ARG_MAX_BYTES, TooLong};
    let (manager, _, _, _) = manager();
    // Bytes count, not characters: 43 690 characters and two letters are 131 072 bytes.
    let over = format!("{}ab", "字".repeat(LINUX_ARG_MAX_BYTES / 3));
    let err = manager.create(node("t-too-long", "process.exit(0)", &[&over])).expect_err("expected CommandLineTooLong");
    let PtyError::CommandLineTooLong(too_long) = err else { panic!("expected CommandLineTooLong, got: {err:?}") };
    assert_eq!(too_long, TooLong { units: LINUX_ARG_MAX_BYTES + 1, limit: LINUX_ARG_MAX_BYTES });
    assert_eq!(manager.running(), 0);
}

/// See `in_git_hook`: a kernel started from a hook must not send a terminal's git elsewhere.
#[tokio::test]
async fn a_terminal_does_not_get_the_git_variables_of_a_hook() {
    let Some(probe) =
        crate::process::git::tests::in_git_hook(concat!(module_path!(), "::a_terminal_does_not_get_the_git_variables_of_a_hook")).await
    else {
        return;
    };
    let (manager, ..) = manager();
    let mut spec = PtySpec::new("t-git", "session-a", probe.cli(), vec![], probe.own());
    // Not even when the caller's patch names one.
    spec.env = vec![("GIT_DIR".into(), Some("elsewhere".into()))];
    let (_, watched) = manager.create_watched(spec).unwrap();
    assert_eq!(watched.wait().await.0.code, Some(0));
    probe.check(&probe.own(), true);
}

/// The confirmation never sees the tree gone, so the terminal stays after its process has exited, as it does
/// while a grandchild survives.
fn never_confirmed() -> CheckHook {
    Arc::new(|_| Check { confirmed: false, pids: vec![1] })
}

fn with_hooks(hooks: TestHooks) -> PtyManager {
    PtyManager::with_test_tuning(Arc::new(|_| {}), ConfirmTiming::DEFAULT, hooks)
}

/// Prints every line it gets; `quit` ends it.
const READER: &str = "let b='';process.stdin.on('data',d=>{b+=d;for(let i;(i=b.search(/[\\r\\n]/))>=0;){const l=b.slice(0,i);\
    b=b.slice(i+1);if(l==='quit')process.exit(0);if(l)console.log('got:'+l);}});console.log('ready');setInterval(()=>{},1000)";

#[tokio::test]
async fn a_typed_line_is_handed_over_while_the_process_runs() {
    let (manager, seen, _, _) = manager();
    let (_, watched) = manager.create_watched(node("type-ok", READER, &[])).unwrap();
    assert!(wait_for_output(&seen, "type-ok", "ready").await);
    assert_eq!(manager.type_line_if("type-ok", "hello", &|| true), Typed::HandedOver);
    assert!(wait_for_output(&seen, "type-ok", "got:hello").await, "{}", output(&seen, "type-ok"));
    // No longer wanted when its turn came: the process does not get it.
    assert_eq!(manager.type_line_if("type-ok", "unwanted", &|| false), Typed::TooLate);
    assert_eq!(manager.type_line_if("type-ok", "next", &|| true), Typed::HandedOver);
    assert!(wait_for_output(&seen, "type-ok", "got:next").await);
    assert!(!output(&seen, "type-ok").contains("unwanted"));
    assert_eq!(manager.type_line_if("nobody", "hello", &|| true), Typed::NoTerminal);
    // The process runs, its input is closed.
    lock(&watched.0.writer).take();
    assert_eq!(manager.type_line_if("type-ok", "hello", &|| true), Typed::InputClosed);
    // Being stopped: whatever is written now, nobody will act on it.
    lock(&watched.0.stop).take();
    assert_eq!(manager.type_line_if("type-ok", "hello", &|| true), Typed::Ended);
    manager.abandon_all(Duration::from_secs(10)).await;
}

#[tokio::test]
async fn a_line_typed_after_the_process_exited_is_refused_although_the_terminal_is_still_there() {
    let manager = with_hooks(TestHooks { check: Some(never_confirmed()), ..Default::default() });
    let (_, watched) = manager.create_watched(node("type-late", "process.exit(1)", &[])).unwrap();
    watched.leader_exited().await.expect("the process exits");
    assert!(manager.has("type-late"), "the terminal outlives its process");
    assert_eq!(manager.type_line_if("type-late", "hello", &|| true), Typed::Ended);
    manager.abandon_all(Duration::from_secs(10)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_process_that_exits_right_after_the_write_is_not_reported_as_having_the_line() {
    let terminal: Arc<std::sync::OnceLock<Arc<Terminal>>> = Arc::default();
    let handle = terminal.clone();
    let after_typing: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
        let terminal = handle.get().expect("the terminal was started");
        for _ in 0..2000 {
            if terminal.leader_left() {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("the process did not exit");
    });
    let hooks = TestHooks { check: Some(never_confirmed()), after_typing: Some(after_typing), ..Default::default() };
    let manager = with_hooks(hooks);
    let (_, watched) = manager.create_watched(node("type-race", READER, &[])).unwrap();
    let _ = terminal.set(watched.0.clone());
    assert!(until(Duration::from_secs(20), || manager.scrollback("type-race").is_some_and(|t| t.contains("ready"))).await);
    let typing = manager.clone();
    let typed = tokio::task::spawn_blocking(move || typing.type_line_if("type-race", "quit", &|| true)).await.unwrap();
    assert_eq!(typed, Typed::LeftMeanwhile);
    manager.abandon_all(Duration::from_secs(10)).await;
}

#[tokio::test]
async fn a_process_that_is_being_stopped_is_no_longer_at_work_although_it_has_not_exited() {
    let manager = with_hooks(TestHooks { check: Some(never_confirmed()), ..Default::default() });
    manager.create_watched(node("type-stop", "setInterval(()=>{},1000)", &[])).unwrap();
    let (typed, run) = manager.type_line_for("type-stop", &Meant::Whoever, "hello", &|| true);
    assert!(run.is_some(), "there is a process");
    assert_eq!(typed, Typed::HandedOver);
    assert_eq!(manager.run_at_work("type-stop"), run);
    // Both on this thread, the second right after the first has asked for the end: nothing has been killed yet.
    let looking = async {
        assert!(!manager.leader_left_for_test("type-stop"), "not gone yet");
        assert_eq!(manager.run_at_work("type-stop"), None);
        manager.abandon("type-stop");
    };
    tokio::join!(manager.stop("type-stop"), looking);
    manager.abandon_all(Duration::from_secs(10)).await;
}

#[path = "pty_pause_tests.rs"]
mod pause;

#[test]
fn an_end_that_nobody_can_confirm_is_not_called_confirmed() {
    let (tx, rx) = watch::channel(Confirmation::Confirming);
    assert!(!finalize_confirmation(false, &[], containment::ReleaseOutcome::leader_only(), &tx), "nothing was given up");
    assert_eq!(*rx.borrow(), Confirmation::LeaderOnly);
    let (tx, rx) = watch::channel(Confirmation::Running);
    assert!(finalize_confirmation(true, &[7], containment::ReleaseOutcome::leader_only(), &tx));
    assert_eq!(*rx.borrow(), Confirmation::Running, "what was said when it was given up stands");
}

/// Without a Job (Windows) or a control socket (Linux). macOS has no degraded terminal.
#[cfg(not(target_os = "macos"))]
#[tokio::test]
async fn a_degraded_terminal_ends_without_a_confirmation() {
    let (manager, seen, _, _) = manager();
    let start = |id: &str, script: &str| {
        let _denied = containment::denied::deny();
        manager.create_watched(node(id, script, &[])).unwrap().1
    };
    let ends = start("ends", "process.exit(3)");
    let exit = tokio::time::timeout(Duration::from_secs(60), ends.wait()).await.expect("it ends").0;
    assert_eq!((exit.code, exit.containment, exit.abandoned), (Some(3), Some(Containment::Degraded), false));
    assert_eq!(*ends.confirmation().borrow(), Confirmation::LeaderOnly);
    assert!(ends.is_degraded());

    let stopped = start("stopped", "console.log('ready');setInterval(()=>{},1000)");
    assert!(wait_for_output(&seen, "stopped", "ready").await);
    let exit = manager.stop("stopped").await.unwrap();
    assert!(exit.stopped && !exit.abandoned, "{exit:?}");
    assert_eq!(*stopped.confirmation().borrow(), Confirmation::LeaderOnly);
    assert_eq!(stopped.0.contained.release(), containment::ReleaseOutcome::unconfirmed(None), "asked again it confirms nothing");

    let contained = manager.create_watched(node("contained", "0", &[])).unwrap().1;
    contained.wait().await;
    assert!(!contained.is_degraded());
    assert_eq!(*contained.confirmation().borrow(), Confirmation::Confirmed);

    // `kernel.log` has it too. Released from here, since what is logged is seen on its own thread only.
    let logged = start("logged", "console.log('ready');setInterval(()=>{},1000)");
    assert!(wait_for_output(&seen, "logged", "ready").await);
    crate::logging::taken_for_test();
    logged.0.contained.kill_tree();
    assert_eq!(logged.0.contained.release(), containment::ReleaseOutcome::leader_only());
    assert!(crate::logging::taken_for_test().iter().any(|line| line["message"] == containment::LEADER_ONLY));
    tokio::time::timeout(Duration::from_secs(60), logged.wait()).await.expect("it ends");
}

/// The other half of what the sweep of adopted processes relies on (`containment::children::being_created`): once
/// the lock is free the child is registered. Windows has no such sweep and registers no terminal.
#[cfg(unix)]
#[tokio::test]
async fn a_terminal_is_registered_before_the_spawn_lock_is_free() {
    let (manager, _, _, _) = manager();
    for denied in [false, true] {
        let _denied = denied.then(containment::denied::deny);
        containment::held::when_registered();
        let watched = manager.create_watched(node("registered", "0", &[])).unwrap().1;
        assert_eq!(containment::held::when_registered(), Some(true), "the lock was given back before");
        assert!(!containment::held::here(), "still held");
        tokio::time::timeout(Duration::from_secs(60), watched.wait()).await.expect("it ends");
    }
}

/// Why nothing more may be said: somebody who is not found any more, and runs on. Its parent is gone, and
/// with that the only way from the member to it.
#[cfg(windows)]
#[tokio::test]
async fn a_degraded_end_may_leave_somebody_behind() {
    let dir = crate::util::test_dir("pty-left");
    let file = dir.join("pid");
    let leaf = "setInterval(()=>{},1000)";
    let middle = format!(
        "const c=require('child_process').spawn(process.execPath,['-e',{leaf:?}],{{detached:true,windowsHide:true,stdio:'ignore'}});\
         c.unref();require('fs').writeFileSync({:?},String(c.pid))",
        file.to_string_lossy()
    );
    let root = format!(
        "require('child_process').spawnSync(process.execPath,['-e',{middle:?}],{{windowsHide:true,stdio:'ignore'}});\
         console.log('ready');process.stdin.once('data',()=>process.exit(0))"
    );
    let (manager, seen, _, _) = manager();
    let watched = {
        let _denied = containment::denied::deny();
        manager.create_watched(node("left", &root, &[])).unwrap().1
    };
    let ready = wait_for_output(&seen, "left", "ready").await;
    let tracked = Tracked::take(&[std::fs::read_to_string(&file).unwrap().parse().unwrap()]);
    let asked = manager.write("left", "go\n");
    let exit = tokio::time::timeout(Duration::from_secs(60), watched.wait()).await;
    let left = tracked.alive();
    tracked.end();
    assert!(ready && asked && exit.is_ok_and(|(exit, _)| !exit.abandoned));
    assert_eq!(left.len(), 1, "the case this is about");
    assert_eq!(*watched.confirmation().borrow(), Confirmation::LeaderOnly);
}
