//! Exclusive OS file lock ensuring at most one externally serving HTTP kernel runs per data
//! directory (`docs/kernel-contract/process.md`).
//!
//! Uses the same OS file-lock primitive as `local::lock` (`fsutil::try_lock_file`, backed by
//! `std::fs::File::try_lock`). The lock file `<data>/kernel.lock` stays on disk; liveness is
//! judged solely by the OS lock, never by whether the file exists.
//!
//! Optional holder metadata (`pid`, and `port` once bound) is stored in a separate unlocked file
//! `<data>/kernel.lock.json` so a rejected second kernel can read it on Windows too (where
//! `LockFileEx` locks are mandatory and block reading the locked file itself).

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Exit code when another externally serving kernel already holds the data directory lock.
/// Distinct from `0` (clean exit), `1` (general startup/fatal error), `125` (`SHIM_SETUP_FAILED`),
/// and `137` (`SHIM_KERNEL_GONE`).
pub const EXIT_ALREADY_RUNNING: i32 = 20;

/// Exclusive OS lock file inside `<data>`.
pub const LOCK_FILE_NAME: &str = "kernel.lock";

/// Unlocked sidecar carrying the active holder's PID, (once bound) HTTP port, and the exact
/// `kernel.lock` modification-time stamp proving this holder wrote it.
pub const INFO_FILE_NAME: &str = "kernel.lock.json";

/// Upper bound on bytes read from `kernel.lock.json` so a huge or hostile file never stalls or
/// consumes unbounded memory.
const MAX_INFO_FILE_BYTES: u64 = 4096;

/// Human-readable message prefix written to stderr and `logs/kernel.log` when rejected.
pub const ALREADY_RUNNING_PREFIX: &str = "这个数据目录已经有一个 AgentFlagship 内核在运行";

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct LockStamp {
    secs: u64,
    nanos: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct InfoRecord {
    pid: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    port: Option<u16>,
    lock_mtime_secs: u64,
    lock_mtime_nanos: u32,
}

#[derive(Debug, Default, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct HolderInfo {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pid: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub port: Option<u16>,
}

/// Held exclusive lock for the data directory; kept alive in `main` until process shutdown ends.
#[derive(Debug)]
pub struct InstanceLock {
    file: File,
    info_path: PathBuf,
    pid: u32,
    stamp: Option<LockStamp>,
}

#[derive(Debug)]
pub enum AcquireError {
    AlreadyRunning { data_dir: PathBuf, holder: HolderInfo },
    Io(io::Error),
}

/// Tries to acquire the exclusive OS file lock on `<data_dir>/kernel.lock` without waiting or
/// retrying. On success, advances `kernel.lock`'s modification time via the open lock handle and
/// records the read-back stamp alongside this process's PID in `<data_dir>/kernel.lock.json`
/// (best-effort). On contention, reads `<data_dir>/kernel.lock.json` read-only and trusts it only
/// when its recorded stamp matches `kernel.lock`'s current metadata modification time exactly.
pub fn acquire(data_dir: &Path) -> Result<InstanceLock, AcquireError> {
    acquire_inner(data_dir, false, || {})
}

fn acquire_inner(data_dir: &Path, fail_write: bool, before_write: impl FnOnce()) -> Result<InstanceLock, AcquireError> {
    let lock_path = data_dir.join(LOCK_FILE_NAME);
    let info_path = data_dir.join(INFO_FILE_NAME);
    match crate::fsutil::try_lock_file(&lock_path, true) {
        Ok(Some(file)) => {
            let pid = std::process::id();
            let stamp = advance_lock_stamp(&file);
            if stamp.is_none() {
                // Could not establish a fresh stamp on `kernel.lock`: remove any stale sidecar
                // best-effort and never write PID/port for this hold.
                let _ = fs::remove_file(&info_path);
            }
            let lock = InstanceLock { file, info_path, pid, stamp };
            before_write();
            if !fail_write {
                lock.write_info(None);
            }
            Ok(lock)
        }
        Ok(None) => {
            let holder = read_info(&lock_path, &info_path);
            Err(AcquireError::AlreadyRunning { data_dir: data_dir.to_path_buf(), holder })
        }
        Err(error) => Err(AcquireError::Io(error)),
    }
}

impl InstanceLock {
    /// Updates `<data_dir>/kernel.lock.json` with the bound HTTP port once listening, carrying the
    /// same lock modification-time stamp established when the lock was acquired.
    pub fn record_port(&self, port: u16) {
        if port == 0 {
            return;
        }
        self.write_info(Some(port));
    }

    fn write_info(&self, port: Option<u16>) {
        let Some(stamp) = self.stamp else { return };
        if fs::symlink_metadata(&self.info_path).is_ok_and(|meta| meta.file_type().is_symlink()) {
            return;
        }
        let record = InfoRecord { pid: self.pid, port, lock_mtime_secs: stamp.secs, lock_mtime_nanos: stamp.nanos };
        let Ok(bytes) = serde_json::to_vec(&record) else { return };
        let mut options = OpenOptions::new();
        options.write(true).create(true).truncate(true);
        crate::fsutil::owner_only_create(&mut options);
        if let Ok(mut file) = options.open(&self.info_path) {
            let _ = file.write_all(&bytes);
            let _ = file.flush();
        }
    }
}

impl Drop for InstanceLock {
    fn drop(&mut self) {
        // Remove the sidecar while still holding the exclusive OS lock so we never delete a
        // successor's freshly written sidecar. Best-effort; failure does not affect correctness.
        let _ = fs::remove_file(&self.info_path);
        // Explicit unlock matches `local::lock::FileLock`: closing alone may lag on Windows.
        let _ = self.file.unlock();
    }
}

fn stamp_from_system_time(time: SystemTime) -> Option<LockStamp> {
    let duration = time.duration_since(UNIX_EPOCH).ok()?;
    let nanos = duration.subsec_nanos();
    if nanos >= 1_000_000_000 {
        return None;
    }
    Some(LockStamp { secs: duration.as_secs(), nanos })
}

fn stamp_from_file(file: &File) -> Option<LockStamp> {
    stamp_from_system_time(file.metadata().ok()?.modified().ok()?)
}

fn stamp_from_path(path: &Path) -> Option<LockStamp> {
    stamp_from_system_time(fs::metadata(path).ok()?.modified().ok()?)
}

/// Advances the lock file's mtime via the held file handle so the filesystem-persisted value is
/// strictly greater than the previous mtime (even on coarse 1 s / 2 s filesystems or after a clock
/// step backward), guaranteeing no stale sidecar from any prior holder can ever match.
fn advance_lock_stamp(file: &File) -> Option<LockStamp> {
    let prev = stamp_from_file(file);
    let now = SystemTime::now();
    let Some(prev_stamp) = prev else {
        file.set_modified(now).ok()?;
        return stamp_from_file(file);
    };
    let prev_time = UNIX_EPOCH.checked_add(Duration::new(prev_stamp.secs, prev_stamp.nanos))?;
    let candidates =
        [(now > prev_time).then_some(now), prev_time.checked_add(Duration::from_secs(1)), prev_time.checked_add(Duration::from_secs(2))];
    for candidate in candidates.into_iter().flatten() {
        file.set_modified(candidate).ok()?;
        let actual = stamp_from_file(file)?;
        if actual > prev_stamp {
            return Some(actual);
        }
    }
    None
}

fn read_info(lock_path: &Path, info_path: &Path) -> HolderInfo {
    let Some(lock_stamp) = stamp_from_path(lock_path) else {
        return HolderInfo::default();
    };
    let Ok(meta) = fs::symlink_metadata(info_path) else {
        return HolderInfo::default();
    };
    if !meta.file_type().is_file() || meta.len() > MAX_INFO_FILE_BYTES {
        return HolderInfo::default();
    }
    let Ok(file) = File::open(info_path) else {
        return HolderInfo::default();
    };
    let mut bytes = Vec::with_capacity((meta.len() as usize).min(MAX_INFO_FILE_BYTES as usize));
    if file.take(MAX_INFO_FILE_BYTES + 1).read_to_end(&mut bytes).is_err() {
        return HolderInfo::default();
    }
    if bytes.len() as u64 > MAX_INFO_FILE_BYTES {
        return HolderInfo::default();
    }
    let Ok(record) = serde_json::from_slice::<InfoRecord>(&bytes) else {
        return HolderInfo::default();
    };
    if record.pid == 0 || record.port == Some(0) || record.lock_mtime_nanos >= 1_000_000_000 {
        return HolderInfo::default();
    }
    if record.lock_mtime_secs != lock_stamp.secs || record.lock_mtime_nanos != lock_stamp.nanos {
        return HolderInfo::default();
    }
    HolderInfo { pid: Some(record.pid), port: record.port }
}

/// Formats the human-readable refusal message. Includes holder PID / port only when actually read.
pub fn already_running_message(data_dir: &Path, holder: &HolderInfo) -> String {
    let mut details = format!("数据目录：{}", data_dir.display());
    if let Some(pid) = holder.pid {
        details.push_str(&format!("，进程号：{pid}"));
    }
    if let Some(port) = holder.port {
        details.push_str(&format!("，端口：{port}"));
    }
    format!("{ALREADY_RUNNING_PREFIX}（{details}），这一个没有启动")
}

#[cfg(test)]
mod tests {
    use std::io::{BufRead, BufReader};
    use std::process::{Command, Stdio};

    use super::*;
    use crate::util::test_dir;

    const HOLDER_ENV: &str = "AF_TEST_INSTANCE_LOCK_HOLDER";

    #[test]
    fn acquires_rejects_second_reports_pid_and_port_and_releases_on_drop() {
        let data = test_dir("instance-lock-basic");
        let first = acquire(&data).expect("first acquire succeeds");
        first.record_port(43210);

        match acquire(&data) {
            Err(AcquireError::AlreadyRunning { data_dir, holder }) => {
                assert_eq!(data_dir.as_path(), &*data);
                assert_eq!(holder.pid, Some(std::process::id()));
                assert_eq!(holder.port, Some(43210));
                let msg = already_running_message(&data_dir, &holder);
                assert!(msg.contains(ALREADY_RUNNING_PREFIX), "{msg}");
                assert!(msg.contains(&format!("进程号：{}", std::process::id())), "{msg}");
                assert!(msg.contains("端口：43210"), "{msg}");
                assert!(msg.ends_with("），这一个没有启动"), "{msg}");
            }
            other => panic!("expected AlreadyRunning, got {other:?}"),
        }
        // Rejecting the second acquire must not create history.db.
        assert!(!data.join("history.db").exists(), "history.db must not be created when lock fails");

        drop(first);
        // The lock file stays on disk, yet acquiring again succeeds because the OS lock is released.
        assert!(data.join(LOCK_FILE_NAME).exists());
        let second = acquire(&data).expect("acquire succeeds after drop even though lock file remains");
        drop(second);
    }

    #[test]
    fn stale_lock_file_without_holder_does_not_block_and_unreadable_info_is_never_fabricated() {
        let data = test_dir("instance-lock-stale");
        // Pre-existing lock file with no OS lock must not block.
        fs::write(data.join(LOCK_FILE_NAME), b"").unwrap();
        let held = acquire(&data).expect("stale lock file without OS lock must not block");

        // Corrupt info file: second acquire must still reject and must not invent pid/port.
        fs::write(data.join(INFO_FILE_NAME), b"not-json").unwrap();
        match acquire(&data) {
            Err(AcquireError::AlreadyRunning { data_dir, holder }) => {
                assert_eq!(holder, HolderInfo::default());
                let msg = already_running_message(&data_dir, &holder);
                assert!(!msg.contains("进程号"), "must not fabricate pid: {msg}");
                assert!(!msg.contains("端口"), "must not fabricate port: {msg}");
                assert!(msg.contains(ALREADY_RUNNING_PREFIX), "{msg}");
            }
            other => panic!("expected AlreadyRunning, got {other:?}"),
        }
        drop(held);
    }

    /// Helper subprocess for `killed_holder_releases_os_lock_immediately`.
    #[test]
    fn holder_subprocess() {
        let Some(data) = std::env::var_os(HOLDER_ENV) else { return };
        let lock = acquire(Path::new(&data)).expect("holder acquires lock");
        lock.record_port(51234);
        println!("\nLOCK_HELD");
        loop {
            std::thread::park();
        }
    }

    #[test]
    fn killed_holder_releases_os_lock_immediately() {
        let data = test_dir("instance-lock-killed");
        let mut cmd = Command::new(std::env::current_exe().unwrap());
        cmd.args(["--exact", "instance_lock::tests::holder_subprocess", "--nocapture"])
            .env(HOLDER_ENV, &*data)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x0800_0000);
        }
        let mut child = cmd.spawn().unwrap();
        let held = BufReader::new(child.stdout.take().unwrap()).lines().map_while(Result::ok).any(|l| l == "LOCK_HELD");
        assert!(held, "subprocess did not acquire lock");

        // While holder is alive, acquire must fail immediately with holder's pid and port.
        match acquire(&data) {
            Err(AcquireError::AlreadyRunning { holder, .. }) => {
                assert_eq!(holder.pid, Some(child.id()));
                assert_eq!(holder.port, Some(51234));
            }
            other => panic!("expected AlreadyRunning while child lives, got {other:?}"),
        }
        assert!(!data.join("history.db").exists());

        child.kill().unwrap();
        child.wait().unwrap();

        // After SIGKILL / TerminateProcess, the OS releases the lock synchronously.
        let next = acquire(&data).expect("lock must be released immediately after holder is killed");
        drop(next);
    }

    #[test]
    fn stale_info_ignored_when_new_holder_cannot_write_sidecar() {
        let data = test_dir("instance-lock-write-fail");
        // Simulate a previous holder that left kernel.lock.json behind (e.g. after SIGKILL).
        let prev = acquire(&data).expect("prev acquire succeeds");
        prev.record_port(41111);
        let stale_bytes = fs::read(data.join(INFO_FILE_NAME)).expect("prev wrote sidecar");
        drop(prev);
        fs::write(data.join(INFO_FILE_NAME), &stale_bytes).expect("restore stale sidecar");

        // New holder acquires lock, but writing the sidecar fails.
        let held = acquire_inner(&data, true, || {}).expect("new holder acquires lock");

        match acquire(&data) {
            Err(AcquireError::AlreadyRunning { data_dir, holder }) => {
                assert_eq!(holder.pid, None, "must not report stale pid when write failed");
                assert_eq!(holder.port, None, "must not report stale port when write failed");
                let msg = already_running_message(&data_dir, &holder);
                assert!(!msg.contains("进程号"), "must not mention pid: {msg}");
                assert!(!msg.contains("端口"), "must not mention port: {msg}");
                assert!(msg.contains(ALREADY_RUNNING_PREFIX), "{msg}");
            }
            other => panic!("expected AlreadyRunning, got {other:?}"),
        }
        drop(held);
    }

    #[test]
    fn stale_info_ignored_between_lock_acquire_and_sidecar_write() {
        let data = test_dir("instance-lock-mid-write");
        let prev = acquire(&data).expect("prev acquire succeeds");
        prev.record_port(42222);
        let stale_bytes = fs::read(data.join(INFO_FILE_NAME)).expect("prev wrote sidecar");
        drop(prev);
        fs::write(data.join(INFO_FILE_NAME), &stale_bytes).expect("restore stale sidecar");

        let mut saw_rejection_in_window = false;
        let held = acquire_inner(&data, false, || {
            // New holder holds the OS lock now, but has not written kernel.lock.json yet.
            match acquire(&data) {
                Err(AcquireError::AlreadyRunning { data_dir, holder }) => {
                    assert_eq!(holder.pid, None, "must not report stale pid before write completes");
                    assert_eq!(holder.port, None, "must not report stale port before write completes");
                    let msg = already_running_message(&data_dir, &holder);
                    assert!(!msg.contains("进程号"), "must not mention pid: {msg}");
                    assert!(!msg.contains("端口"), "must not mention port: {msg}");
                    saw_rejection_in_window = true;
                }
                other => panic!("expected AlreadyRunning in window, got {other:?}"),
            }
        })
        .expect("new holder acquires lock");
        assert!(saw_rejection_in_window);

        // Once acquire finishes writing, a subsequent contender sees the current holder's PID.
        match acquire(&data) {
            Err(AcquireError::AlreadyRunning { holder, .. }) => {
                assert_eq!(holder.pid, Some(std::process::id()));
                assert_eq!(holder.port, None);
            }
            other => panic!("expected AlreadyRunning after write, got {other:?}"),
        }
        drop(held);
    }

    #[test]
    fn normal_drop_removes_sidecar_but_keeps_lock_file() {
        let data = test_dir("instance-lock-drop-clean");
        let first = acquire(&data).expect("first acquire succeeds");
        assert!(data.join(LOCK_FILE_NAME).exists());
        assert!(data.join(INFO_FILE_NAME).exists());
        drop(first);

        assert!(!data.join(INFO_FILE_NAME).exists(), "normal exit must remove kernel.lock.json");
        assert!(data.join(LOCK_FILE_NAME).exists(), "kernel.lock must remain on disk");
        let second = acquire(&data).expect("re-acquiring after drop succeeds");
        drop(second);
    }

    #[test]
    fn stamp_comparison_is_exact_not_approximate() {
        let data = test_dir("instance-lock-exact-stamp");
        let held = acquire(&data).expect("acquire succeeds");
        held.record_port(43210);

        let info_path = data.join(INFO_FILE_NAME);
        let mut val: serde_json::Value = serde_json::from_slice(&fs::read(&info_path).unwrap()).unwrap();
        let nanos = val["lockMtimeNanos"].as_u64().expect("sidecar must carry lockMtimeNanos");
        let tweaked = if nanos == 0 { 1 } else { nanos - 1 };
        val["lockMtimeNanos"] = serde_json::Value::from(tweaked);
        fs::write(&info_path, serde_json::to_vec(&val).unwrap()).unwrap();

        match acquire(&data) {
            Err(AcquireError::AlreadyRunning { holder, .. }) => {
                assert_eq!(holder, HolderInfo::default(), "1ns stamp difference must be rejected");
            }
            other => panic!("expected AlreadyRunning, got {other:?}"),
        }
        drop(held);
    }

    #[test]
    fn bad_sidecar_contents_treated_as_no_info() {
        let data = test_dir("instance-lock-bad-sidecar");
        let held = acquire(&data).expect("acquire succeeds");
        held.record_port(43210);
        let valid_bytes = fs::read(data.join(INFO_FILE_NAME)).expect("sidecar written");
        let info_path = data.join(INFO_FILE_NAME);

        let assert_no_info = |label: &str| match acquire(&data) {
            Err(AcquireError::AlreadyRunning { data_dir, holder }) => {
                assert_eq!(holder, HolderInfo::default(), "{label}: expected empty HolderInfo, got {holder:?}");
                let msg = already_running_message(&data_dir, &holder);
                assert!(!msg.contains("进程号"), "{label}: {msg}");
                assert!(!msg.contains("端口"), "{label}: {msg}");
            }
            other => panic!("{label}: expected AlreadyRunning, got {other:?}"),
        };

        // 1. Empty file
        fs::write(&info_path, b"").unwrap();
        assert_no_info("empty");

        // 2. Garbage bytes
        fs::write(&info_path, b"\x00\xffnot-json{{{{").unwrap();
        assert_no_info("garbage");

        // 3. Oversized file (valid JSON padded with spaces past size cap)
        let mut oversized = vec![b' '; 8192];
        oversized.extend_from_slice(&valid_bytes);
        fs::write(&info_path, &oversized).unwrap();
        assert_no_info("oversized-valid-json");

        // 4. Out-of-range numbers (pid > u32::MAX, pid = 0, port > u16::MAX, port = 0, negative, nanos >= 1e9)
        for (label, json) in [
            ("pid-overflow", r#"{"pid":4294967296,"port":8080,"lockMtimeSecs":1,"lockMtimeNanos":0}"#),
            ("pid-zero", r#"{"pid":0,"port":8080,"lockMtimeSecs":1,"lockMtimeNanos":0}"#),
            ("pid-negative", r#"{"pid":-1,"port":8080,"lockMtimeSecs":1,"lockMtimeNanos":0}"#),
            ("port-overflow", r#"{"pid":1234,"port":70000,"lockMtimeSecs":1,"lockMtimeNanos":0}"#),
            ("port-zero", r#"{"pid":1234,"port":0,"lockMtimeSecs":1,"lockMtimeNanos":0}"#),
            ("nanos-overflow", r#"{"pid":1234,"port":8080,"lockMtimeSecs":1,"lockMtimeNanos":1000000000}"#),
        ] {
            fs::write(&info_path, json).unwrap();
            assert_no_info(label);
        }

        // 5. Directory at sidecar path
        fs::remove_file(&info_path).unwrap();
        fs::create_dir(&info_path).unwrap();
        assert_no_info("directory");
        fs::remove_dir(&info_path).unwrap();

        drop(held);
    }

    #[test]
    fn monotonic_stamp_advances_past_coarse_or_future_mtime() {
        let data = test_dir("instance-lock-monotonic");
        let first = acquire(&data).expect("first acquire succeeds");
        let first_stamp = first.stamp.expect("first stamp established");
        let stale_bytes = fs::read(data.join(INFO_FILE_NAME)).unwrap();
        drop(first);

        // Simulate a stale sidecar from a killed holder whose lock file mtime is in the future
        // (same effect as clock step backward or a 1s/2s coarse filesystem truncating `now`).
        let future_time = UNIX_EPOCH + Duration::new(first_stamp.secs + 10, first_stamp.nanos);
        let lock_file = OpenOptions::new().write(true).open(data.join(LOCK_FILE_NAME)).unwrap();
        lock_file.set_modified(future_time).unwrap();
        let future_actual = stamp_from_file(&lock_file).unwrap();
        drop(lock_file);

        let mut stale_val: serde_json::Value = serde_json::from_slice(&stale_bytes).unwrap();
        stale_val["lockMtimeSecs"] = serde_json::Value::from(future_actual.secs);
        stale_val["lockMtimeNanos"] = serde_json::Value::from(future_actual.nanos);
        fs::write(data.join(INFO_FILE_NAME), serde_json::to_vec(&stale_val).unwrap()).unwrap();

        // New holder acquires lock but fails to write sidecar: its mtime must still strictly advance
        // past `future_actual` so the stale sidecar is rejected.
        let second = acquire_inner(&data, true, || {}).expect("second acquire succeeds");
        let second_stamp = second.stamp.expect("second stamp established");
        assert!(second_stamp > future_actual, "stamp must advance strictly: {second_stamp:?} > {future_actual:?}");

        match acquire(&data) {
            Err(AcquireError::AlreadyRunning { holder, .. }) => {
                assert_eq!(holder, HolderInfo::default(), "stale future-stamped sidecar must be rejected");
            }
            other => panic!("expected AlreadyRunning, got {other:?}"),
        }
        drop(second);
    }

    #[test]
    fn locked_file_metadata_is_readable_across_processes_while_held() {
        let data = test_dir("instance-lock-cross-proc-meta");
        let mut cmd = Command::new(std::env::current_exe().unwrap());
        cmd.args(["--exact", "instance_lock::tests::holder_subprocess", "--nocapture"])
            .env(HOLDER_ENV, &*data)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x0800_0000);
        }
        let mut child = cmd.spawn().unwrap();
        let held = BufReader::new(child.stdout.take().unwrap()).lines().map_while(Result::ok).any(|l| l == "LOCK_HELD");
        assert!(held, "subprocess did not acquire lock");

        // On Windows, mandatory LockFileEx blocks reading bytes of `kernel.lock`, but reading its
        // metadata (`fs::metadata(lock_path).modified()`) must succeed and match the sidecar stamp.
        let lock_stamp = stamp_from_path(&data.join(LOCK_FILE_NAME)).expect("metadata().modified() on locked kernel.lock must succeed");
        let sidecar: InfoRecord = serde_json::from_slice(&fs::read(data.join(INFO_FILE_NAME)).unwrap()).unwrap();
        assert_eq!(lock_stamp.secs, sidecar.lock_mtime_secs);
        assert_eq!(lock_stamp.nanos, sidecar.lock_mtime_nanos);

        match acquire(&data) {
            Err(AcquireError::AlreadyRunning { holder, .. }) => {
                assert_eq!(holder.pid, Some(child.id()));
                assert_eq!(holder.port, Some(51234));
            }
            other => panic!("expected AlreadyRunning while child lives, got {other:?}"),
        }

        child.kill().unwrap();
        child.wait().unwrap();
    }

    #[test]
    fn main_acquires_instance_lock_before_opening_db_and_holds_it_past_shutdown() {
        let main_src = include_str!("main.rs");
        let acquire_pos = main_src.find("instance_lock::acquire(&data_dir)").expect("main.rs must call instance_lock::acquire");
        let open_db_pos = main_src.find("db::open_database").expect("main.rs must call db::open_database");
        let bind_pos = main_src.find("TcpListener::bind").expect("main.rs must call TcpListener::bind");
        let late_pos = main_src.find("orchestrator::late::at_start").expect("main.rs must call late::at_start");
        let shutdown_pos = main_src.find("runtime.shutdown_timeout").expect("main.rs must call runtime.shutdown_timeout");
        let drop_pos = main_src.find("drop(instance_lock)").expect("main.rs must hold instance_lock until shutdown completes");

        assert!(acquire_pos < open_db_pos, "instance_lock::acquire must happen before db::open_database");
        assert!(acquire_pos < bind_pos, "instance_lock::acquire must happen before TcpListener::bind");
        assert!(acquire_pos < late_pos, "instance_lock::acquire must happen before startup recovery");
        assert!(shutdown_pos < drop_pos, "instance_lock must stay alive until after runtime.shutdown_timeout");
    }
}
