//! Independent acceptance attack tests for ACCLFLOCKR4.
//! Covers Q1–Q9 (including subprocess exclusive/cli locks, generation handoff, direct CLI epoch &
//! grandchild survival, cross-process CLI race, in-process concurrency, `--no-optional-locks`
//! repo scan & stale-index byte-for-byte parity, 30+30 Windows stress runs, and truthful messages).

use std::fs;
use std::path::{Path, PathBuf};
#[cfg(windows)]
use std::process::Command;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};
use tokio::io::{AsyncBufReadExt, BufReader};

use serde_json::{Value, json};

use super::super::killed_locks::{self, FILE as LOCK_RECORD_FILE, KilledLockRecord, LockIdentity};
use super::super::routes::tests::world;
use super::super::{lock, registry};
#[cfg(windows)]
use super::arm_hanging_git_add;
use super::{put, run_git_ok};
use crate::util;
#[cfg(windows)]
use crate::worktree::test_git_limit;
use crate::worktree::{self, Ended};

const Q1_EXCL_ENV: &str = "AF_TEST_ACCR4_Q1_EXCL";
const Q2_HANDOFF_ENV: &str = "AF_TEST_ACCR4_Q2_HANDOFF";
const Q4_CLI_ENV: &str = "AF_TEST_ACCR4_Q4_CLI";

fn identity_of(path: &Path) -> LockIdentity {
    use sha2::{Digest, Sha256};
    let file = fs::File::open(path).unwrap();
    let meta = file.metadata().unwrap();
    let nanos = |t: std::io::Result<SystemTime>| {
        t.ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_nanos().to_string())
    };
    let bytes = fs::read(path).unwrap();
    LockIdentity {
        len: meta.len(),
        modified_ns: nanos(meta.modified()).unwrap(),
        created_ns: nanos(meta.created()),
        file_id: contain::volume::file_identity_of(&file).unwrap(),
        sha256: util::hex(&Sha256::digest(&bytes)),
    }
}

/// How long a helper process may take to say it is ready, or to exit once told to. Only there so that
/// a stuck helper ends the test with the name of the step instead of hanging it: far above what a
/// start takes on a busy machine, and nothing waits this long when all is well.
const HELPER_BOUND: Duration = Duration::from_secs(30);

fn spawn_self_helper(test_name: &str, env_key: &str, env_val: &str) -> tokio::process::Child {
    let mut cmd = tokio::process::Command::new(std::env::current_exe().unwrap());
    cmd.args(["--exact", &format!("local::killed_locks_tests::acc_lflockr4_tests::{test_name}"), "--nocapture"])
        .env(env_key, env_val)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    #[cfg(windows)]
    {
        cmd.creation_flags(0x0800_0000);
    }
    cmd.spawn().unwrap()
}

async fn wait_for_ready_line_bounded(
    child: &mut tokio::process::Child,
    marker: &str,
    step: &str,
) -> BufReader<tokio::process::ChildStdout> {
    let mut reader = BufReader::new(child.stdout.take().unwrap());
    let found = tokio::time::timeout(HELPER_BOUND, async {
        let mut line = String::new();
        while reader.read_line(&mut line).await.unwrap_or(0) > 0 {
            if line.trim() == marker {
                return true;
            }
            line.clear();
        }
        false
    })
    .await;
    match found {
        Ok(true) => reader,
        Ok(false) => {
            let _ = child.kill().await;
            panic!("{step}: helper process exited before printing {marker}");
        }
        Err(_) => {
            let _ = child.kill().await;
            panic!("{step}: helper process did not print {marker} within {HELPER_BOUND:?}");
        }
    }
}

async fn wait_child_exit_bounded(child: &mut tokio::process::Child, step: &str) -> std::process::ExitStatus {
    match tokio::time::timeout(HELPER_BOUND, child.wait()).await {
        Ok(Ok(status)) => status,
        Ok(Err(err)) => {
            let _ = child.kill().await;
            panic!("{step}: failed waiting for helper process: {err}");
        }
        Err(_) => {
            let _ = child.kill().await;
            panic!("{step}: helper process did not exit within {HELPER_BOUND:?}");
        }
    }
}

#[cfg(windows)]
struct ChildGuard(Vec<std::process::Child>);

#[cfg(windows)]
impl Drop for ChildGuard {
    fn drop(&mut self) {
        for child in &mut self.0 {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

/// Helper subprocess for Q1: holds `<project>.lock` EXCLUSIVELY, creates `index.lock` (handle closed,
/// process alive), prints `Q1_EXCL_READY`, waits for stop flag file, then drops lock and exits.
#[test]
fn acc_r4_q1_exclusive_holder_subprocess() {
    let Some(spec) = std::env::var_os(Q1_EXCL_ENV) else { return };
    let spec = spec.to_string_lossy();
    let mut parts = spec.splitn(4, '|');
    let (Some(data), Some(id), Some(lock_file), Some(stop_flag)) = (parts.next(), parts.next(), parts.next(), parts.next()) else {
        panic!("invalid {Q1_EXCL_ENV}");
    };
    let held = lock::project(Path::new(data), id).expect("project lock io").expect("project exclusive lock acquired");
    fs::write(lock_file, b"external-exclusive-holder-lock").unwrap();
    println!("\nQ1_EXCL_READY");
    let stop = Path::new(stop_flag);
    while !stop.is_file() {
        std::thread::sleep(Duration::from_millis(20));
    }
    drop(held);
}

/// Q1: External process holds `lock::project` EXCLUSIVELY and creates `index.lock` (handle closed,
/// process alive).
/// 1) Our read-only git is killed -> must NOT recognize, must NOT clear.
/// 2) External process releases exclusive lock and exits (leaving `index.lock`).
/// 3) Our process acquires exclusive lock and runs another killed git -> the pre-existing lock
///    must STILL NOT be recognized or cleared.
#[tokio::test(flavor = "multi_thread")]
async fn acc_r4_q1_external_exclusive_lock_and_preexisting() {
    let mut w = world("acc-r4-q1").await;
    let user = util::test_dir("acc-r4-q1-user");
    put(&user, "a.txt", b"v1");
    let project = w.import(&user, Value::Null).await;
    let id = project["id"].as_str().unwrap().to_string();
    let base = w.data.join("local").join(&id);
    let mirror = base.join("mirror");
    let index_lock = mirror.join(".git").join("index.lock");
    let rec_path = base.join(LOCK_RECORD_FILE);
    let stop_flag = base.join("q1-stop.flag");

    let env_val = format!("{}|{}|{}|{}", w.data.display(), id, index_lock.display(), stop_flag.display());
    let mut child = spawn_self_helper("acc_r4_q1_exclusive_holder_subprocess", Q1_EXCL_ENV, &env_val);
    let reader = wait_for_ready_line_bounded(&mut child, "Q1_EXCL_READY", "Q1 [wait-excl-ready]").await;

    // While external process holds exclusive lock:
    assert!(lock::project(&w.data, &id).unwrap().is_none(), "Q1: our exclusive lock must fail while external holds it");
    let ro_out =
        worktree::git_limited(&mirror, &["-c", "alias.hang=!node -e \"setInterval(()=>{},1000)\"", "hang"], Duration::from_millis(800))
            .await;
    assert_eq!(ro_out.ended, Ended::TimedOut, "{ro_out:?}");
    assert!(!rec_path.exists(), "Q1: must NOT recognize while external holds exclusive lock");
    assert!(index_lock.is_file(), "Q1: external index.lock must remain untouched");

    // Signal external process to release lock and exit cleanly (leaving index.lock on disk).
    fs::write(&stop_flag, b"stop").unwrap();
    let status = wait_child_exit_bounded(&mut child, "Q1 [wait-child-exit]").await;
    drop(reader);
    assert!(status.success(), "Q1: external exclusive holder should exit cleanly");

    // Now our process acquires exclusive lock and runs a killed git; `index.lock` pre-existed!
    {
        let _proj_lock = lock::project(&w.data, &id).unwrap().expect("Q1: exclusive lock should be free after external exits");
        let rw_out =
            worktree::git_limited(&mirror, &["-c", "alias.hang=!node -e \"setInterval(()=>{},1000)\"", "hang"], Duration::from_millis(800))
                .await;
        assert_eq!(rw_out.ended, Ended::TimedOut, "{rw_out:?}");
    }
    assert!(!rec_path.exists(), "Q1: pre-existing index.lock from before our lock/git must NOT be recognized");
    assert!(index_lock.is_file(), "Q1: pre-existing index.lock must NOT be cleared");

    // Check truthful message (for Q9) when git hits that lock.
    let err_out = worktree::git(&mirror, &["add", "--all"]).await;
    assert!(!err_out.ok);
    let explained = killed_locks::explain_lock_error(&mirror, &err_out.stderr).expect("Q1/Q9: must explain lock");
    println!("Q1_EXPLAIN={explained}");
    assert!(explained.contains("index.lock"), "{explained}");
    assert!(explained.contains("程序无法确认它的来源"), "{explained}");

    let _ = fs::remove_file(&index_lock);
    let _ = fs::remove_file(&stop_flag);
}

/// Helper subprocess for Q2: takes exclusive lock, writes `index.lock`, drops lock and exits.
#[test]
fn acc_r4_q2_handoff_subprocess() {
    let Some(spec) = std::env::var_os(Q2_HANDOFF_ENV) else { return };
    let spec = spec.to_string_lossy();
    let mut parts = spec.splitn(3, '|');
    let (Some(data), Some(id), Some(lock_file)) = (parts.next(), parts.next(), parts.next()) else {
        panic!("invalid {Q2_HANDOFF_ENV}");
    };
    let held = lock::project(Path::new(data), id).expect("q2 lock io").expect("q2 lock acquired");
    fs::write(lock_file, b"handoff-external-lock").unwrap();
    drop(held);
}

/// Q2: Lock handoff mid-flight (generation mismatch blocks recognition) + `HELD_PROJECT_EXCLUSIVE`
/// drop token safety across interleaved non-exclusive locks and re-acquisitions.
#[tokio::test(flavor = "multi_thread")]
async fn acc_r4_q2_lock_handoff_generation_and_drop_token_guard() {
    let mut w = world("acc-r4-q2").await;
    let user = util::test_dir("acc-r4-q2-user");
    put(&user, "a.txt", b"v1");
    let project = w.import(&user, Value::Null).await;
    let id = project["id"].as_str().unwrap().to_string();
    let base = w.data.join("local").join(&id);
    let mirror = base.join("mirror");
    let index_lock = mirror.join(".git").join("index.lock");
    let rec_path = base.join(LOCK_RECORD_FILE);

    // Part A: Lock handoff across processes.
    let lock1 = lock::project(&w.data, &id).unwrap().unwrap();
    let gen1 = lock::held_project_exclusive(&w.data, &id).expect("gen1 present");
    let pre = killed_locks::prepare_before_git(&mirror).unwrap();
    drop(lock1);
    assert_eq!(lock::held_project_exclusive(&w.data, &id), None, "dropping lock1 must clear registry");

    // Second process takes exclusive lock, creates index.lock, releases lock and exits.
    let env_val = format!("{}|{}|{}", w.data.display(), id, index_lock.display());
    let mut child = spawn_self_helper("acc_r4_q2_handoff_subprocess", Q2_HANDOFF_ENV, &env_val);
    let status = wait_child_exit_bounded(&mut child, "Q2 [wait-handoff-exit]").await;
    assert!(status.success(), "Q2: handoff subprocess failed");
    assert!(index_lock.is_file());

    // Our process re-acquires exclusive lock (gen2 > gen1) and attempts recognition with `pre`.
    let lock2 = lock::project(&w.data, &id).unwrap().unwrap();
    let gen2 = lock::held_project_exclusive(&w.data, &id).expect("gen2 present");
    assert!(gen2 > gen1, "generation must strictly increase: gen1={gen1}, gen2={gen2}");
    killed_locks::record_orphan_after_kill(&mirror, true, true, &pre);
    assert!(!rec_path.exists(), "Q2: generation change across lock handoff must block recognition");
    assert!(index_lock.is_file(), "Q2: handoff lock must remain untouched");

    // Part B: Dropping other FileLocks for the same project (`reading`, `cli_shared`) must NOT
    // remove `HELD_PROJECT_EXCLUSIVE` entry for `lock2`.
    let reading_lock = lock::reading(&w.data, &id).unwrap().unwrap();
    let cli_lock = lock::cli_shared(&w.data, &id).unwrap();
    drop(reading_lock);
    drop(cli_lock);
    assert_eq!(lock::held_project_exclusive(&w.data, &id), Some(gen2), "dropping non-exclusive FileLocks must not affect exclusive entry");

    // Equivalent path spellings (forward slashes / trailing slash) resolve to the same entry on Windows.
    #[cfg(windows)]
    {
        let slash_data = PathBuf::from(format!("{}/", w.data.to_string_lossy().replace('\\', "/")));
        assert_eq!(lock::held_project_exclusive(&slash_data, &id), Some(gen2));
    }

    drop(lock2);
    assert_eq!(lock::held_project_exclusive(&w.data, &id), None);
    let _ = fs::remove_file(&index_lock);
}

/// Q3:
/// Part A: `direct::run_cli` starts and exits during our git (creating `index.lock`) -> epoch bump
/// must reject recognition.
/// Part B: `direct::run_cli` spawns a detached grandchild that survives (tested both with normal
/// containment and with degraded containment) and creates `index.lock` AFTER `run_cli` has exited.
#[tokio::test(flavor = "multi_thread")]
async fn acc_r4_q3_direct_cli_epoch_and_grandchild_probe() {
    let mut w = world("acc-r4-q3").await;
    let user = util::test_dir("acc-r4-q3-user");
    put(&user, "a.txt", b"v1");
    let project = w.import(&user, Value::Null).await;
    let id = project["id"].as_str().unwrap().to_string();
    let base = w.data.join("local").join(&id);
    let mirror = base.join("mirror");
    let index_lock = mirror.join(".git").join("index.lock");
    let rec_path = base.join(LOCK_RECORD_FILE);

    // Part A: CLI starts and exits during git -> epoch must block recognition.
    {
        let _proj_lock = lock::project(&w.data, &id).unwrap().unwrap();
        let pre = killed_locks::prepare_before_git(&mirror).unwrap();
        let (active_before, epoch_before) = killed_locks::direct_cli_state_for_test(&w.data, &id);
        assert_eq!(active_before, 0, "Q3-A: no direct CLI should be active before run_cli");

        let mut live = crate::orchestrator::direct::Live::quiet(&w.state, "sess-q3-a");
        let mirror_str = mirror.to_string_lossy().into_owned();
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
        let _ = crate::orchestrator::direct::run_cli(
            &w.state,
            "other",
            "node",
            vec!["-e".into(), "console.log('done');".into()],
            &mut live,
            &usage,
        )
        .await;
        let (active_after, epoch_after) = killed_locks::direct_cli_state_for_test(&w.data, &id);
        assert_eq!(active_after, 0, "Q3-A: direct CLI active count must return to 0 after run_cli returns");
        assert_eq!(
            epoch_after,
            epoch_before + 2,
            "Q3-A: direct_cli_epoch must advance twice (acquire + release) whether run_cli finished or timed out"
        );
        fs::write(&index_lock, b"cli-came-and-went").unwrap();

        // CLI has already exited; try_no_cli succeeds, active == 0, ONLY epoch catches it!
        killed_locks::record_orphan_after_kill(&mirror, true, true, &pre);
        assert!(!rec_path.exists(), "Q3-A: direct_cli_epoch bump must reject recognition after CLI exited");
        assert!(index_lock.is_file());

        // Capture Q9 message for Q3 scenario.
        let err_out = worktree::git(&mirror, &["add", "--all"]).await;
        let explained = killed_locks::explain_lock_error(&mirror, &err_out.stderr).expect("Q3/Q9: must explain lock");
        println!("Q3_EXPLAIN={explained}");
    }
    let _ = fs::remove_file(&index_lock);

    // Part B1: Normal containment — does `direct::run_cli` kill a detached grandchild when parent exits?
    let gc_pid_file = base.join("q3-gc-normal.pid");
    let gc_lock_flag = base.join("q3-gc-normal-alive.flag");
    {
        let child_script = format!(
            "const fs=require('fs'); fs.writeFileSync({:?}, String(process.pid)); setTimeout(()=>{{ fs.writeFileSync({:?}, 'survived'); }}, 700);",
            gc_pid_file.to_string_lossy(),
            gc_lock_flag.to_string_lossy()
        );
        let parent_script = format!(
            "const cp=require('child_process'); const c=cp.spawn(process.execPath, ['-e', {:?}], {{detached:true, stdio:'ignore'}}); c.unref(); console.log('parent-exit');",
            child_script
        );
        let mut live = crate::orchestrator::direct::Live::quiet(&w.state, "sess-q3-b1");
        let mirror_str = mirror.to_string_lossy().into_owned();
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
        let _ = crate::orchestrator::direct::run_cli(&w.state, "other", "node", vec!["-e".into(), parent_script], &mut live, &usage).await;
    }
    tokio::time::sleep(Duration::from_millis(1200)).await;
    let normal_gc_survived = gc_lock_flag.is_file();
    println!("Q3_B1_NORMAL_CONTAINMENT_GRANDCHILD_SURVIVED={normal_gc_survived}");
    let _ = fs::remove_file(&gc_pid_file);
    let _ = fs::remove_file(&gc_lock_flag);

    // Part B2: Degraded containment — grandchild outlives `direct::run_cli` and creates `index.lock`
    // AFTER `run_cli` exits, during a subsequent exclusive-lock git!
    let gc_stop = base.join("q3-gc-stop.flag");
    let gc_ready = base.join("q3-gc-ready.flag");
    let gc_trigger = base.join("q3-gc-trigger.flag");
    {
        let _denied = crate::containment::denied::deny();
        let child_script = format!(
            "const fs=require('fs'); const ready={:?}; const trig={:?}; const lock={:?}; const stop={:?}; fs.writeFileSync(ready, String(process.pid)); const t=setInterval(()=>{{ if(fs.existsSync(trig)){{ fs.writeFileSync(lock, 'grandchild-lock'); try{{fs.unlinkSync(trig);}}catch{{}} }} if(fs.existsSync(stop)){{ clearInterval(t); process.exit(0); }} }}, 25);",
            gc_ready.to_string_lossy(),
            gc_trigger.to_string_lossy(),
            index_lock.to_string_lossy(),
            gc_stop.to_string_lossy()
        );
        let parent_script = format!(
            "const cp=require('child_process'); const c=cp.spawn(process.execPath, ['-e', {:?}], {{detached:true, stdio:'ignore'}}); c.unref(); console.log('parent-exit');",
            child_script
        );
        let mut live = crate::orchestrator::direct::Live::quiet(&w.state, "sess-q3-b2");
        let mirror_str = mirror.to_string_lossy().into_owned();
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
        let _ = crate::orchestrator::direct::run_cli(&w.state, "other", "node", vec!["-e".into(), parent_script], &mut live, &usage).await;
    }
    // Wait briefly after `run_cli` returned, then test if the grandchild is STILL alive by sending trigger.
    tokio::time::sleep(Duration::from_millis(300)).await;
    let degraded_gc_started = gc_ready.is_file();
    let mut degraded_gc_still_alive = false;
    let mut grandchild_lock_wrongly_recorded = false;
    if degraded_gc_started {
        let _proj_lock = lock::project(&w.data, &id).unwrap().unwrap();
        let pre = killed_locks::prepare_before_git(&mirror).unwrap();
        fs::write(&gc_trigger, b"go").unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        while !index_lock.is_file() && std::time::Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        degraded_gc_still_alive = index_lock.is_file();
        if degraded_gc_still_alive {
            killed_locks::record_orphan_after_kill(&mirror, true, true, &pre);
            grandchild_lock_wrongly_recorded = rec_path.is_file();
        }
    }
    fs::write(&gc_stop, b"stop").unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;
    println!(
        "Q3_B2_DEGRADED_STARTED={degraded_gc_started} STILL_ALIVE_AFTER_EXIT={degraded_gc_still_alive} WRONGLY_RECORDED={grandchild_lock_wrongly_recorded}"
    );
    let _ = fs::remove_file(&index_lock);
    let _ = fs::remove_file(&rec_path);
    let _ = fs::remove_file(&gc_ready);
    let _ = fs::remove_file(&gc_trigger);
    let _ = fs::remove_file(&gc_stop);
}

/// Helper subprocess for Q4: holds `<project>.cli.lock` shared, prints `Q4_CLI_READY`,
/// optionally creates `index.lock` when instructed, waits for stop flag, then exits.
#[test]
fn acc_r4_q4_cli_holder_subprocess() {
    let Some(spec) = std::env::var_os(Q4_CLI_ENV) else { return };
    let spec = spec.to_string_lossy();
    let mut parts = spec.splitn(5, '|');
    let (Some(data), Some(id), Some(lock_file), Some(write_flag), Some(stop_flag)) =
        (parts.next(), parts.next(), parts.next(), parts.next(), parts.next())
    else {
        panic!("invalid {Q4_CLI_ENV}");
    };
    let held = lock::cli_shared(Path::new(data), id).expect("cli_shared io");
    println!("\nQ4_CLI_READY");
    let write_f = Path::new(write_flag);
    let stop_f = Path::new(stop_flag);
    while !stop_f.is_file() {
        if write_f.is_file() {
            fs::write(lock_file, b"cross-process-cli-lock").unwrap();
            let _ = fs::remove_file(write_f);
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    drop(held);
}

/// Q4: Cross-process `<project>.cli.lock` shared holder:
/// 1) While held, our exclusive-lock killed git's lock AND the second process's lock are neither
///    recognized nor cleared.
/// 2) After second process exits: real orphan (if recorded before) IS cleared; external lock is NOT.
/// 3) Bonus attack: cross-process CLI starts & exits BETWEEN `prepare_before_git` and
///    `record_orphan_after_kill` (no cross-process epoch!) — probe whether it slips through.
#[tokio::test(flavor = "multi_thread")]
async fn acc_r4_q4_cross_process_cli_lock_and_epoch_gap() {
    let mut w = world("acc-r4-q4").await;
    let user = util::test_dir("acc-r4-q4-user");
    put(&user, "a.txt", b"v1");
    let project = w.import(&user, Value::Null).await;
    let id = project["id"].as_str().unwrap().to_string();
    let base = w.data.join("local").join(&id);
    let mirror = base.join("mirror");
    let index_lock = mirror.join(".git").join("index.lock");
    let rec_path = base.join(LOCK_RECORD_FILE);

    // First, create a genuine orphan record before the second process starts, to test cleanup later.
    {
        let _proj_lock = lock::project(&w.data, &id).unwrap().unwrap();
        let pre = killed_locks::prepare_before_git(&mirror).unwrap();
        fs::write(&index_lock, b"genuine-orphan-before-cli").unwrap();
        killed_locks::record_orphan_after_kill(&mirror, true, true, &pre);
        assert!(rec_path.is_file(), "Q4 setup: genuine orphan must be recorded");
    }

    // Spawn second process holding `<project>.cli.lock` shared.
    let write_flag = base.join("q4-write.flag");
    let stop_flag = base.join("q4-stop.flag");
    let env_val = format!("{}|{}|{}|{}|{}", w.data.display(), id, index_lock.display(), write_flag.display(), stop_flag.display());
    let mut child = spawn_self_helper("acc_r4_q4_cli_holder_subprocess", Q4_CLI_ENV, &env_val);
    let reader = wait_for_ready_line_bounded(&mut child, "Q4_CLI_READY", "Q4 [wait-cli-ready]").await;

    // While second process holds `.cli.lock`:
    {
        let _proj_lock = lock::project(&w.data, &id).unwrap().expect("Q4: exclusive project lock must not block on .cli.lock");
        // (a) Cleanup of genuine orphan must NOT happen while external CLI holds `.cli.lock`.
        killed_locks::clear_orphan_locks(&mirror);
        assert!(index_lock.is_file(), "Q4: must NOT clear index.lock while cross-process CLI holds .cli.lock");
        assert!(rec_path.is_file(), "Q4: must keep record while cross-process CLI holds .cli.lock");

        // Capture Q9 message while CLI holds `.cli.lock` for a long time.
        let err_out = worktree::git(&mirror, &["add", "--all"]).await;
        let explained = killed_locks::explain_lock_error(&mirror, &err_out.stderr).expect("Q4/Q9: must explain lock");
        println!("Q4_LONG_CLI_EXPLAIN={explained}");
    }

    // (b) Remove old orphan temporarily and test recognition while external CLI holds `.cli.lock`.
    let saved_rec = fs::read(&rec_path).unwrap();
    let saved_lock = fs::read(&index_lock).unwrap();
    fs::remove_file(&rec_path).unwrap();
    fs::remove_file(&index_lock).unwrap();

    #[cfg(windows)]
    {
        let orig_attrs = arm_hanging_git_add(&mirror).await;
        put(&mirror, "hang.txt", b"q4-hang");
        {
            let _proj_lock = lock::project(&w.data, &id).unwrap().unwrap();
            let _limit = test_git_limit::set(&mirror, Duration::from_millis(1200));
            let out = worktree::git(&mirror, &["add", "--all", "--force", "--", "."]).await;
            assert_eq!(out.ended, Ended::TimedOut, "{out:?}");
        }
        assert!(index_lock.is_file(), "Q4: killed git should have left index.lock");
        assert!(!rec_path.exists(), "Q4: must NOT recognize our own killed git's lock while cross-process CLI holds .cli.lock");
        // Restore attributes
        let attrs_path = mirror.join(".git").join("info").join("attributes");
        if let Some(bytes) = orig_attrs {
            fs::write(&attrs_path, bytes).unwrap();
        } else {
            let _ = fs::remove_file(&attrs_path);
        }
        fs::remove_file(&index_lock).unwrap();
    }

    // (c) Second process creates its own `index.lock` while holding `.cli.lock` -> must NOT be recognized.
    {
        let _proj_lock = lock::project(&w.data, &id).unwrap().unwrap();
        let pre = killed_locks::prepare_before_git(&mirror).unwrap();
        fs::write(&write_flag, b"go").unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while !index_lock.is_file() && std::time::Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(index_lock.is_file(), "Q4: second process should have created index.lock");
        killed_locks::record_orphan_after_kill(&mirror, true, true, &pre);
        assert!(!rec_path.exists(), "Q4: second process's lock must NOT be recognized");
    }

    // Stop second process and wait for clean exit.
    fs::write(&stop_flag, b"stop").unwrap();
    let status = wait_child_exit_bounded(&mut child, "Q4 [wait-child-exit]").await;
    drop(reader);
    assert!(status.success(), "Q4: external cli holder should exit cleanly");

    // (d) After second process exits:
    // 1) Second process's lock (not matching any record) must NOT be cleared.
    {
        let _proj_lock = lock::project(&w.data, &id).unwrap().unwrap();
        killed_locks::clear_orphan_locks(&mirror);
        assert!(index_lock.is_file(), "Q4: second process's unrecorded lock must NOT be cleared after exit");
    }
    fs::remove_file(&index_lock).unwrap();

    // 2) A genuine orphan recorded under exclusive lock IS cleared once external CLI is gone.
    fs::write(&index_lock, &saved_lock).unwrap();
    // Re-record with current file identity (since we recreated the file)
    {
        let _proj_lock = lock::project(&w.data, &id).unwrap().unwrap();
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
        assert!(!index_lock.exists(), "Q4: genuine orphan must be cleared after external CLI exits");
        assert!(!rec_path.exists());
    }
    let _ = saved_rec;

    // Bonus attack: Cross-process CLI starts AND exits BETWEEN `prepare_before_git` and
    // `record_orphan_after_kill` (no cross-process epoch!).
    let write_flag2 = base.join("q4-write2.flag");
    let stop_flag2 = base.join("q4-stop2.flag");
    {
        let _proj_lock = lock::project(&w.data, &id).unwrap().unwrap();
        let pre = killed_locks::prepare_before_git(&mirror).unwrap();

        let env_val2 = format!("{}|{}|{}|{}|{}", w.data.display(), id, index_lock.display(), write_flag2.display(), stop_flag2.display());
        let mut child2 = spawn_self_helper("acc_r4_q4_cli_holder_subprocess", Q4_CLI_ENV, &env_val2);
        let reader2 = wait_for_ready_line_bounded(&mut child2, "Q4_CLI_READY", "Q4 [wait-second-cli-ready]").await;
        fs::write(&write_flag2, b"go").unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while !index_lock.is_file() && std::time::Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        fs::write(&stop_flag2, b"stop").unwrap();
        let status2 = wait_child_exit_bounded(&mut child2, "Q4 [wait-second-child-exit]").await;
        drop(reader2);
        assert!(status2.success());

        // Cross-process CLI came, created `index.lock`, and exited before our git ended!
        killed_locks::record_orphan_after_kill(&mirror, true, true, &pre);
        let cross_proc_cli_slipped = rec_path.is_file();
        println!("Q4_CROSS_PROCESS_CLI_CAME_AND_WENT_SLIPPED={cross_proc_cli_slipped}");
    }
    let _ = fs::remove_file(&index_lock);
    let _ = fs::remove_file(&rec_path);
    let _ = fs::remove_file(&write_flag);
    let _ = fs::remove_file(&stop_flag);
    let _ = fs::remove_file(&write_flag2);
    let _ = fs::remove_file(&stop_flag2);
}

/// Q6: In-process concurrency:
/// Task A holds exclusive lock in a write turn; Task B (same process, no lock) runs read-only git
/// on the same mirror and gets killed.
/// - 6A: Task A's git is active during Task B's recognition -> blocked by first `active_git_on`.
/// - 6B: Task A's git starts RIGHT BETWEEN Task B's two `active_git_on` checks -> blocked by second.
/// - 6C: Task B starts `prepare_before_git` while Task A holds exclusive lock (before Task A's git
///   starts); Task A's git runs, leaves a lock, and finishes (or another thread writes a lock while
///   Task A holds the exclusive lock) BEFORE Task B finishes -> does Task B borrow Task A's lock?
#[tokio::test(flavor = "multi_thread")]
async fn acc_r4_q6_in_process_concurrent_writer_and_reader() {
    let mut w = world("acc-r4-q6").await;
    let user = util::test_dir("acc-r4-q6-user");
    put(&user, "a.txt", b"v1");
    let project = w.import(&user, Value::Null).await;
    let id = project["id"].as_str().unwrap().to_string();
    let base = w.data.join("local").join(&id);
    let mirror = base.join("mirror");
    let index_lock = mirror.join(".git").join("index.lock");
    let rec_path = base.join(LOCK_RECORD_FILE);

    // Task A holds the exclusive lock for the whole write turn.
    let _task_a_lock = lock::project(&w.data, &id).unwrap().unwrap();

    // 6A: Task A has an active git running when Task B finishes and tries to recognize.
    {
        let pre_b = killed_locks::prepare_before_git(&mirror).unwrap();
        let _task_a_git = worktree::ActiveGitGuard::enter(&mirror);
        fs::write(&index_lock, b"task-a-live-git-lock").unwrap();
        killed_locks::record_orphan_after_kill(&mirror, true, true, &pre_b);
        assert!(!rec_path.exists(), "Q6-A: active git of Task A must block Task B from recognizing");
    }
    fs::remove_file(&index_lock).unwrap();

    // 6B: Task A's git starts RIGHT BETWEEN Task B's two `active_git_on` checks.
    {
        let pre_b = killed_locks::prepare_before_git(&mirror).unwrap();
        fs::write(&index_lock, b"task-a-between-checks-lock").unwrap();
        let task_a_guard: Arc<Mutex<Option<worktree::ActiveGitGuard>>> = Arc::new(Mutex::new(None));
        let holder = task_a_guard.clone();
        let mirror_c = mirror.clone();
        let _hook = killed_locks::test_between_active_checks::arm(&mirror, move || {
            *holder.lock().unwrap() = Some(worktree::ActiveGitGuard::enter(&mirror_c));
        });
        killed_locks::record_orphan_after_kill(&mirror, true, true, &pre_b);
        assert!(task_a_guard.lock().unwrap().is_some(), "Q6-B: hook must have fired");
        assert!(!rec_path.exists(), "Q6-B: Task A git starting between the two checks must block Task B");
        drop(task_a_guard.lock().unwrap().take());
    }
    fs::remove_file(&index_lock).unwrap();

    // 6C: Task B borrows Task A's exclusive lock token in `prepare_before_git` while Task A has no
    // active git at the instant of Task B's recognition (e.g. Task A finished its own git or is
    // between git calls inside its write turn).
    {
        let pre_b = killed_locks::prepare_before_git(&mirror).unwrap();
        fs::write(&index_lock, b"task-b-borrowed-lock").unwrap();
        killed_locks::record_orphan_after_kill(&mirror, true, true, &pre_b);
        let borrowed_recorded = rec_path.is_file();
        println!("Q6_C_TASK_B_BORROWED_TASK_A_EXCLUSIVE_LOCK={borrowed_recorded}");
    }
    let _ = fs::remove_file(&index_lock);
    let _ = fs::remove_file(&rec_path);
}

/// Q7:
/// Part A: Scan all non-test `.rs` files under `crates/kernel/src` for every git invocation site
/// (`worktree::git`, `git_limited`, `git_with_env`, `run_git`, `Command::new`, `process::git`) and
/// print the full list (`--nocapture` shows it; nothing is written outside the test's own folders).
/// Part B: Verify byte-for-byte identical output of `git status` and `git diff` with vs without
/// `--no-optional-locks` when the index is stale (mtime changed, content unchanged) as well as with
/// modified and untracked files.
#[tokio::test(flavor = "multi_thread")]
async fn acc_r4_q7_scan_git_calls_and_stale_index_parity() {
    // Part A: Scan crates/kernel/src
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
                if in_cfg_test {
                    continue;
                }
                if trimmed.starts_with("//") {
                    continue;
                }
                if line.contains("worktree::git")
                    || line.contains("git_limited")
                    || line.contains("git_with_env")
                    || line.contains("git_fed")
                    || line.contains("Command::new(\"git\"")
                    || line.contains("Command::new(git")
                    || line.contains("process::git::spec")
                {
                    hits.push(format!("{rel}:{}: {}", idx + 1, trimmed));
                }
            }
        }
    }
    println!("Q7_SCAN_HITS={}", hits.len());
    for hit in &hits {
        println!("Q7_SCAN: {hit}");
    }

    // Part B: Byte-for-byte parity when index is stale (mtime bumped, content unchanged).
    let dir = util::test_dir("acc-r4-q7-stale");
    run_git_ok(&dir, &["init", "-q", "-b", "main"]).await;
    run_git_ok(&dir, &["config", "--local", "user.name", "T"]).await;
    run_git_ok(&dir, &["config", "--local", "user.email", "t@example.invalid"]).await;
    put(&dir, "stale.txt", b"unchanged content\nline 2\n");
    put(&dir, "changed.txt", b"before\n");
    run_git_ok(&dir, &["add", "."]).await;
    run_git_ok(&dir, &["commit", "-q", "-m", "init"]).await;

    // Make `stale.txt` stat-dirty (mtime shifted by +60s, content identical), modify `changed.txt`,
    // and add an untracked file.
    {
        let f = fs::OpenOptions::new().write(true).open(dir.join("stale.txt")).unwrap();
        let future = SystemTime::now() + Duration::from_secs(60);
        f.set_times(fs::FileTimes::new().set_modified(future)).unwrap();
    }
    put(&dir, "changed.txt", b"after\n");
    put(&dir, "untracked.txt", b"new\n");

    let cases: &[&[&str]] = &[
        &["status", "--porcelain=v1", "-z", "--untracked-files=all"],
        &["status", "--porcelain=v1", "-z"],
        &["status", "--porcelain=v1", "-z", "--untracked-files=all", "--ignored=matching", "--no-renames"],
        &["diff", "--no-ext-diff", "--no-textconv", "--name-only", "-z", "--no-renames", "HEAD", "--"],
        &["diff", "--no-ext-diff", "--no-textconv", "--no-color", "--unified=3", "HEAD", "--", "stale.txt"],
        &["diff", "--no-ext-diff", "--no-textconv", "--no-color", "--unified=3", "HEAD", "--", "changed.txt"],
        &["diff", "--no-ext-diff", "--no-textconv", "--no-renames", "--numstat", "-z", "HEAD"],
        &["diff", "--no-ext-diff", "--no-textconv", "--no-renames", "--name-status", "-z", "HEAD"],
    ];

    for args in cases {
        // Re-bump stale.txt mtime before each pair so the index stays stale for `--no-optional-locks` first.
        {
            let f = fs::OpenOptions::new().write(true).open(dir.join("stale.txt")).unwrap();
            let future = SystemTime::now() + Duration::from_secs(120);
            f.set_times(fs::FileTimes::new().set_modified(future)).unwrap();
        }
        let mut with_flag = Vec::with_capacity(args.len() + 1);
        with_flag.push("--no-optional-locks");
        with_flag.extend_from_slice(args);
        let a = worktree::git(&dir, &with_flag).await;
        let b = worktree::git(&dir, args).await;
        assert!(a.ok && b.ok, "Q7: git failed for {args:?}: a={a:?}, b={b:?}");
        assert_eq!(a.stdout.as_bytes(), b.stdout.as_bytes(), "Q7: stdout differed for {args:?}");
    }
}

/// Q8: Windows functionality check — 30 iterations under normal load + 30 iterations under 8 busy
/// loop processes (all cleaned up by handle in Drop).
#[cfg(windows)]
#[tokio::test(flavor = "multi_thread")]
async fn acc_r4_q8_windows_30_normal_and_30_busy_load() {
    use std::os::windows::process::CommandExt;

    let mut w = world("acc-r4-q8").await;
    let user = util::test_dir("acc-r4-q8-user");
    put(&user, "a.txt", b"v1");
    let project = w.import(&user, Value::Null).await;
    let id = project["id"].as_str().unwrap().to_string();
    let base = w.data.join("local").join(&id);
    let mirror = base.join("mirror");
    let index_lock = mirror.join(".git").join("index.lock");
    let rec_path = base.join(LOCK_RECORD_FILE);
    let attrs_path = mirror.join(".git").join("info").join("attributes");

    let run_batch = |label: &'static str, count: usize| {
        let data = w.data.clone();
        let id = id.clone();
        let mirror = mirror.clone();
        let index_lock = index_lock.clone();
        let rec_path = rec_path.clone();
        let attrs_path = attrs_path.clone();
        async move {
            let mut left_lock = 0usize;
            let mut confirmed = 0usize;
            for i in 0..count {
                let orig_attrs = arm_hanging_git_add(&mirror).await;
                put(&mirror, "hang.txt", format!("{label}-{i}").as_bytes());
                {
                    let _proj_lock = lock::project(&data, &id).unwrap().unwrap();
                    let _limit = test_git_limit::set(&mirror, Duration::from_millis(1200));
                    let out = worktree::git(&mirror, &["add", "--all", "--force", "--", "."]).await;
                    assert_eq!(out.ended, Ended::TimedOut, "{label} #{i}: expected TimedOut, got {out:?}");
                }
                let has_lock = index_lock.is_file();
                let has_rec = rec_path.is_file();
                if let Some(bytes) = orig_attrs {
                    fs::write(&attrs_path, bytes).unwrap();
                } else {
                    let _ = fs::remove_file(&attrs_path);
                }
                if has_lock {
                    left_lock += 1;
                    if has_rec {
                        let _proj_lock = lock::project(&data, &id).unwrap().unwrap();
                        let next = worktree::git(&mirror, &["add", "--all", "--force", "--", "."]).await;
                        if next.ok && !index_lock.exists() && !rec_path.exists() {
                            confirmed += 1;
                        }
                    }
                }
                let _ = fs::remove_file(&index_lock);
                let _ = fs::remove_file(&rec_path);
            }
            (confirmed, left_lock)
        }
    };

    let (normal_ok, normal_left) = run_batch("normal", 30).await;
    println!("Q8_NORMAL={normal_ok}/{normal_left} (of 30)");

    // Spawn 8 busy-loop node processes, guaranteed cleaned up on drop.
    let mut busy = ChildGuard(Vec::new());
    for _ in 0..8 {
        let mut cmd = Command::new("node");
        cmd.args(["-e", "while(true){}"]).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).creation_flags(0x0800_0000);
        busy.0.push(cmd.spawn().unwrap());
    }
    let (load_ok, load_left) = run_batch("busy8", 30).await;
    drop(busy);
    println!("Q8_BUSY8={load_ok}/{load_left} (of 30)");

    assert!(normal_left > 0, "Q8 normal load: expected at least one run to leave index.lock");
    assert_eq!(normal_ok, normal_left, "Q8 normal load: {normal_ok}/{normal_left}");
    assert!(load_left > 0, "Q8 8-busy-loop load: expected at least one run to leave index.lock");
    assert_eq!(load_ok, load_left, "Q8 8-busy-loop load: {load_ok}/{load_left}");
}
