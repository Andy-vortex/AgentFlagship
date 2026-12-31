//! Independent acceptance attack tests for ACCLFLOCKR5 (small rework `4844017d` Q10–Q13).

use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use serde_json::Value;

use super::super::killed_locks::{self, FILE as LOCK_RECORD_FILE};
use super::super::lock;
use super::super::routes::tests::world;
use super::put;
use crate::util;

const Q12_OTHER_PROC_ENV: &str = "AF_TEST_ACCR5_Q12_OTHER";

/// Q10:
/// 1) Scan all non-test `.rs` files under `crates/kernel/src` for every reference to `try_no_cli`,
///    `cli_file`, or `.cli.lock` to verify every exclusive lock site on `<project>.cli.lock`.
/// 2) Prove that holding the exclusive probe (`try_no_cli`) blocks concurrent `hold_direct_cli`
///    calls (so a supervisor CLI cannot start while an exclusive holder holds `.cli.lock`).
/// 3) Measure/demonstrate `spawn_blocking` pool exhaustion when a bounded blocking pool (e.g.
///    4 threads, matching the mechanics of Tokio's default 512 in `main.rs`) is filled by blocked
///    `hold_direct_cli` calls: an unrelated `spawn_blocking` task is stalled until the probe drops.
#[tokio::test(flavor = "multi_thread")]
async fn acc_r5_q10_probe_blocks_supervisor_cli_and_blocking_pool_saturation() {
    // Part A: Scan crates/kernel/src for all `.cli.lock` / `try_no_cli` / `cli_shared` references.
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let src_root = manifest_dir.join("src");
    let mut stack = vec![src_root.clone()];
    let mut hits = Vec::new();
    while let Some(dir) = stack.pop() {
        let mut entries: Vec<_> = fs::read_dir(&dir).unwrap().map(|e| e.unwrap()).collect();
        entries.sort_by_key(|e| e.file_name());
        for entry in entries {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
                continue;
            }
            if path.extension().and_then(|e| e.to_str()) != Some("rs") {
                continue;
            }
            let rel = path.strip_prefix(&src_root).unwrap().to_string_lossy().replace('\\', "/");
            if rel.ends_with("_tests.rs") || rel.ends_with("/tests.rs") || rel == "tests.rs" {
                continue;
            }
            let content = fs::read_to_string(&path).unwrap();
            let mut in_cfg_test = false;
            for (idx, line) in content.lines().enumerate() {
                let trimmed = line.trim();
                if trimmed == "#[cfg(test)]" {
                    in_cfg_test = true;
                }
                if in_cfg_test || trimmed.starts_with("//") {
                    continue;
                }
                if line.contains("try_no_cli") || line.contains("cli_shared") || line.contains("cli_file") || line.contains(".cli.lock") {
                    hits.push(format!("{rel}:{}: {}", idx + 1, trimmed));
                }
            }
        }
    }
    println!("Q10_CLI_LOCK_SCAN_HITS={}", hits.len());
    for h in &hits {
        println!("Q10_SCAN: {h}");
    }

    // Part B: Holding `try_no_cli` blocks N concurrent `hold_direct_cli` calls until released.
    let mut w = world("acc-r5-q10").await;
    let user = util::test_dir("acc-r5-q10-user");
    put(&user, "a.txt", b"v1");
    let project = w.import(&user, Value::Null).await;
    let id = project["id"].as_str().unwrap().to_string();
    let mirror = w.data.join("local").join(&id).join("mirror");

    let probe = lock::try_no_cli(&w.data, &id).unwrap().expect("Q10: initial try_no_cli must succeed");
    let done_count = Arc::new(AtomicUsize::new(0));
    let mut handles = Vec::new();
    let n_waiters = 8usize;
    let epoch_before = killed_locks::direct_cli_epoch_for_test(&mirror);
    for _ in 0..n_waiters {
        let m = mirror.clone();
        let c = done_count.clone();
        handles.push(tokio::spawn(async move {
            let guard = killed_locks::hold_direct_cli(&m).await;
            c.fetch_add(1, Ordering::SeqCst);
            guard
        }));
    }
    // Wait until all 8 waiters have entered `hold_direct_cli` and bumped `DIRECT_CLI_STATE`.
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while killed_locks::direct_cli_epoch_for_test(&mirror) < epoch_before + n_waiters as u64 {
        assert!(std::time::Instant::now() < deadline, "Q10: waiters did not enter hold_direct_cli");
        tokio::task::yield_now().await;
    }
    for _ in 0..20 {
        tokio::task::yield_now().await;
    }
    assert_eq!(done_count.load(Ordering::SeqCst), 0, "Q10: none of the 8 hold_direct_cli waiters may complete while probe is held");
    drop(probe);

    for (idx, h) in handles.into_iter().enumerate() {
        let guard = tokio::time::timeout(Duration::from_secs(10), h)
            .await
            .unwrap_or_else(|_| panic!("Q10-B: waiter #{idx} did not unblock within 10s after probe drop"))
            .unwrap()
            .expect("Q10: waiter must acquire DirectCliGuard after probe drops");
        assert!(guard.is_some(), "Q10: waiter must acquire DirectCliGuard after probe drops");
        drop(guard);
    }
    assert_eq!(done_count.load(Ordering::SeqCst), n_waiters);
    assert!(lock::try_no_cli(&w.data, &id).unwrap().is_some(), "Q10: try_no_cli must succeed once all guards drop");

    // Part C: Demonstrate `spawn_blocking` pool saturation when probe is held on a bounded pool
    // (same mechanism as Tokio's default 512 blocking thread cap in `main.rs`).
    // Run on a dedicated blocking task with bounded waits and `shutdown_timeout` so the outer
    // runtime worker thread is never blocked and the test always terminates deterministically.
    let mirror_c = mirror.clone();
    let data_c = w.data.clone();
    let id_c = id.clone();
    let pool_stalled = tokio::time::timeout(
        Duration::from_secs(20),
        tokio::task::spawn_blocking(move || {
            let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).max_blocking_threads(4).enable_all().build().unwrap();
            let stalled = rt.block_on(async move {
                let probe = lock::try_no_cli(&data_c, &id_c).unwrap().expect("Q10-C: probe acquired");
                let in_blocking = Arc::new(AtomicUsize::new(0));
                let in_blocking_cb = Arc::clone(&in_blocking);
                let _hook = lock::test_cli_shared_attempt::arm(&data_c, &id_c, move |_| {
                    in_blocking_cb.fetch_add(1, Ordering::SeqCst);
                });
                let epoch0 = killed_locks::direct_cli_epoch_for_test(&mirror_c);
                let mut waiters = Vec::new();
                for _ in 0..4 {
                    let m = mirror_c.clone();
                    waiters.push(tokio::spawn(async move { killed_locks::hold_direct_cli(&m).await }));
                }
                let deadline = std::time::Instant::now() + Duration::from_secs(5);
                while killed_locks::direct_cli_epoch_for_test(&mirror_c) < epoch0 + 4 || in_blocking.load(Ordering::SeqCst) < 4 {
                    assert!(
                        std::time::Instant::now() < deadline,
                        "Q10-C: waiters did not occupy all 4 blocking threads (epoch={}, in_blocking={})",
                        killed_locks::direct_cli_epoch_for_test(&mirror_c) - epoch0,
                        in_blocking.load(Ordering::SeqCst)
                    );
                    tokio::task::yield_now().await;
                }
                // All 4 blocking threads are now inside `cli_shared` (headed into `lock_shared`).
                // Submit an unrelated `spawn_blocking` task; it must be starved while all 4
                // blocking threads remain blocked on `probe`.
                let unrelated_ran = Arc::new(AtomicBool::new(false));
                let flag = unrelated_ran.clone();
                let unrelated = tokio::task::spawn_blocking(move || {
                    flag.store(true, Ordering::SeqCst);
                });
                for _ in 0..20 {
                    tokio::task::yield_now().await;
                }
                let stalled_before_drop = !unrelated_ran.load(Ordering::SeqCst);
                drop(probe);
                drop(_hook);
                tokio::time::timeout(Duration::from_secs(10), unrelated)
                    .await
                    .expect("Q10-C: unrelated spawn_blocking did not run within 10s after probe drop")
                    .unwrap();
                for (idx, h) in waiters.into_iter().enumerate() {
                    let _ = tokio::time::timeout(Duration::from_secs(10), h)
                        .await
                        .unwrap_or_else(|_| panic!("Q10-C: waiter #{idx} did not finish within 10s after probe drop"))
                        .unwrap();
                }
                stalled_before_drop
            });
            rt.shutdown_timeout(Duration::from_secs(5));
            stalled
        }),
    )
    .await
    .expect("Q10-C: bounded pool subtest did not finish within 20s")
    .unwrap();
    println!("Q10_BOUNDED_BLOCKING_POOL_STALLED={pool_stalled}");
    assert!(pool_stalled, "Q10-C: 4 blocked hold_direct_cli calls should saturate a 4-thread blocking pool");
}

/// Q11: Dropping/cancelling the `hold_direct_cli` future while it is blocked inside
/// `spawn_blocking`:
/// 1) `DIRECT_CLI_STATE` active count is decremented back to 0 and epoch is bumped again on drop.
/// 2) When the exclusive probe is later released, the still-running background blocking thread
///    acquires `FileLock` and returns it to the dropped `JoinHandle`, which immediately drops
///    `FileLock` and unlocks `.cli.lock` (so the copy is NOT permanently stuck unable to clear).
#[tokio::test(flavor = "multi_thread")]
async fn acc_r5_q11_cancel_hold_direct_cli_while_blocked_cleans_up_state_and_lock() {
    let mut w = world("acc-r5-q11").await;
    let user = util::test_dir("acc-r5-q11-user");
    put(&user, "a.txt", b"v1");
    let project = w.import(&user, Value::Null).await;
    let id = project["id"].as_str().unwrap().to_string();
    let base = w.data.join("local").join(&id);
    let mirror = base.join("mirror");
    let index_lock = mirror.join(".git").join("index.lock");
    let rec_path = base.join(LOCK_RECORD_FILE);

    // Prepare a genuine orphan lock record first so we can verify cleanup still works afterward.
    {
        let _proj_lock = lock::project(&w.data, &id).unwrap().unwrap();
        let pre = killed_locks::prepare_before_git(&mirror).unwrap();
        fs::write(&index_lock, b"q11-genuine-orphan").unwrap();
        killed_locks::record_orphan_after_kill(&mirror, true, true, &pre);
        assert!(rec_path.is_file(), "Q11 setup: genuine orphan must be recorded");
    }

    // Hold exclusive probe so `hold_direct_cli` blocks inside `spawn_blocking`.
    let probe = lock::try_no_cli(&w.data, &id).unwrap().expect("Q11: probe acquired");
    let epoch0 = killed_locks::direct_cli_epoch_for_test(&mirror);

    // Spawn a task running `hold_direct_cli` and abort/cancel it while blocked.
    let mirror_c = mirror.clone();
    let task = tokio::spawn(async move {
        let _guard = killed_locks::hold_direct_cli(&mirror_c).await;
    });
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while killed_locks::direct_cli_epoch_for_test(&mirror) == epoch0 {
        assert!(std::time::Instant::now() < deadline, "Q11: hold_direct_cli did not increment epoch");
        tokio::task::yield_now().await;
    }
    let epoch_while_waiting = killed_locks::direct_cli_epoch_for_test(&mirror);
    assert_eq!(epoch_while_waiting, epoch0 + 1);

    // Cancel the future while it is blocked waiting for `spawn_blocking`.
    task.abort();
    let join_err = task.await.expect_err("Q11: aborted task must return JoinError");
    assert!(join_err.is_cancelled(), "Q11: task must be cancelled");

    // `DirectCliGuard::drop` must have decremented `active` and bumped `epoch` again immediately.
    let epoch_after_cancel = killed_locks::direct_cli_epoch_for_test(&mirror);
    assert_eq!(epoch_after_cancel, epoch_while_waiting + 1, "Q11: cancelling future must drop DirectCliGuard and bump epoch");

    // Now release the exclusive probe. The background `spawn_blocking` thread will unblock,
    // acquire `cli_shared`, and return `Ok(FileLock)` to the already-dropped JoinHandle, which
    // must drop `FileLock` and release the shared OS lock.
    drop(probe);

    // Wait briefly for the background thread to finish unlocking (bounded wait).
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    let mut probe_recovered = false;
    while std::time::Instant::now() < deadline {
        if lock::try_no_cli(&w.data, &id).unwrap().is_some() {
            probe_recovered = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(probe_recovered, "Q11: background thread must NOT hold .cli.lock after cancelled future");

    // Finally verify `active` really returned to 0 AND cleanup still works on this copy!
    {
        let _proj_lock = lock::project(&w.data, &id).unwrap().unwrap();
        killed_locks::clear_orphan_locks(&mirror);
    }
    assert!(!index_lock.exists(), "Q11: genuine orphan lock must be cleared after cancelled hold_direct_cli");
    assert!(!rec_path.exists(), "Q11: record must be cleared after cleanup");
    println!("Q11_CANCEL_CLEANUP_OK=true epoch0={epoch0} waiting={epoch_while_waiting} after_cancel={epoch_after_cancel}");
}

/// Helper subprocess for Q12 (Windows & Unix): opens the same data_dir DB, acquires exclusive
/// project lock, runs `prepare_before_git` (which calls `try_no_cli`), waits for parent to signal
/// go, then runs `record_orphan_after_kill` to verify it never misrecognizes a supervisor CLI lock.
#[test]
fn acc_r5_q12_other_process_probe_subprocess() {
    let Some(spec) = std::env::var_os(Q12_OTHER_PROC_ENV) else { return };
    let spec = spec.to_string_lossy();
    let mut parts = spec.splitn(4, '|');
    let (Some(data), Some(id), Some(ready_flag), Some(go_flag)) = (parts.next(), parts.next(), parts.next(), parts.next()) else {
        panic!("invalid {Q12_OTHER_PROC_ENV}");
    };
    let data_dir = std::path::Path::new(data);
    let _opened = crate::db::open_database(data_dir).expect("Q12 child: open_database");
    let mirror = data_dir.join("local").join(id).join("mirror");
    let _proj_lock = lock::project(data_dir, id).expect("Q12 child: lock io").expect("Q12 child: exclusive lock acquired");
    let pre = killed_locks::prepare_before_git(&mirror).expect("Q12 child: prepare_before_git");
    fs::write(ready_flag, b"ready").unwrap();
    let go = std::path::Path::new(go_flag);
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while !go.is_file() {
        assert!(std::time::Instant::now() < deadline, "Q12 child: timed out waiting for go flag");
        std::thread::sleep(Duration::from_millis(15));
    }
    killed_locks::record_orphan_after_kill(&mirror, true, true, &pre);
}

/// Runs [`acc_r5_q12_other_process_probe_subprocess`] in a second real process and waits for it to
/// finish well. Every wait has an end that names the step and shows what the process wrote to its
/// error output, and no way out of here leaves the process running (`kill_on_drop`).
async fn q12_other_process_probes(label: &str, data: &std::path::Path, id: &str) {
    use std::process::Stdio;

    let dir = util::test_dir("acc-r5-q12-other-process");
    let (ready_flag, go_flag, stderr_path) = (dir.join("ready.flag"), dir.join("go.flag"), dir.join("stderr.txt"));
    let env_val = format!("{}|{}|{}|{}", data.display(), id, ready_flag.display(), go_flag.display());
    let mut cmd = tokio::process::Command::new(std::env::current_exe().unwrap());
    cmd.args(["--exact", "local::killed_locks_tests::acc_lflockr5_tests::acc_r5_q12_other_process_probe_subprocess", "--nocapture"])
        .env(Q12_OTHER_PROC_ENV, &env_val)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::from(fs::File::create(&stderr_path).unwrap()))
        .kill_on_drop(true);
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000);
    let mut child = cmd.spawn().unwrap();
    let said = || fs::read_to_string(&stderr_path).unwrap_or_default();

    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while !ready_flag.is_file() {
        // It cannot end well before `go_flag` is there, so an exit seen here is always a failure.
        if let Some(status) = child.try_wait().unwrap() {
            panic!("{label} [wait-ready]: child process ended with {status:?} before it was ready; stderr: {}", said());
        }
        if std::time::Instant::now() >= deadline {
            let _ = child.kill().await;
            panic!("{label} [wait-ready]: child process never became ready; stderr: {}", said());
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    fs::write(&go_flag, b"go").unwrap();
    // Only there so that a stuck child ends the test here instead of hanging it.
    let Ok(ended) = tokio::time::timeout(Duration::from_secs(30), child.wait()).await else {
        let _ = child.kill().await;
        panic!("{label} [wait-exit]: child process did not end within 30s after go; stderr: {}", said());
    };
    let status = ended.unwrap();
    assert!(status.success(), "{label} [exit]: child process exited with {status:?}; stderr: {}", said());
    let _ = fs::remove_dir_all(&dir);
}

/// Q12 (Windows): When `<project>.cli.lock` is held with `share_mode(0)` past all retries,
/// `hold_direct_cli` returns `Err` and `direct::run_cli` REFUSES to start the supervisor CLI
/// (the stand-in CLI never executes and never creates `index.lock`). Even after the `share_mode(0)`
/// blocker closes and a second real process (like `--mcp-stdio`) probes with `try_no_cli`, it can
/// never misrecognize a supervisor CLI lock as an orphan because the CLI was never started.
#[cfg(windows)]
#[tokio::test(flavor = "multi_thread")]
async fn acc_r5_q12_transient_share_mode_0_this_proc_fails_other_proc_succeeds() {
    use std::os::windows::fs::OpenOptionsExt;

    let mut w = world("acc-r5-q12").await;
    let user = util::test_dir("acc-r5-q12-user");
    put(&user, "a.txt", b"v1");
    let project = w.import(&user, Value::Null).await;
    let id = project["id"].as_str().unwrap().to_string();
    let base = w.data.join("local").join(&id);
    let mirror = base.join("mirror");
    let index_lock = mirror.join(".git").join("index.lock");
    let rec_path = base.join(LOCK_RECORD_FILE);
    let cli_lock_path = w.data.join("local-locks").join(format!("{id}.cli.lock"));

    // Stand-in supervisor CLI that would create `index.lock` and a ran-marker if it ever started.
    let cli_dir = util::test_dir("acc-r5-q12-cli");
    let ran_marker = cli_dir.join("cli-ran.marker");
    let script = format!(
        "fs.writeFileSync({}, 'ran'); fs.writeFileSync({}, 'supervisor-cli-active-lock'); say('ok');",
        serde_json::to_string(&ran_marker.to_string_lossy().into_owned()).unwrap(),
        serde_json::to_string(&index_lock.to_string_lossy().into_owned()).unwrap(),
    );
    let exe = crate::orchestrator::direct::stdin_tests::stand_in(&cli_dir, "claude", &script);

    // Ensure `.cli.lock` exists first, then open it with `share_mode(0)` across all retries.
    drop(lock::cli_shared(&w.data, &id).unwrap());
    let blocker = fs::OpenOptions::new().read(true).write(true).share_mode(0).open(&cli_lock_path).unwrap();

    // `run_cli` MUST fail to acquire `.cli.lock` and refuse to start the supervisor CLI.
    let cwd = mirror.to_string_lossy().into_owned();
    let usage = crate::orchestrator::direct::CliUsage {
        cwd: &cwd,
        limit: Duration::from_secs(30),
        est_prompt: 0,
        meter_prompt: None,
        model: None,
        prompt_chars: 1,
        by_stdin: None,
        instead: "",
    };
    let mut live = crate::orchestrator::direct::Live::quiet(&w.state, "s-q12");
    let out =
        crate::orchestrator::direct::run_cli(&w.state, "claude", &exe.to_string_lossy(), vec!["-p".into(), "hi".into()], &mut live, &usage)
            .await;
    assert!(out.is_none(), "Q12: run_cli must return None when .cli.lock cannot be acquired");
    assert!(!ran_marker.exists(), "Q12: supervisor CLI must NEVER start without .cli.lock");
    assert!(!index_lock.exists(), "Q12: index.lock must not exist because supervisor CLI never started");

    // Blocker closes; second real process (like `--mcp-stdio`) probes on the same data_dir.
    drop(blocker);

    q12_other_process_probes("Q12", &w.data, &id).await;

    assert!(
        !rec_path.is_file(),
        "Q12: another process must NEVER misrecognize a supervisor CLI lock as orphan because the CLI never started"
    );
}

/// Q12 (Unix counterpart): Replace `<data>/local-locks` with a regular file so `hold_direct_cli`
/// fails all retries and `direct::run_cli` refuses to start the supervisor CLI; after removing the
/// blocker file, spawn a second real process probe and assert no orphan lock is recorded.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn acc_r9_q12_unix_lock_dir_blocked_this_proc_fails_other_proc_succeeds() {
    let mut w = world("acc-r9-q12-unix").await;
    let user = util::test_dir("acc-r9-q12-unix-user");
    put(&user, "a.txt", b"v1");
    let project = w.import(&user, Value::Null).await;
    let id = project["id"].as_str().unwrap().to_string();
    let base = w.data.join("local").join(&id);
    let mirror = base.join("mirror");
    let index_lock = mirror.join(".git").join("index.lock");
    let rec_path = base.join(LOCK_RECORD_FILE);

    let cli_dir = util::test_dir("acc-r9-q12-unix-cli");
    let ran_marker = cli_dir.join("cli-ran.marker");
    let script = format!(
        "fs.writeFileSync({}, 'ran'); fs.writeFileSync({}, 'supervisor-cli-active-lock'); say('ok');",
        serde_json::to_string(&ran_marker.to_string_lossy().into_owned()).unwrap(),
        serde_json::to_string(&index_lock.to_string_lossy().into_owned()).unwrap(),
    );
    let exe = crate::orchestrator::direct::stdin_tests::stand_in(&cli_dir, "claude", &script);

    // Block `<data>/local-locks` with a regular file so `hold_direct_cli` fails all retries.
    let locks_dir = w.data.join("local-locks");
    if locks_dir.is_dir() {
        fs::remove_dir_all(&locks_dir).unwrap();
    }
    fs::write(&locks_dir, b"unix-q12-blocker").unwrap();

    let cwd = mirror.to_string_lossy().into_owned();
    let usage = crate::orchestrator::direct::CliUsage {
        cwd: &cwd,
        limit: Duration::from_secs(30),
        est_prompt: 0,
        meter_prompt: None,
        model: None,
        prompt_chars: 1,
        by_stdin: None,
        instead: "",
    };
    let mut live = crate::orchestrator::direct::Live::quiet(&w.state, "s-q12-unix");
    let out =
        crate::orchestrator::direct::run_cli(&w.state, "claude", &exe.to_string_lossy(), vec!["-p".into(), "hi".into()], &mut live, &usage)
            .await;
    assert!(out.is_none(), "Q12 (Unix): run_cli must return None when .cli.lock cannot be acquired");
    assert!(!ran_marker.exists(), "Q12 (Unix): supervisor CLI must NEVER start without .cli.lock");
    assert!(!index_lock.exists(), "Q12 (Unix): index.lock must not exist because supervisor CLI never started");

    // Unblock `local-locks` and spawn second real process probe.
    fs::remove_file(&locks_dir).unwrap();

    q12_other_process_probes("Q12 (Unix)", &w.data, &id).await;
    assert!(!rec_path.is_file(), "Q12 (Unix): second process must NEVER record an orphan lock");
}

/// LFLOCKR7: A transient I/O blocker on `<project>.cli.lock` (e.g. antivirus `share_mode(0)` scan
/// on Windows, or a transient lock-dir error on Unix) released within `RUN_ATTEMPTS` retries lets
/// `hold_direct_cli` succeed deterministically with the OS lock genuinely held, and lets
/// `direct::run_cli` start and answer normally.
#[tokio::test(flavor = "multi_thread")]
async fn acc_r7_transient_cli_lock_error_recovers_within_retries_and_holds_lock() {
    #[cfg(windows)]
    use std::sync::Mutex;

    let mut w = world("acc-r7-retry").await;
    let user = util::test_dir("acc-r7-retry-user");
    put(&user, "a.txt", b"v1");
    let project = w.import(&user, Value::Null).await;
    let id = project["id"].as_str().unwrap().to_string();
    let mirror = w.data.join("local").join(&id).join("mirror");

    // Set up a real OS-level transient blocker:
    // - Windows: `share_mode(0)` handle on `<project>.cli.lock` (antivirus scan).
    // - Unix: replace `<data>/local-locks` with a regular file until attempt 2.
    #[cfg(windows)]
    let blocker: Arc<Mutex<Option<fs::File>>> = {
        use std::os::windows::fs::OpenOptionsExt;
        drop(lock::cli_shared(&w.data, &id).unwrap());
        let cli_lock_path = w.data.join("local-locks").join(format!("{id}.cli.lock"));
        let file = fs::OpenOptions::new().read(true).write(true).share_mode(0).open(&cli_lock_path).unwrap();
        Arc::new(Mutex::new(Some(file)))
    };
    #[cfg(not(windows))]
    let locks_dir_blocker: PathBuf = {
        let locks_dir = w.data.join("local-locks");
        if locks_dir.is_dir() {
            fs::remove_dir_all(&locks_dir).unwrap();
        }
        fs::write(&locks_dir, b"transient-blocker").unwrap();
        locks_dir
    };

    let attempts = Arc::new(AtomicUsize::new(0));
    let attempts_cb = Arc::clone(&attempts);
    let _hook = lock::test_cli_shared_attempt::arm(&w.data, &id, move |attempt| {
        attempts_cb.fetch_add(1, Ordering::SeqCst);
        if attempt == 2 {
            #[cfg(windows)]
            {
                let _ = blocker.lock().unwrap().take();
            }
            #[cfg(not(windows))]
            {
                let _ = fs::remove_file(&locks_dir_blocker);
            }
        }
    });

    // 1. Direct `hold_direct_cli` retries attempts 0 and 1, succeeds on attempt 2, and genuinely
    //    holds `.cli.lock` (`try_no_cli` is blocked until guard drops).
    let guard = killed_locks::hold_direct_cli(&mirror)
        .await
        .expect("transient blocker released on attempt 2 must succeed")
        .expect("registered mirror must return DirectCliGuard");
    assert_eq!(attempts.load(Ordering::SeqCst), 3, "must fail attempts 0 & 1 and succeed on attempt 2");
    assert!(lock::try_no_cli(&w.data, &id).unwrap().is_none(), "shared .cli.lock must be genuinely held after retry recovery");
    drop(guard);
    assert!(lock::try_no_cli(&w.data, &id).unwrap().is_some(), "shared .cli.lock must be released after guard drop");
    drop(_hook);

    // 2. Through `direct::run_cli` with a stand-in CLI: transient blocker released on attempt 1 ->
    //    CLI starts normally and returns its answer.
    #[cfg(windows)]
    let blocker2: Arc<Mutex<Option<fs::File>>> = {
        use std::os::windows::fs::OpenOptionsExt;
        let cli_lock_path = w.data.join("local-locks").join(format!("{id}.cli.lock"));
        let file = fs::OpenOptions::new().read(true).write(true).share_mode(0).open(&cli_lock_path).unwrap();
        Arc::new(Mutex::new(Some(file)))
    };
    #[cfg(not(windows))]
    let locks_dir_blocker2: PathBuf = {
        let locks_dir = w.data.join("local-locks");
        if locks_dir.is_dir() {
            fs::remove_dir_all(&locks_dir).unwrap();
        }
        fs::write(&locks_dir, b"transient-blocker-2").unwrap();
        locks_dir
    };
    let attempts2 = Arc::new(AtomicUsize::new(0));
    let attempts2_cb = Arc::clone(&attempts2);
    let _hook2 = lock::test_cli_shared_attempt::arm(&w.data, &id, move |attempt| {
        attempts2_cb.fetch_add(1, Ordering::SeqCst);
        if attempt == 1 {
            #[cfg(windows)]
            {
                let _ = blocker2.lock().unwrap().take();
            }
            #[cfg(not(windows))]
            {
                let _ = fs::remove_file(&locks_dir_blocker2);
            }
        }
    });

    let cli_dir = util::test_dir("acc-r7-retry-cli");
    let exe = crate::orchestrator::direct::stdin_tests::stand_in(&cli_dir, "claude", "say('重试后正常回答');");
    let cwd = mirror.to_string_lossy().into_owned();
    let usage = crate::orchestrator::direct::CliUsage {
        cwd: &cwd,
        limit: Duration::from_secs(30),
        est_prompt: 0,
        meter_prompt: None,
        model: None,
        prompt_chars: 1,
        by_stdin: None,
        instead: "",
    };
    let mut live = crate::orchestrator::direct::Live::quiet(&w.state, "s-r7-retry");
    let answer =
        crate::orchestrator::direct::run_cli(&w.state, "claude", &exe.to_string_lossy(), vec!["-p".into(), "hi".into()], &mut live, &usage)
            .await;
    assert_eq!(answer.as_deref(), Some("重试后正常回答"));
    assert_eq!(attempts2.load(Ordering::SeqCst), 2, "run_cli must retry once and succeed on attempt 1");
}

/// AM6: `record_orphan_after_kill`'s second recheck (after reading lock identity) MUST reject
/// recognition if either the exclusive project lock generation OR the `direct_cli_epoch` changed
/// between the first and second check.
#[tokio::test(flavor = "multi_thread")]
async fn acc_r7_am6_second_recheck_rejects_gen_and_epoch_change() {
    use std::sync::Mutex;

    let mut w = world("acc-r7-am6").await;
    let user = util::test_dir("acc-r7-am6-user");
    put(&user, "a.txt", b"v1");
    let project = w.import(&user, Value::Null).await;
    let id = project["id"].as_str().unwrap().to_string();
    let base = w.data.join("local").join(&id);
    let mirror = base.join("mirror");
    let index_lock = mirror.join(".git").join("index.lock");
    let rec_path = base.join(LOCK_RECORD_FILE);

    // Case A: exclusive lock generation changes between first and second check (drop & re-acquire).
    {
        let proj_lock = Arc::new(Mutex::new(Some(lock::project(&w.data, &id).unwrap().unwrap())));
        let pre = killed_locks::prepare_before_git(&mirror).unwrap();
        fs::write(&index_lock, b"am6-gen-change").unwrap();
        let proj_lock_cb = Arc::clone(&proj_lock);
        let data_cb = w.data.clone();
        let id_cb = id.clone();
        let _hook = killed_locks::test_between_active_checks::arm(&mirror, move || {
            let mut slot = proj_lock_cb.lock().unwrap();
            drop(slot.take());
            *slot = Some(lock::project(&data_cb, &id_cb).unwrap().unwrap());
        });
        killed_locks::record_orphan_after_kill(&mirror, true, true, &pre);
        assert!(!rec_path.exists(), "AM6-A: exclusive generation change at second recheck must reject recognition");
    }
    let _ = fs::remove_file(&index_lock);

    // Case B: direct_cli_epoch changes between first and second check (same exclusive_gen, CLI
    // starts and exits inside the hook so active == 0 again and only epoch changed).
    {
        let _proj_lock = lock::project(&w.data, &id).unwrap().unwrap();
        let pre = killed_locks::prepare_before_git(&mirror).unwrap();
        fs::write(&index_lock, b"am6-epoch-change").unwrap();
        let mirror_cb = mirror.clone();
        let _hook = killed_locks::test_between_active_checks::arm(&mirror, move || {
            let (done_tx, done_rx) = std::sync::mpsc::channel::<()>();
            let handle = std::thread::spawn(move || {
                let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
                rt.block_on(async {
                    let guard = tokio::time::timeout(Duration::from_secs(5), killed_locks::hold_direct_cli(&mirror_cb))
                        .await
                        .expect("AM6-B [hold-direct-cli]: timed out within 5s")
                        .unwrap();
                    drop(guard);
                });
                let _ = done_tx.send(());
            });
            done_rx
                .recv_timeout(Duration::from_secs(10))
                .expect("AM6-B [wait-hold-direct-cli-thread]: helper thread did not finish within 10s");
            handle.join().unwrap();
        });
        killed_locks::record_orphan_after_kill(&mirror, true, true, &pre);
        assert!(!rec_path.exists(), "AM6-B: direct_cli_epoch change at second recheck must reject recognition");
    }
    let _ = fs::remove_file(&index_lock);
}

/// AM7: Without holding the exclusive project lock, `clear_orphan_locks_in` MUST NOT invalidate or
/// modify even a corrupt `killed-git-locks.json` record file (must stay byte-for-byte identical).
#[tokio::test(flavor = "multi_thread")]
async fn acc_r7_am7_corrupt_record_untouched_without_exclusive_lock() {
    let mut w = world("acc-r7-am7").await;
    let user = util::test_dir("acc-r7-am7-user");
    put(&user, "a.txt", b"v1");
    let project = w.import(&user, Value::Null).await;
    let id = project["id"].as_str().unwrap().to_string();
    let base = w.data.join("local").join(&id);
    let mirror = base.join("mirror");
    let rec_path = base.join(LOCK_RECORD_FILE);

    let corrupt = b"{corrupt-json-must-not-be-invalidated-without-exclusive-lock\n";
    fs::write(&rec_path, corrupt).unwrap();

    // Without holding `lock::project`, neither `clear_orphan_locks` nor `prepare_before_git` may
    // touch or invalidate the corrupt record file.
    killed_locks::clear_orphan_locks(&mirror);
    assert!(rec_path.is_file(), "AM7: corrupt record must NOT be deleted without exclusive lock");
    assert_eq!(fs::read(&rec_path).unwrap(), corrupt, "AM7: corrupt record bytes must remain identical without exclusive lock");

    let _ = killed_locks::prepare_before_git(&mirror);
    assert!(rec_path.is_file(), "AM7: prepare_before_git must NOT delete corrupt record without exclusive lock");
    assert_eq!(fs::read(&rec_path).unwrap(), corrupt);

    // Once the exclusive project lock IS held, the corrupt record is invalidated as expected.
    {
        let _proj_lock = lock::project(&w.data, &id).unwrap().unwrap();
        killed_locks::clear_orphan_locks(&mirror);
    }
    assert!(!rec_path.exists(), "AM7: corrupt record should be invalidated once exclusive lock IS held");
}

/// Extra test for mutation coverage: `lock::forget_project` must remove `<project>.cli.lock`.
#[test]
fn acc_r5_forget_project_removes_cli_lock_file() {
    let data = util::test_dir("acc-r5-forget-cli");
    let held = lock::cli_shared(&data, "p_forget").unwrap();
    drop(held);
    let cli_path = data.join("local-locks").join("p_forget.cli.lock");
    assert!(cli_path.is_file(), "cli.lock must exist after cli_shared");
    lock::forget_project(&data, "p_forget");
    assert!(!cli_path.exists(), "forget_project must remove <project>.cli.lock");
}
