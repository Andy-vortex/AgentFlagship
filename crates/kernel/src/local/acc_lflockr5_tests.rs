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

#[cfg(windows)]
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

    for h in handles {
        let guard = h.await.unwrap();
        assert!(guard.is_some(), "Q10: waiter must acquire DirectCliGuard after probe drops");
        drop(guard);
    }
    assert_eq!(done_count.load(Ordering::SeqCst), n_waiters);
    assert!(lock::try_no_cli(&w.data, &id).unwrap().is_some(), "Q10: try_no_cli must succeed once all guards drop");

    // Part C: Demonstrate `spawn_blocking` pool saturation when probe is held on a bounded pool
    // (same mechanism as Tokio's default 512 blocking thread cap in `main.rs`).
    let mirror_c = mirror.clone();
    let data_c = w.data.clone();
    let id_c = id.clone();
    let pool_stalled = std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).max_blocking_threads(4).enable_all().build().unwrap();
        rt.block_on(async move {
            let probe = lock::try_no_cli(&data_c, &id_c).unwrap().expect("Q10-C: probe acquired");
            let epoch0 = killed_locks::direct_cli_epoch_for_test(&mirror_c);
            let mut waiters = Vec::new();
            for _ in 0..4 {
                let m = mirror_c.clone();
                waiters.push(tokio::spawn(async move { killed_locks::hold_direct_cli(&m).await }));
            }
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            while killed_locks::direct_cli_epoch_for_test(&mirror_c) < epoch0 + 4 {
                assert!(std::time::Instant::now() < deadline);
                tokio::task::yield_now().await;
            }
            // Give the 4 spawn_blocking threads a moment to enter `lock_shared`.
            tokio::time::sleep(Duration::from_millis(80)).await;
            // Now submit an unrelated `spawn_blocking` task; it must be starved while all 4
            // blocking threads are stuck in `cli_shared`.
            let unrelated_ran = Arc::new(AtomicBool::new(false));
            let flag = unrelated_ran.clone();
            let unrelated = tokio::task::spawn_blocking(move || {
                flag.store(true, Ordering::SeqCst);
            });
            tokio::time::sleep(Duration::from_millis(120)).await;
            let stalled_before_drop = !unrelated_ran.load(Ordering::SeqCst);
            drop(probe);
            unrelated.await.unwrap();
            for h in waiters {
                let _ = h.await.unwrap();
            }
            stalled_before_drop
        })
    })
    .join()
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

/// Helper subprocess for Q12 (Windows): opens the same data_dir DB, acquires exclusive project
/// lock, runs `prepare_before_git` (which calls `try_no_cli`), waits for parent to create
/// `index.lock` (simulating parent's active supervisor CLI), then runs `record_orphan_after_kill`
/// and reports whether it recorded the orphan lock.
#[cfg(windows)]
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

/// Q12 (Windows): Concrete reproduction of "this process cannot open `.cli.lock`, another process
/// CAN open it":
/// 1) A transient `share_mode(0)` handle (simulating antivirus/indexer or another handle in this
///    process) holds `<project>.cli.lock` at the moment `hold_direct_cli` opens it -> `cli_shared`
///    fails with `ERROR_SHARING_VIOLATION` -> this process taints `CLI_LOCK_FAILED_COPIES` and
///    returns `Some(guard)` so the supervisor CLI starts WITHOUT the cross-process `.cli.lock`.
/// 2) The transient `share_mode(0)` handle closes immediately (lock directory & `.cli.lock` are
///    completely healthy again), while the supervisor CLI (`guard`) is STILL running!
/// 3) A second real process (like `--mcp-stdio`) takes exclusive `<project>.lock`, calls
///    `try_no_cli` (SUCCEEDS because `.cli.lock` is readable and unlocked!), and mis-recognizes
///    an `index.lock` created by our running supervisor CLI as an orphan!
#[cfg(windows)]
#[tokio::test(flavor = "multi_thread")]
async fn acc_r5_q12_transient_share_mode_0_this_proc_fails_other_proc_succeeds() {
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::process::CommandExt;
    use std::process::{Command, Stdio};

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

    // Ensure `.cli.lock` exists first, then open it with `share_mode(0)` (transient exclusive
    // non-shared handle, e.g. antivirus/indexer or another handle in this process).
    drop(lock::cli_shared(&w.data, &id).unwrap());
    let transient_blocker = fs::OpenOptions::new().read(true).write(true).share_mode(0).open(&cli_lock_path).unwrap();

    // This process tries to start a supervisor CLI -> `cli_shared` hits ERROR_SHARING_VIOLATION,
    // logs warning, inserts into `CLI_LOCK_FAILED_COPIES`, and returns `Some(guard)` WITHOUT OS lock.
    let cli_guard = killed_locks::hold_direct_cli(&mirror).await;
    assert!(cli_guard.is_some(), "Q12: hold_direct_cli returns Some(guard) even on IO error");

    // Transient blocker closes immediately; lock dir & `.cli.lock` are healthy again,
    // while `cli_guard` (the supervisor CLI) is STILL alive!
    drop(transient_blocker);

    // Spawn a second real process (like `--mcp-stdio`) on the same data_dir.
    let ready_flag = base.join("q12-ready.flag");
    let go_flag = base.join("q12-go.flag");
    let env_val = format!("{}|{}|{}|{}", w.data.display(), id, ready_flag.display(), go_flag.display());
    let mut cmd = Command::new(std::env::current_exe().unwrap());
    cmd.args(["--exact", "local::killed_locks_tests::acc_lflockr5_tests::acc_r5_q12_other_process_probe_subprocess", "--nocapture"])
        .env(Q12_OTHER_PROC_ENV, &env_val)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(0x0800_0000);
    let mut child = cmd.spawn().unwrap();

    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while !ready_flag.is_file() {
        assert!(std::time::Instant::now() < deadline, "Q12: child process never became ready");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    // While `cli_guard` is STILL held, our supervisor CLI writes `index.lock` in `<mirror>/.git`.
    fs::write(&index_lock, b"supervisor-cli-active-lock").unwrap();
    fs::write(&go_flag, b"go").unwrap();
    let status = child.wait().unwrap();
    assert!(status.success(), "Q12: child process exited with {status:?}");

    let other_proc_recorded = rec_path.is_file();
    println!("Q12_OTHER_PROCESS_MISRECOGNIZED_CLI_LOCK={other_proc_recorded}");
    assert!(
        other_proc_recorded,
        "Q12: expected to reproduce cross-process misrecognition when transient share_mode(0) caused CLI_LOCK_FAILED_COPIES"
    );

    drop(cli_guard);
    let _ = fs::remove_file(&index_lock);
    let _ = fs::remove_file(&rec_path);
    let _ = fs::remove_file(&ready_flag);
    let _ = fs::remove_file(&go_flag);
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
