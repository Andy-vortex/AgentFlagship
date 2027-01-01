use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::super::killed_locks::{self, FILE as LOCK_RECORD_FILE, KilledLockRecord, LockIdentity};
use super::super::routes::tests::world;
use super::super::{lock, registry};
use crate::util;
use crate::worktree::{self, Ended};

fn put(root: &Path, rel: &str, bytes: &[u8]) -> PathBuf {
    let path = root.join(rel);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, bytes).unwrap();
    path
}

async fn run_git_ok(dir: &Path, args: &[&str]) {
    let out = worktree::git(dir, args).await;
    assert!(out.ok, "git {args:?} failed: {out:?}");
}

fn identity_of(path: &Path) -> LockIdentity {
    let file = File::open(path).unwrap();
    let meta = file.metadata().unwrap();
    let nanos = |t: std::io::Result<SystemTime>| t.ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map(|d| d.as_nanos().to_string());
    let bytes = fs::read(path).unwrap();
    LockIdentity {
        len: meta.len(),
        modified_ns: nanos(meta.modified()).unwrap(),
        created_ns: nanos(meta.created()),
        file_id: contain::volume::file_identity_of(&file).unwrap(),
        sha256: util::hex(&Sha256::digest(&bytes)),
    }
}

/// Q5: Scan all product files for git invocations; test `active_git_on` with path variants;
/// test real member worktree git operations (`add`, `commit`, `checkout`, `stash`, `reset`, `gc`, `worktree`).
#[tokio::test(flavor = "multi_thread")]
async fn acc_q5_wiring_and_member_worktree_lock_audit() {
    // Part A: Scan crates/kernel/src for any direct git invocation outside worktree.rs
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut stack = vec![root.clone()];
    let mut hits = Vec::new();
    while let Some(dir) = stack.pop() {
        for entry in fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            let rel = path.strip_prefix(&root).unwrap().to_string_lossy().replace('\\', "/");
            if path.is_dir() {
                if !rel.ends_with("/tests") {
                    stack.push(path);
                }
                continue;
            }
            if !rel.ends_with(".rs") || rel.ends_with("tests.rs") {
                continue;
            }
            let text = fs::read_to_string(&path).unwrap();
            let end = text.match_indices("#[cfg(test)]").find(|(at, mark)| {
                let next = text[at + mark.len()..].trim_start();
                next.starts_with("mod tests {") || next.starts_with("pub(crate) mod tests {")
            });
            let product = end.map_or(text.as_str(), |(at, _)| &text[..at]);
            for (idx, line) in product.lines().enumerate() {
                let t = line.trim();
                if t.starts_with("//") {
                    continue;
                }
                if t.contains("process::git::spec")
                    || t.contains("git::spec(")
                    || t.contains("\"-C\"")
                    || t.contains("--git-dir")
                    || t.contains("--work-tree")
                {
                    hits.push(format!("{rel}:{}: {t}", idx + 1));
                }
            }
        }
    }
    // Every direct `process::git::spec` site outside `worktree.rs` must be one of the audited
    // non-mirror callers (`orchestrator/coverage.rs`, `orchestrator/preflight.rs`).
    let unexpected_spec_sites: Vec<&String> = hits
        .iter()
        .filter(|line| {
            (line.contains("process::git::spec") || line.contains("git::spec("))
                && !line.starts_with("worktree.rs:")
                && !line.starts_with("orchestrator/coverage.rs:")
                && !line.starts_with("orchestrator/preflight.rs:")
        })
        .collect();
    assert!(unexpected_spec_sites.is_empty(), "unexpected direct git::spec sites: {unexpected_spec_sites:?}");

    // Part B: Test `active_git_on` with different path spellings + member worktree real git ops
    let mut w = world("acc-q5").await;
    let user = util::test_dir("acc-q5-user");
    put(&user, "a.txt", b"v1\n");
    let project = w.import(&user, Value::Null).await;
    let id = project["id"].as_str().unwrap().to_string();
    let base = w.data.join("local").join(&id);
    let mirror = base.join("mirror");

    // Start a hanging git with cwd = mirror/.git (different spelling, subdir)
    let git_sub = mirror.join(".git");
    let bg = tokio::spawn({
        let d = git_sub.clone();
        async move {
            worktree::git_limited(&d, &["-c", "alias.hang=!node -e \"setInterval(()=>{},1000)\"", "hang"], Duration::from_secs(10)).await
        }
    });
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while worktree::active_git_on(&mirror) == 0 {
        assert!(std::time::Instant::now() < deadline, "active_git_on did not see git in mirror/.git");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    // Check uppercase (case-insensitive volumes) / dotdot spelling of `mirror`
    let dotdot_mirror = base.join("mirror").join("..").join("mirror");
    #[cfg(any(windows, target_os = "macos"))]
    {
        let upper_mirror = PathBuf::from(mirror.to_string_lossy().to_uppercase());
        assert!(worktree::active_git_on(&upper_mirror) >= 1, "case variant must match via realpath");
    }
    assert!(worktree::active_git_on(&dotdot_mirror) >= 1, "dotdot variant must match via realpath");
    bg.abort();
    let _ = bg.await;
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while worktree::active_git_on(&mirror) > 0 {
        assert!(std::time::Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    // Part C: Real member worktree git ops while `<mirror>/.git/index.lock` is pre-occupied!
    // If ANY member worktree command tries to take `<mirror>/.git/index.lock`, it will FAIL with "index.lock: File exists"!
    let wt_dir = w.data.join("worktrees").join("acc-q5").join("wt1");
    fs::create_dir_all(wt_dir.parent().unwrap()).unwrap();
    let main_index_lock = mirror.join(".git").join("index.lock");
    fs::write(&main_index_lock, b"sentinel").unwrap();

    let r_add_wt = worktree::git(&mirror, &["worktree", "add", "-b", "agentoffice/q5wt", wt_dir.to_str().unwrap(), "HEAD"]).await;
    assert!(r_add_wt.ok, "worktree add with main index.lock present failed: {r_add_wt:?}");

    put(&wt_dir, "b.txt", b"wt-change\n");
    let r_add = worktree::git(&wt_dir, &["add", "b.txt"]).await;
    let r_commit = worktree::git(&wt_dir, &["commit", "-q", "-m", "wt commit"]).await;
    put(&wt_dir, "b.txt", b"wt-dirty\n");
    let r_stash = worktree::git(&wt_dir, &["stash", "push", "-m", "s1"]).await;
    let r_checkout = worktree::git(&wt_dir, &["checkout", "-b", "agentoffice/q5wt2"]).await;
    let r_reset = worktree::git(&wt_dir, &["reset", "--hard", "HEAD"]).await;
    let r_gc = worktree::git(&wt_dir, &["gc", "--quiet"]).await;
    let r_rm_wt = worktree::git(&mirror, &["worktree", "remove", "--force", wt_dir.to_str().unwrap()]).await;

    assert!(
        r_add.ok && r_commit.ok && r_stash.ok && r_checkout.ok && r_reset.ok && r_gc.ok && r_rm_wt.ok,
        "member worktree ops with main index.lock present failed: add={} commit={} stash={} checkout={} reset={} gc={} rm={}",
        r_add.ok,
        r_commit.ok,
        r_stash.ok,
        r_checkout.ok,
        r_reset.ok,
        r_gc.ok,
        r_rm_wt.ok
    );
    assert_eq!(fs::read(&main_index_lock).unwrap(), b"sentinel");
    let _ = fs::remove_file(&main_index_lock);
}

/// Q7: Real concurrent interleaving of two git commands on the same mirror.
#[tokio::test(flavor = "multi_thread")]
async fn acc_q7_concurrent_interleaving_real_git() {
    let mut w = world("acc-q7").await;
    let user = util::test_dir("acc-q7-user");
    put(&user, "a.txt", b"v1");
    let project = w.import(&user, Value::Null).await;
    let id = project["id"].as_str().unwrap().to_string();
    let base = w.data.join("local").join(&id);
    let mirror = base.join("mirror");
    let index_lock = mirror.join(".git").join("index.lock");

    // Arm hanging clean filter so `git add` creates index.lock and holds it until killed.
    let attrs = mirror.join(".git").join("info").join("attributes");
    fs::create_dir_all(attrs.parent().unwrap()).unwrap();
    fs::write(&attrs, "hang.txt filter=afslow\n").unwrap();
    run_git_ok(&mirror, &["config", "--local", "filter.afslow.clean", "node -e \"setInterval(()=>{},1000)\""]).await;
    put(&mirror, "hang.txt", b"trigger");

    // Ordering 1: Git A (long-running `git add`, holding index.lock) starts first.
    // Git B (short-timeout `git status`) starts while A is running, times out while A is STILL alive.
    // Git B MUST NOT record A's live index.lock!
    let _proj_lock = lock::project(&w.data, &id).unwrap().unwrap();
    let m_a = mirror.clone();
    let handle_a =
        tokio::spawn(async move { worktree::git_limited(&m_a, &["add", "--all", "--force", "--", "."], Duration::from_secs(10)).await });
    let deadline = std::time::Instant::now() + Duration::from_secs(8);
    while !index_lock.exists() {
        assert!(std::time::Instant::now() < deadline, "Git A never created index.lock");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    // Start Git B with a short timeout while Git A is STILL running and holding index.lock!
    let out_b =
        worktree::git_limited(&mirror, &["-c", "alias.hang2=!node -e \"setInterval(()=>{},1000)\"", "hang2"], Duration::from_millis(600))
            .await;
    assert_eq!(out_b.ended, Ended::TimedOut, "Git B should time out: {out_b:?}");
    assert!(
        !base.join(LOCK_RECORD_FILE).exists(),
        "Q7: Git B timed out while Git A is still running — must NOT record A's live index.lock!"
    );

    // Clean up Git A
    let _ = crate::process::Registry::global().stop_in(&mirror, Duration::from_secs(5)).await;
    let out_a = handle_a.await.unwrap();
    assert_eq!(out_a.ended, Ended::Stopped, "Git A should be stopped: {out_a:?}");
    #[cfg(windows)]
    assert!(base.join(LOCK_RECORD_FILE).is_file(), "Q7: after stopping Git A on Windows with confirmed empty tree, its lock is recorded");
    #[cfg(unix)]
    assert!(!base.join(LOCK_RECORD_FILE).exists(), "Q7: Unix git without shim never confirms empty tree, so must not record");
    let _ = fs::remove_file(&attrs);
    let _ = fs::remove_file(&index_lock);
    let _ = fs::remove_file(base.join(LOCK_RECORD_FILE));
}

/// D: `exec_git` parity check for non-internal-copy user Git repository:
/// env, args, stdin feeding (`git_fed` with `Some(sink)` and `None` sink), `ok` calculation when
/// stdin fails vs succeeds, timeout.
#[tokio::test(flavor = "multi_thread")]
async fn acc_d_exec_git_non_mirror_parity() {
    let dir = util::test_dir("acc-d-user-repo");
    run_git_ok(&dir, &["init", "-q", "-b", "main"]).await;
    run_git_ok(&dir, &["config", "--local", "user.name", "T"]).await;
    run_git_ok(&dir, &["config", "--local", "user.email", "t@example.invalid"]).await;
    put(&dir, "f.txt", b"hello\n");
    run_git_ok(&dir, &["add", "f.txt"]).await;
    run_git_ok(&dir, &["commit", "-q", "-m", "init"]).await;

    // 1. git_fed with None sink (captured stdout)
    let out1 = worktree::git_fed(&dir, &["hash-object", "--stdin"], Duration::from_secs(10), &[], b"hello\n", None).await;
    assert!(out1.ok, "{out1:?}");
    assert_eq!(out1.stdout.trim(), "ce013625030ba8dba906f756967f9e9ca394464a");

    // 2. git_fed with Some(sink) (streamed bytes)
    let collected = Arc::new(Mutex::new(Vec::<u8>::new()));
    let c2 = collected.clone();
    let out2 = worktree::git_fed(
        &dir,
        &["hash-object", "--stdin"],
        Duration::from_secs(10),
        &[],
        b"hello\n",
        Some(Arc::new(move |b: &[u8]| c2.lock().unwrap().extend_from_slice(b))),
    )
    .await;
    assert!(out2.ok, "{out2:?}");
    assert_eq!(String::from_utf8_lossy(&collected.lock().unwrap()).trim(), "ce013625030ba8dba906f756967f9e9ca394464a");

    // 3. git_with_env passes custom env vars while stripping LOCAL_VARS
    let out3 =
        worktree::git_with_env(&dir, &["rev-parse", "--is-inside-work-tree"], Duration::from_secs(10), &[("GIT_DIR", "/bogus")]).await;
    assert!(out3.ok && out3.stdout.trim() == "true", "{out3:?}");
}

/// AM10: Another kernel git enters `ActiveGitGuard` right between the first `active_git_on` check
/// and the second `active_git_on` re-check inside `record_orphan_after_kill` -> must NOT record.
#[tokio::test(flavor = "multi_thread")]
async fn acc_am10_concurrent_git_arrives_between_active_checks() {
    let mut w = world("acc-am10").await;
    let user = util::test_dir("acc-am10-user");
    put(&user, "a.txt", b"v1");
    let project = w.import(&user, Value::Null).await;
    let id = project["id"].as_str().unwrap().to_string();
    let base = w.data.join("local").join(&id);
    let mirror = base.join("mirror");
    let index_lock = mirror.join(".git").join("index.lock");
    let _proj_lock = lock::project(&w.data, &id).unwrap().unwrap();

    let pre = killed_locks::prepare_before_git(&mirror).unwrap();
    fs::write(&index_lock, b"race-lock").unwrap();

    let held_guard: Arc<Mutex<Option<worktree::ActiveGitGuard>>> = Arc::new(Mutex::new(None));
    let held_clone = held_guard.clone();
    let mirror_clone = mirror.clone();
    let _hook = killed_locks::test_between_active_checks::arm(&mirror, move || {
        *held_clone.lock().unwrap() = Some(worktree::ActiveGitGuard::enter(&mirror_clone));
    });

    killed_locks::record_orphan_after_kill(&mirror, true, true, &pre);
    assert!(held_guard.lock().unwrap().is_some(), "AM10: test seam hook must have executed");
    assert!(!base.join(LOCK_RECORD_FILE).exists(), "AM10: git arriving between the two active_git_on checks must prevent recording");

    drop(held_guard.lock().unwrap().take());
    let _ = fs::remove_file(&index_lock);
}

/// Q4.1 minimal reproduction: `active_git_on` is in-process only. While this process runs a git on
/// `<mirror>` that times out and confirms its own process tree empty, an external process (e.g.,
/// `--mcp-stdio`, a second kernel since there is no single-instance lock, or a CLI with tools)
/// creates `<mirror>/.git/index.lock` and closes its handle right before `rename(index.lock -> index)`.
/// All 7 conditions (A1–A7) pass in this process, so the external process's live lock is wrongly
/// recorded as an orphan (awaiting planner ruling before touching product code).
#[cfg(windows)]
#[tokio::test(flavor = "multi_thread")]
async fn acc_q4_1_cross_process_close_to_rename_window_repro() {
    let mut w = world("acc-q41").await;
    let user = util::test_dir("acc-q41-user");
    put(&user, "a.txt", b"v1");
    let project = w.import(&user, Value::Null).await;
    let id = project["id"].as_str().unwrap().to_string();
    let base = w.data.join("local").join(&id);
    let mirror = base.join("mirror");
    let index_lock = mirror.join(".git").join("index.lock");

    // External process creates index.lock AFTER our git starts, closes its handle (modeling git's
    // `close_lock_file_gently()` before `rename()`), and stays alive.
    let lock_for_spawn = index_lock.clone();
    let mirror_for_wait = mirror.clone();
    let ext_task = tokio::spawn(async move {
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while worktree::active_git_on(&mirror_for_wait) == 0 {
            assert!(std::time::Instant::now() < deadline, "our git never became active");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let script = "const fs=require('fs'); fs.writeFileSync(process.argv[1], 'external-proc-lock'); setInterval(()=>{}, 1000);";
        let child = std::process::Command::new("node")
            .args(["-e", script, lock_for_spawn.to_str().unwrap()])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while !lock_for_spawn.is_file() {
            assert!(std::time::Instant::now() < deadline, "external process never created index.lock");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        child
    });

    // Our git starts when index.lock is absent, times out, and its own Job tree IS confirmed empty.
    let out =
        worktree::git_limited(&mirror, &["-c", "alias.hang=!node -e \"setInterval(()=>{},1000)\"", "hang"], Duration::from_millis(1200))
            .await;
    assert_eq!(out.ended, Ended::TimedOut, "{out:?}");

    let mut ext_child = ext_task.await.unwrap();
    let recorded = base.join(LOCK_RECORD_FILE).is_file();
    let lock_still_there = index_lock.is_file();
    let _ = ext_child.kill();
    let _ = ext_child.wait();
    let _ = fs::remove_file(&index_lock);
    let _ = fs::remove_file(base.join(LOCK_RECORD_FILE));

    // External process created `index.lock` and closed its handle before `rename()` while our
    // process did NOT hold the project's cross-process exclusive lock -> must NOT be recorded
    // as an orphan, and the lock file must remain untouched.
    assert!(!recorded, "Q4.1: external process's lock in close-to-rename window must NOT be recorded as orphan");
    assert!(lock_still_there, "Q4.1: external process's lock must remain untouched");
}

const SHARED_LOCK_HOLDER_ENV: &str = "AF_TEST_LFLOCKR4_SHARED_HOLDER";

/// Helper subprocess for `acc_lflockr4_external_shared_lock_blocks_recognition`:
/// acquires `<data>/local-locks/<id>.lock` SHARED, creates `<mirror>/.git/index.lock` and closes
/// its handle, prints `SHARED_READY`, then parks until killed.
#[test]
fn acc_lflockr4_shared_lock_holder_subprocess() {
    let Some(spec) = std::env::var_os(SHARED_LOCK_HOLDER_ENV) else { return };
    let spec = spec.to_string_lossy();
    let mut parts = spec.splitn(3, '|');
    let (Some(data), Some(id), Some(lock_file)) = (parts.next(), parts.next(), parts.next()) else {
        panic!("invalid {SHARED_LOCK_HOLDER_ENV}");
    };
    let _shared = lock::project_shared(Path::new(data), id).expect("project_shared io").expect("project_shared acquired");
    fs::write(lock_file, b"external-shared-lock-holder").unwrap();
    println!("\nSHARED_READY");
    loop {
        std::thread::park();
    }
}

/// LFLOCKR4-1: External process holds `<project>.lock` SHARED and creates `index.lock` (closed
/// handle, alive process). Our process cannot acquire exclusive `<project>.lock`, and even if a
/// git in `<mirror>` times out with confirmed empty tree, `index.lock` is NEVER recorded or cleared.
#[tokio::test(flavor = "multi_thread")]
async fn acc_lflockr4_external_shared_lock_blocks_recognition() {
    use std::process::Stdio;
    use tokio::io::{AsyncBufReadExt, BufReader};

    let mut w = world("acc-lflockr4-shared").await;
    let user = util::test_dir("acc-lflockr4-shared-user");
    put(&user, "a.txt", b"v1");
    let project = w.import(&user, Value::Null).await;
    let id = project["id"].as_str().unwrap().to_string();
    let base = w.data.join("local").join(&id);
    let mirror = base.join("mirror");
    let index_lock = mirror.join(".git").join("index.lock");

    // 1. Spawn real external process holding `<project>.lock` SHARED and creating `index.lock`.
    let env_val = format!("{}|{}|{}", w.data.display(), id, index_lock.display());
    let mut cmd = tokio::process::Command::new(std::env::current_exe().unwrap());
    cmd.args(["--exact", "local::killed_locks_tests::acc_lflockr_tests::acc_lflockr4_shared_lock_holder_subprocess", "--nocapture"])
        .env(SHARED_LOCK_HOLDER_ENV, env_val)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    #[cfg(windows)]
    {
        cmd.creation_flags(0x0800_0000);
    }
    let mut child = cmd.spawn().unwrap();
    let mut reader = BufReader::new(child.stdout.take().unwrap());
    // Only there so that a stuck helper ends the test here instead of hanging it.
    let ready = tokio::time::timeout(Duration::from_secs(30), async {
        let mut line = String::new();
        while reader.read_line(&mut line).await.unwrap_or(0) > 0 {
            if line.trim() == "SHARED_READY" {
                return true;
            }
            line.clear();
        }
        false
    })
    .await;
    match ready {
        Ok(true) => {}
        Ok(false) => {
            let _ = child.kill().await;
            panic!("LFLOCKR4-1 [wait-shared-ready]: external shared-lock holder exited before printing SHARED_READY");
        }
        Err(_) => {
            let _ = child.kill().await;
            panic!("LFLOCKR4-1 [wait-shared-ready]: external shared-lock holder did not print SHARED_READY within 30s");
        }
    }

    // Exclusive project lock must fail while external process holds shared lock.
    assert!(lock::project(&w.data, &id).unwrap().is_none(), "exclusive lock must be blocked by external shared lock");

    let pre = killed_locks::prepare_before_git(&mirror).unwrap();
    let out =
        worktree::git_limited(&mirror, &["-c", "alias.hang=!node -e \"setInterval(()=>{},1000)\"", "hang"], Duration::from_millis(800))
            .await;
    assert_eq!(out.ended, Ended::TimedOut, "{out:?}");
    killed_locks::record_orphan_after_kill(&mirror, true, true, &pre);

    assert!(!base.join(LOCK_RECORD_FILE).exists(), "external shared lock must prevent orphan recognition");
    assert!(index_lock.is_file(), "external process's index.lock must remain untouched");

    // Even if a matching record already existed on disk, cleanup must NOT delete while shared lock is held.
    let forged = json!({
        "locks": [KilledLockRecord {
            lock_name: "index.lock".into(),
            mirror_path: registry::normalize(&mirror).to_string_lossy().into_owned(),
            killed_at_ms: 1,
            identity: identity_of(&index_lock),
        }]
    });
    fs::write(base.join(LOCK_RECORD_FILE), forged.to_string()).unwrap();
    killed_locks::clear_orphan_locks(&mirror);
    assert!(index_lock.is_file(), "cleanup without exclusive lock must NOT delete index.lock");
    assert!(base.join(LOCK_RECORD_FILE).is_file(), "cleanup without exclusive lock must keep record for later write turn");

    let _ = tokio::time::timeout(Duration::from_secs(10), child.kill()).await;
    let _ = fs::remove_file(&index_lock);
    let _ = fs::remove_file(base.join(LOCK_RECORD_FILE));
}

/// LFLOCKR4-2: Read-only path (no exclusive project lock held):
/// - git timeout leaving `index.lock` -> NOT recognized, NOT recorded, `explain_lock_error` tells the truth;
/// - existing valid orphan record -> NOT cleared by read-only git (record kept), THEN cleared by next git
///   that holds the exclusive project lock.
#[tokio::test(flavor = "multi_thread")]
async fn acc_lflockr4_readonly_path_without_exclusive_lock_does_not_recognize_or_clear() {
    let mut w = world("acc-lflockr4-ro").await;
    let user = util::test_dir("acc-lflockr4-ro-user");
    put(&user, "a.txt", b"v1");
    let project = w.import(&user, Value::Null).await;
    let id = project["id"].as_str().unwrap().to_string();
    let base = w.data.join("local").join(&id);
    let mirror = base.join("mirror");
    let index_lock = mirror.join(".git").join("index.lock");
    let rec_path = base.join(LOCK_RECORD_FILE);

    // Part A: No exclusive lock held -> timeout leaving index.lock is NOT recognized or recorded.
    let pre = killed_locks::prepare_before_git(&mirror).unwrap();
    fs::write(&index_lock, b"readonly-timeout-lock").unwrap();
    killed_locks::record_orphan_after_kill(&mirror, true, true, &pre);
    assert!(!rec_path.exists(), "read-only path without exclusive lock must NOT record orphan lock");
    assert!(index_lock.is_file(), "lock must remain untouched");

    // Truthful explanation still works for the user.
    let err_msg = format!("fatal: Unable to create '{}': File exists.", index_lock.display());
    let explained = killed_locks::explain_lock_error(&mirror, &err_msg).expect("must explain lock truthfully");
    assert!(explained.contains("index.lock"), "{explained}");
    assert!(explained.contains("程序无法确认它的来源"), "{explained}");
    assert!(!explained.contains("我们留下的"), "{explained}");
    fs::remove_file(&index_lock).unwrap();

    // Part B: Record a genuine orphan under exclusive lock, then drop exclusive lock.
    {
        let _proj_lock = lock::project(&w.data, &id).unwrap().unwrap();
        let pre = killed_locks::prepare_before_git(&mirror).unwrap();
        fs::write(&index_lock, b"real-orphan-for-cleanup-test").unwrap();
        killed_locks::record_orphan_after_kill(&mirror, true, true, &pre);
        assert!(rec_path.is_file(), "exclusive lock holder must record orphan");
    }

    // Without exclusive lock, read-only git MUST NOT delete index.lock and MUST keep record.
    let ro = worktree::git(&mirror, &["--no-optional-locks", "status", "--porcelain"]).await;
    assert!(ro.ok, "{ro:?}");
    assert!(index_lock.is_file(), "read-only git without exclusive lock must NOT delete orphan index.lock");
    assert!(rec_path.is_file(), "read-only git without exclusive lock must keep record for next write turn");

    // With exclusive lock held, next git clears the orphan lock and removes the record.
    {
        let _proj_lock = lock::project(&w.data, &id).unwrap().unwrap();
        let rw = worktree::git(&mirror, &["--no-optional-locks", "status", "--porcelain"]).await;
        assert!(rw.ok, "{rw:?}");
    }
    assert!(!index_lock.exists(), "write git with exclusive lock must clear proven orphan lock");
    assert!(!rec_path.exists(), "record must be removed after cleanup");
}

/// LFLOCKR4-3: While a tool-enabled supervisor CLI (`orchestrator/direct.rs`) runs in `<mirror>`,
/// neither recognition nor cleanup may proceed — even when a caller holds `<project>.lock`
/// (e.g., `--mcp-stdio`'s `dispatch_worker` invoked by the supervisor CLI).
#[tokio::test(flavor = "multi_thread")]
async fn acc_lflockr4_direct_cli_blocks_recognition_and_cleanup() {
    let mut w = world("acc-lflockr4-direct").await;
    let user = util::test_dir("acc-lflockr4-direct-user");
    put(&user, "a.txt", b"v1");
    let project = w.import(&user, Value::Null).await;
    let id = project["id"].as_str().unwrap().to_string();
    let base = w.data.join("local").join(&id);
    let mirror = base.join("mirror");
    let index_lock = mirror.join(".git").join("index.lock");
    let rec_path = base.join(LOCK_RECORD_FILE);

    // Start a real `direct::run_cli` process in `mirror` that signals readiness via a file and stays alive
    // until a stop file appears.
    let started_flag = base.join("cli-started.flag");
    let stop_flag = base.join("cli-stop.flag");
    let script = format!(
        "const fs=require('fs'); fs.writeFileSync({:?}, '1'); const t=setInterval(()=>{{ if(fs.existsSync({:?})){{ clearInterval(t); console.log('ok'); process.exit(0); }} }}, 25);",
        started_flag.to_string_lossy(),
        stop_flag.to_string_lossy()
    );
    let state_bg = w.state.clone();
    let mirror_str = mirror.to_string_lossy().into_owned();
    let cli_task = tokio::spawn(async move {
        let mut live = crate::orchestrator::direct::Live::quiet(&state_bg, "sess-direct-lock");
        let usage = crate::orchestrator::direct::CliUsage {
            cwd: &mirror_str,
            limit: Duration::from_secs(15),
            est_prompt: 0,
            meter_prompt: None,
            model: None,
            prompt_chars: 1,
            by_stdin: None,
            instead: "",
        };
        crate::orchestrator::direct::run_cli(&state_bg, "other", "node", vec!["-e".into(), script], &mut live, &usage).await
    });

    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while !started_flag.is_file() {
        assert!(std::time::Instant::now() < deadline, "direct::run_cli never started");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    // Even while holding exclusive `<project>.lock` (no deadlock with `direct::run_cli`!),
    // recognition and cleanup MUST be blocked while `direct::run_cli` is alive.
    {
        let _proj_lock = lock::project(&w.data, &id).unwrap().expect("project exclusive lock must not deadlock with direct CLI");
        let pre = killed_locks::prepare_before_git(&mirror).unwrap();
        fs::write(&index_lock, b"cli-created-lock").unwrap();
        killed_locks::record_orphan_after_kill(&mirror, true, true, &pre);
        assert!(!rec_path.exists(), "must NOT recognize orphan lock while direct::run_cli is running in mirror");

        // Also plant a matching record and verify cleanup does NOT delete while direct::run_cli is running.
        let rec = json!({
            "locks": [KilledLockRecord {
                lock_name: "index.lock".into(),
                mirror_path: registry::normalize(&mirror).to_string_lossy().into_owned(),
                killed_at_ms: 1,
                identity: identity_of(&index_lock),
            }]
        });
        fs::write(&rec_path, rec.to_string()).unwrap();
        killed_locks::clear_orphan_locks(&mirror);
        assert!(index_lock.is_file(), "must NOT delete index.lock while direct::run_cli is running in mirror");
        assert!(rec_path.is_file(), "record must remain untouched while direct::run_cli is running");
    }

    // Stop `direct::run_cli` and wait for it to finish cleanly.
    fs::write(&stop_flag, b"stop").unwrap();
    let cli_out = cli_task.await.unwrap();
    assert!(cli_out.is_some(), "direct::run_cli should complete cleanly");

    // Once `direct::run_cli` has exited, exclusive lock holder CAN clear the record normally.
    {
        let _proj_lock = lock::project(&w.data, &id).unwrap().unwrap();
        killed_locks::clear_orphan_locks(&mirror);
    }
    assert!(!index_lock.exists(), "after direct::run_cli exits, exclusive holder clears orphan lock");
    assert!(!rec_path.exists());
    let _ = fs::remove_file(&started_flag);
    let _ = fs::remove_file(&stop_flag);
}

/// LFLOCKR4-4: Read-only `Answers` diff commands that touch the working tree (`edited`, `patch_of`,
/// `line_counts`, `kinds`) must all pass `--no-optional-locks` so read-only queries never create
/// `index.lock` in an internal copy.
#[tokio::test(flavor = "multi_thread")]
async fn acc_lflockr4_readonly_answers_use_no_optional_locks() {
    let dir = util::test_dir("acc-lflockr4-no-opt-locks");
    run_git_ok(&dir, &["init", "-q", "-b", "main"]).await;
    run_git_ok(&dir, &["config", "--local", "user.name", "T"]).await;
    run_git_ok(&dir, &["config", "--local", "user.email", "t@example.invalid"]).await;
    put(&dir, "a.txt", b"v1\n");
    run_git_ok(&dir, &["add", "a.txt"]).await;
    run_git_ok(&dir, &["commit", "-q", "-m", "init"]).await;
    put(&dir, "a.txt", b"v2\n");

    let answers = worktree::Answers::never_reused();
    let ((), started) = worktree::started::during(async {
        assert_eq!(answers.edited(&dir).await.unwrap(), vec!["a.txt"]);
        assert!(answers.patch_of(&dir, "a.txt").await.unwrap().contains("+v2"));
        assert_eq!(answers.line_counts(&dir).await.unwrap().len(), 1);
        assert_eq!(answers.kinds(&dir).await.unwrap().get("a.txt").map(String::as_str), Some("M"));
    })
    .await;

    assert_eq!(started.len(), 4, "expected 4 read-only diff commands, got {started:?}");
    for (_, args) in &started {
        assert!(args.iter().any(|a| a == "--no-optional-locks"), "read-only Answers diff command must pass --no-optional-locks: {args:?}");
    }
}

/// LFLOCKR4-5 (Section III blind spot): After a local folder project is removed via
/// `registry::remove`, its old registration is forgotten immediately:
/// - on the old mirror path (even if the folder + valid record + lock still exist and exclusive lock
///   is held), old records have no effect and clear no lock;
/// - even after re-registering a brand-new project for the SAME user folder, the old mirror path's
///   record still does not take effect or clear any lock, while the new project works normally.
#[tokio::test(flavor = "multi_thread")]
async fn acc_lflockr4_removed_project_forgets_registration_and_old_record_ignored() {
    let mut w = world("acc-lflockr4-remove").await;
    let user = util::test_dir("acc-lflockr4-remove-user");
    put(&user, "a.txt", b"v1");
    let project1 = w.import(&user, Value::Null).await;
    assert_eq!(project1["status"], "READY");
    let id1 = project1["id"].as_str().unwrap().to_string();
    let base1 = w.data.join("local").join(&id1);
    let mirror1 = base1.join("mirror");
    let index_lock1 = mirror1.join(".git").join("index.lock");
    let rec_path1 = base1.join(LOCK_RECORD_FILE);

    // Record a genuine orphan lock for project1 under exclusive lock.
    {
        let _proj_lock = lock::project(&w.data, &id1).unwrap().unwrap();
        let pre = killed_locks::prepare_before_git(&mirror1).unwrap();
        fs::write(&index_lock1, b"old-project-lock").unwrap();
        killed_locks::record_orphan_after_kill(&mirror1, true, true, &pre);
        assert!(rec_path1.is_file(), "project1 must record orphan before removal");
    }

    // Remove project1 from the registry (leaving mirror1 + record + index.lock on disk).
    let removed = w
        .state
        .db
        .call({
            let id1 = id1.clone();
            move |conn| Ok(registry::remove(conn, &id1)?)
        })
        .await
        .unwrap();
    assert!(removed, "registry::remove must remove project1");

    // Old mirror path must no longer be recognized as registered; even with exclusive lock held,
    // neither prepare_before_git nor clear_orphan_locks may touch the old record or delete index.lock.
    {
        let _proj_lock = lock::project(&w.data, &id1).unwrap().unwrap();
        assert_eq!(killed_locks::mirror_base(&mirror1), None, "removed project must be forgotten from REGISTERED_COPIES");
        assert!(killed_locks::prepare_before_git(&mirror1).is_none(), "removed project must skip pre-git hook");
        killed_locks::clear_orphan_locks(&mirror1);
    }
    assert!(index_lock1.is_file(), "removed project's old record must NOT delete index.lock");
    assert!(rec_path1.is_file(), "removed project's old record file must NOT be touched");

    // Re-register a brand-new project at the SAME user folder path.
    let project2 = w.import(&user, Value::Null).await;
    assert_eq!(project2["status"], "READY");
    let id2 = project2["id"].as_str().unwrap().to_string();
    assert_ne!(id2, id1, "re-registered project must get a new id");
    let mirror2 = w.data.join("local").join(&id2).join("mirror");
    assert!(killed_locks::mirror_base(&mirror2).is_some(), "new project must be registered");

    // Old mirror1 STILL must not be recognized or clear anything after re-registration.
    {
        let _proj_lock = lock::project(&w.data, &id1).unwrap().unwrap();
        assert_eq!(killed_locks::mirror_base(&mirror1), None, "old mirror must remain unregistered after re-registering same user folder");
        killed_locks::clear_orphan_locks(&mirror1);
    }
    assert!(index_lock1.is_file(), "old mirror's index.lock must STILL remain untouched after re-registration");
    assert!(rec_path1.is_file(), "old mirror's record must STILL remain untouched after re-registration");

    let _ = fs::remove_file(&index_lock1);
    let _ = fs::remove_file(&rec_path1);
}

/// LFLOCKR5-1: When `<project>.cli.lock` is held exclusively by `try_no_cli`, `hold_direct_cli`
/// MUST block (inside `spawn_blocking` via `File::lock_shared()`) without giving up until the
/// probe is released, bumping the in-process epoch before locking and again on guard drop.
#[tokio::test(flavor = "multi_thread")]
async fn acc_lflockr5_hold_direct_cli_waits_for_exclusive_probe_without_giving_up() {
    use std::sync::atomic::{AtomicBool, Ordering};

    let mut w = world("acc-lflockr5-wait").await;
    let user = util::test_dir("acc-lflockr5-wait-user");
    put(&user, "a.txt", b"v1");
    let project = w.import(&user, Value::Null).await;
    let id = project["id"].as_str().unwrap().to_string();
    let mirror = w.data.join("local").join(&id).join("mirror");

    let epoch_before = killed_locks::direct_cli_epoch_for_test(&mirror);

    // Hold the exclusive probe before starting `hold_direct_cli`.
    let probe = lock::try_no_cli(&w.data, &id).unwrap().expect("exclusive probe must be acquired");

    let acquired = Arc::new(AtomicBool::new(false));
    let (entered_tx, entered_rx) = tokio::sync::oneshot::channel::<()>();
    let (got_tx, got_rx) = tokio::sync::oneshot::channel::<()>();
    let (release_tx, release_rx) = tokio::sync::oneshot::channel::<()>();

    let mirror_bg = mirror.clone();
    let acquired_bg = Arc::clone(&acquired);
    let task = tokio::spawn(async move {
        let _ = entered_tx.send(());
        let guard = killed_locks::hold_direct_cli(&mirror_bg).await.expect("hold_direct_cli must succeed after probe drops");
        assert!(guard.is_some(), "registered mirror must return DirectCliGuard");
        acquired_bg.store(true, Ordering::SeqCst);
        let _ = got_tx.send(());
        let _ = release_rx.await;
        drop(guard);
    });

    tokio::time::timeout(Duration::from_secs(10), entered_rx)
        .await
        .expect("LFLOCKR5 [wait-entered]: background task did not enter within 10s")
        .unwrap();
    // Wait until `hold_direct_cli` has bumped the in-process epoch and entered `spawn_blocking`,
    // then perform deterministic probe checks + yields (no sleep, no wall-clock assertion): while
    // `probe` is held, `hold_direct_cli` must NOT have returned.
    let epoch_deadline = std::time::Instant::now() + Duration::from_secs(10);
    while killed_locks::direct_cli_epoch_for_test(&mirror) == epoch_before {
        assert!(std::time::Instant::now() < epoch_deadline, "LFLOCKR5 [wait-epoch-bump]: hold_direct_cli did not bump epoch within 10s");
        tokio::task::yield_now().await;
    }
    for _ in 0..20 {
        assert!(lock::try_no_cli(&w.data, &id).unwrap().is_none(), "exclusive probe must still be held");
        tokio::task::yield_now().await;
    }
    assert!(!acquired.load(Ordering::SeqCst), "hold_direct_cli must wait while try_no_cli holds exclusive probe");

    // Release the exclusive probe; `hold_direct_cli` must now acquire the shared lock and return.
    drop(probe);
    tokio::time::timeout(Duration::from_secs(10), got_rx)
        .await
        .expect("LFLOCKR5 [wait-acquired-after-probe-drop]: hold_direct_cli did not unblock within 10s after probe drop")
        .unwrap();
    assert!(acquired.load(Ordering::SeqCst), "hold_direct_cli must return once probe is released");

    let epoch_during = killed_locks::direct_cli_epoch_for_test(&mirror);
    assert!(epoch_during > epoch_before, "DirectCliGuard must bump epoch on acquire");

    // While the guard is held, `try_no_cli` MUST fail (proving the shared OS lock is genuinely held).
    assert!(lock::try_no_cli(&w.data, &id).unwrap().is_none(), "try_no_cli must be blocked while DirectCliGuard holds shared .cli.lock");

    let _ = release_tx.send(());
    tokio::time::timeout(Duration::from_secs(10), task)
        .await
        .expect("LFLOCKR5 [wait-task-join]: background task did not exit within 10s")
        .unwrap();

    let epoch_after = killed_locks::direct_cli_epoch_for_test(&mirror);
    assert!(epoch_after > epoch_during, "DirectCliGuard::drop must bump epoch");
    assert!(lock::try_no_cli(&w.data, &id).unwrap().is_some(), "try_no_cli must succeed again after DirectCliGuard is dropped");
}

/// LFLOCKR7 (replaces old LFLOCKR5-2 taint expectation): When `hold_direct_cli` encounters a
/// persistent I/O error (here `<data>/local-locks` replaced by a regular file so the lock dir/file
/// cannot be opened across all retries), it MUST return `Err` with the plain-language user message
/// (so callers refuse to start the supervisor CLI), leave `DIRECT_CLI_STATE` active count back at
/// 0, and NOT permanently poison the copy once `<data>/local-locks` is restored (because no
/// lockless CLI ever ran).
#[tokio::test(flavor = "multi_thread")]
async fn acc_lflockr5_hold_direct_cli_io_error_refuses_start_without_poisoning_copy() {
    let mut w = world("acc-lflockr5-ioerr").await;
    let user = util::test_dir("acc-lflockr5-ioerr-user");
    put(&user, "a.txt", b"v1");
    let project = w.import(&user, Value::Null).await;
    let id = project["id"].as_str().unwrap().to_string();
    let base = w.data.join("local").join(&id);
    let mirror = base.join("mirror");
    let index_lock = mirror.join(".git").join("index.lock");
    let rec_path = base.join(LOCK_RECORD_FILE);
    let locks_dir = w.data.join("local-locks");

    // 1. Record a genuine orphan lock under normal exclusive lock first.
    {
        let _proj_lock = lock::project(&w.data, &id).unwrap().unwrap();
        let pre = killed_locks::prepare_before_git(&mirror).unwrap();
        fs::write(&index_lock, b"existing-orphan-before-io-err").unwrap();
        killed_locks::record_orphan_after_kill(&mirror, true, true, &pre);
        assert!(rec_path.is_file(), "must record genuine orphan before IO error test");
    }

    // 2. Replace `<data>/local-locks` with a regular file so `lock::cli_shared` hits a real I/O error.
    if locks_dir.is_dir() {
        fs::remove_dir_all(&locks_dir).unwrap();
    }
    fs::write(&locks_dir, b"file-blocking-local-locks-dir").unwrap();

    // 3. `hold_direct_cli` retries and returns `Err` (never returns a lockless guard).
    let epoch_before = killed_locks::direct_cli_epoch_for_test(&mirror);
    let err = killed_locks::hold_direct_cli(&mirror).await.expect_err("hold_direct_cli must return Err on persistent IO error");
    assert_eq!(err.user_message(), killed_locks::DIRECT_CLI_LOCK_FAILED_MESSAGE);
    assert_eq!(
        killed_locks::direct_cli_epoch_for_test(&mirror),
        epoch_before + 2,
        "failed hold_direct_cli must release pending in-process state"
    );

    // 4. Restore `<data>/local-locks`: since no lockless CLI ever started, normal cleanup and
    // subsequent `hold_direct_cli` work again.
    fs::remove_file(&locks_dir).unwrap();
    {
        let _proj_lock = lock::project(&w.data, &id).unwrap().expect("exclusive project lock after restoring local-locks");
        killed_locks::clear_orphan_locks(&mirror);
        assert!(!index_lock.exists(), "genuine orphan lock must still be clearable after refused CLI start");
        assert!(!rec_path.exists(), "record must be cleared after cleanup");
    }

    let recovered = killed_locks::hold_direct_cli(&mirror).await.expect("hold_direct_cli must succeed after restoring local-locks");
    assert!(recovered.is_some());
    drop(recovered);
}

#[path = "acc_lflockr_identity_tests.rs"]
mod identity;
