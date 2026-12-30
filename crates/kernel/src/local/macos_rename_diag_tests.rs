//! macOS-only diagnostic test for the APFS/VFS namecache aliasing hypothesis.
//!
//! Uses only `std::fs` (no product code) to stress repeated `write tmp -> rename(tmp, target)`
//! alongside concurrent `symlink_metadata` / `File::open` lookups on `tmp`, plus a control
//! shape that uses a unique temporary filename per write.
//!
//! Each shape is bounded by both an iteration cap and a wall-clock deadline (total <= 48s,
//! strictly under 60s) with no `thread::sleep` and no retries.

use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, Instant, UNIX_EPOCH};

const TARGET_NAME: &str = "journal.json";
const FIXED_TMP_NAME: &str = "journal.json.tmp";

/// Per-shape iteration cap and wall-clock budget (4 shapes * 12s = 48s max, well under 60s).
const MAX_ROUNDS_PER_SHAPE: u64 = 20_000;
const SHAPE_BUDGET: Duration = Duration::from_secs(12);
const DEADLINE_CHECK_STRIDE: u64 = 64;

fn meta_summary(path: &Path) -> String {
    match fs::symlink_metadata(path) {
        Err(e) => format!("err({e} kind={:?} raw={:?})", e.kind(), e.raw_os_error()),
        Ok(meta) => {
            let kind = if meta.file_type().is_symlink() {
                "link"
            } else if meta.is_dir() {
                "dir"
            } else if meta.is_file() {
                "file"
            } else {
                "other"
            };
            let mtime = match meta.modified() {
                Ok(t) => match t.duration_since(UNIX_EPOCH) {
                    Ok(d) => format!("{}.{:09}", d.as_secs(), d.subsec_nanos()),
                    Err(e) => format!("-{}.{:09}", e.duration().as_secs(), e.duration().subsec_nanos()),
                },
                Err(e) => format!("err({e})"),
            };
            format!("{kind} size={} ino={} nlink={} mtime={mtime}", meta.len(), meta.ino(), meta.nlink())
        }
    }
}

fn dir_entries(dir: &Path) -> Result<Vec<String>, String> {
    let rd = fs::read_dir(dir).map_err(|e| format!("read_dir err({e} kind={:?} raw={:?})", e.kind(), e.raw_os_error()))?;
    let mut names = Vec::new();
    for entry in rd {
        match entry {
            Ok(e) => names.push(e.file_name().to_string_lossy().into_owned()),
            Err(e) => names.push(format!("<err:{e}>")),
        }
    }
    names.sort();
    Ok(names)
}

fn format_scene(shape: &str, round: u64, reason: &str, dir: &Path, target: &Path, tmp: &Path) -> String {
    let entries = match dir_entries(dir) {
        Ok(list) => format!("[{}]", list.join(", ")),
        Err(e) => e,
    };
    let canon = match fs::canonicalize(dir) {
        Ok(real) => format!("{} (same={})", real.display(), real == dir),
        Err(e) => format!("err({e})"),
    };
    format!(
        "macos rename diag hit: shape={shape} round={round} reason={reason}\n\
         \x20 dir: {} -> {}\n\
         \x20 canonicalize: {canon}\n\
         \x20 entries: {entries}\n\
         \x20 target ({}): {}\n\
         \x20 tmp ({}): {}",
        dir.display(),
        meta_summary(dir),
        target.file_name().and_then(|n| n.to_str()).unwrap_or("?"),
        meta_summary(target),
        tmp.file_name().and_then(|n| n.to_str()).unwrap_or("?"),
        meta_summary(tmp),
    )
}

/// Checks whether `tmp` resolves to the same inode as `target` while `tmp` is absent from `read_dir(dir)`.
fn check_aliasing_anomaly(shape: &str, round: u64, phase: &str, dir: &Path, target: &Path, tmp: &Path) -> Result<(), String> {
    let Ok(tmp_meta) = fs::symlink_metadata(tmp) else {
        return Ok(());
    };
    let Ok(target_meta) = fs::symlink_metadata(target) else {
        return Ok(());
    };
    if tmp_meta.ino() == target_meta.ino() {
        let tmp_name = tmp.file_name().and_then(|n| n.to_str()).unwrap_or("");
        let listed = dir_entries(dir).map(|names| names.iter().any(|n| n == tmp_name)).unwrap_or(false);
        if !listed || tmp_meta.nlink() == 1 {
            return Err(format_scene(
                shape,
                round,
                &format!("{phase}: tmp and target share ino={} (nlink={}, tmp_in_readdir={listed})", tmp_meta.ino(), tmp_meta.nlink()),
                dir,
                target,
                tmp,
            ));
        }
    }
    Ok(())
}

/// Writes `tmp` with the exact flags used for atomic replacement (`O_WRONLY|O_CREAT|O_TRUNC`, mode 0600),
/// checks for pre-rename aliasing, renames `tmp -> target`, and checks for post-rename aliasing.
fn write_and_rename_fixed(shape: &str, round: u64, dir: &Path, target: &Path, tmp: &Path) -> Result<(), String> {
    let payload = format!("{{\"shape\":\"{shape}\",\"round\":{round}}}\n");
    {
        let mut f = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(tmp)
            .map_err(|e| format_scene(shape, round, &format!("open tmp failed: {e}"), dir, target, tmp))?;
        f.write_all(payload.as_bytes()).map_err(|e| format_scene(shape, round, &format!("write tmp failed: {e}"), dir, target, tmp))?;
    }
    check_aliasing_anomaly(shape, round, "after-open-before-rename", dir, target, tmp)?;
    if let Err(e) = fs::rename(tmp, target) {
        return Err(format_scene(
            shape,
            round,
            &format!("rename failed: {e} (kind={:?}, raw={:?})", e.kind(), e.raw_os_error()),
            dir,
            target,
            tmp,
        ));
    }
    check_aliasing_anomaly(shape, round, "after-rename", dir, target, tmp)?;
    Ok(())
}

/// Control variant: creates a unique temporary filename per round (`create_new(true)`), writes, renames, and checks.
fn write_and_rename_unique(shape: &str, round: u64, dir: &Path, target: &Path, tmp: &Path) -> Result<(), String> {
    let payload = format!("{{\"shape\":\"{shape}\",\"round\":{round}}}\n");
    {
        let mut f = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(tmp)
            .map_err(|e| format_scene(shape, round, &format!("create_new tmp failed: {e}"), dir, target, tmp))?;
        f.write_all(payload.as_bytes())
            .map_err(|e| format_scene(shape, round, &format!("write unique tmp failed: {e}"), dir, target, tmp))?;
    }
    check_aliasing_anomaly(shape, round, "unique-after-open-before-rename", dir, target, tmp)?;
    if let Err(e) = fs::rename(tmp, target) {
        return Err(format_scene(
            shape,
            round,
            &format!("unique rename failed: {e} (kind={:?}, raw={:?})", e.kind(), e.raw_os_error()),
            dir,
            target,
            tmp,
        ));
    }
    check_aliasing_anomaly(shape, round, "unique-after-rename", dir, target, tmp)?;
    Ok(())
}

fn spawn_fixed_lookup_readers(tmp: &Path, count: usize, stop: &Arc<AtomicBool>) -> Vec<thread::JoinHandle<u64>> {
    (0..count)
        .map(|_| {
            let tmp = tmp.to_path_buf();
            let stop = Arc::clone(stop);
            thread::spawn(move || {
                let mut lookups = 0u64;
                while !stop.load(Ordering::Relaxed) {
                    let _ = fs::symlink_metadata(&tmp);
                    let _ = File::open(&tmp);
                    lookups += 1;
                }
                lookups
            })
        })
        .collect()
}

/// Shape 1: Single writer reusing fixed `journal.json.tmp` -> `journal.json` with 3 concurrent lookup threads.
fn run_shape_fixed_concurrent_lookup(root: &Path) -> Result<(u64, Duration), String> {
    let shape = "fixed_tmp_concurrent_lookup";
    let dir = root.join("shape1");
    fs::create_dir_all(&dir).map_err(|e| format!("{shape}: create_dir_all: {e}"))?;
    let target = dir.join(TARGET_NAME);
    let tmp = dir.join(FIXED_TMP_NAME);
    fs::write(&target, b"{\"init\":true}\n").map_err(|e| format!("{shape}: init write: {e}"))?;

    let stop = Arc::new(AtomicBool::new(false));
    let readers = spawn_fixed_lookup_readers(&tmp, 3, &stop);

    let start = Instant::now();
    let deadline = start + SHAPE_BUDGET;
    let mut rounds = 0u64;
    let mut outcome = Ok(());
    for round in 0..MAX_ROUNDS_PER_SHAPE {
        if round % DEADLINE_CHECK_STRIDE == 0 && Instant::now() >= deadline {
            break;
        }
        if let Err(msg) = write_and_rename_fixed(shape, round, &dir, &target, &tmp) {
            outcome = Err(msg);
            break;
        }
        rounds = round + 1;
    }

    stop.store(true, Ordering::Relaxed);
    for h in readers {
        let _ = h.join();
    }
    outcome.map(|()| (rounds, start.elapsed()))
}

/// Shape 2: Mirrors `small_model_tests` bench reuse — periodic `journal/wb <-> history/wb` directory
/// rename bounce + in-place `fs::write(&target, ...)` combined with fixed-tmp `rename` and concurrent lookups.
fn run_shape_dir_bounce_concurrent_lookup(root: &Path) -> Result<(u64, Duration), String> {
    let shape = "fixed_tmp_dir_bounce_concurrent_lookup";
    let journal_parent = root.join("shape2/journal");
    let history_parent = root.join("shape2/history");
    let dir = journal_parent.join("wb-diag");
    let history_dir = history_parent.join("wb-diag");
    fs::create_dir_all(&dir).map_err(|e| format!("{shape}: create_dir_all journal: {e}"))?;
    fs::create_dir_all(&history_parent).map_err(|e| format!("{shape}: create_dir_all history: {e}"))?;
    let target = dir.join(TARGET_NAME);
    let tmp = dir.join(FIXED_TMP_NAME);
    fs::write(&target, b"{\"init\":true}\n").map_err(|e| format!("{shape}: init write: {e}"))?;

    let stop = Arc::new(AtomicBool::new(false));
    let readers = spawn_fixed_lookup_readers(&tmp, 2, &stop);

    let start = Instant::now();
    let deadline = start + SHAPE_BUDGET;
    let mut rounds = 0u64;
    let mut outcome = Ok(());
    for round in 0..MAX_ROUNDS_PER_SHAPE {
        if round % DEADLINE_CHECK_STRIDE == 0 && Instant::now() >= deadline {
            break;
        }
        if round > 0 && round % 4 == 0 {
            if let Err(e) = fs::rename(&dir, &history_dir) {
                outcome = Err(format_scene(shape, round, &format!("bounce to history failed: {e}"), &dir, &target, &tmp));
                break;
            }
            if let Err(e) = fs::rename(&history_dir, &dir) {
                outcome = Err(format_scene(shape, round, &format!("bounce to journal failed: {e}"), &dir, &target, &tmp));
                break;
            }
            if let Err(e) = fs::write(&target, format!("{{\"setup\":{round}}}\n")) {
                outcome = Err(format_scene(shape, round, &format!("setup fs::write failed: {e}"), &dir, &target, &tmp));
                break;
            }
        }
        if let Err(msg) = write_and_rename_fixed(shape, round, &dir, &target, &tmp) {
            outcome = Err(msg);
            break;
        }
        rounds = round + 1;
    }

    stop.store(true, Ordering::Relaxed);
    for h in readers {
        let _ = h.join();
    }
    outcome.map(|()| (rounds, start.elapsed()))
}

/// Shape 3: 4 independent directories running in parallel, each with a fixed-tmp writer and concurrent reader.
fn run_shape_multi_dir_parallel(root: &Path) -> Result<(u64, Duration), String> {
    let shape = "multi_dir_fixed_tmp_stress";
    let start = Instant::now();
    let deadline = start + SHAPE_BUDGET;
    let stop = Arc::new(AtomicBool::new(false));
    let mut handles = Vec::new();

    for idx in 0..4usize {
        let dir = root.join(format!("shape3/dir-{idx}"));
        fs::create_dir_all(&dir).map_err(|e| format!("{shape}: create_dir_all {idx}: {e}"))?;
        fs::write(dir.join(TARGET_NAME), b"{\"init\":true}\n").map_err(|e| format!("{shape}: init write {idx}: {e}"))?;
        let stop_w = Arc::clone(&stop);
        let handle = thread::spawn(move || -> Result<u64, String> {
            let target = dir.join(TARGET_NAME);
            let tmp = dir.join(FIXED_TMP_NAME);
            let reader_stop = Arc::new(AtomicBool::new(false));
            let readers = spawn_fixed_lookup_readers(&tmp, 1, &reader_stop);
            let tag = format!("{shape}[{idx}]");
            let mut rounds = 0u64;
            let mut res = Ok(());
            for round in 0..MAX_ROUNDS_PER_SHAPE {
                if stop_w.load(Ordering::Relaxed) || (round % DEADLINE_CHECK_STRIDE == 0 && Instant::now() >= deadline) {
                    break;
                }
                if let Err(msg) = write_and_rename_fixed(&tag, round, &dir, &target, &tmp) {
                    stop_w.store(true, Ordering::Relaxed);
                    res = Err(msg);
                    break;
                }
                rounds = round + 1;
            }
            reader_stop.store(true, Ordering::Relaxed);
            for r in readers {
                let _ = r.join();
            }
            res.map(|()| rounds)
        });
        handles.push(handle);
    }

    let mut total_rounds = 0u64;
    let mut first_err: Option<String> = None;
    for h in handles {
        match h.join() {
            Ok(Ok(n)) => total_rounds += n,
            Ok(Err(e)) => {
                if first_err.is_none() {
                    first_err = Some(e);
                }
            }
            Err(_) => {
                if first_err.is_none() {
                    first_err = Some(format!("{shape}: worker thread panicked"));
                }
            }
        }
    }
    match first_err {
        Some(e) => Err(e),
        None => Ok((total_rounds, start.elapsed())),
    }
}

/// Control shape: same concurrency as Shape 1, but each write uses a unique temporary filename.
fn run_control_unique_tmp(root: &Path) -> Result<(u64, Duration), String> {
    let shape = "control_unique_tmp_concurrent_lookup";
    let dir = root.join("control");
    fs::create_dir_all(&dir).map_err(|e| format!("{shape}: create_dir_all: {e}"))?;
    let target = dir.join(TARGET_NAME);
    fs::write(&target, b"{\"init\":true}\n").map_err(|e| format!("{shape}: init write: {e}"))?;

    let stop = Arc::new(AtomicBool::new(false));
    let current_seq = Arc::new(AtomicU64::new(0));
    let readers: Vec<thread::JoinHandle<u64>> = (0..3)
        .map(|_| {
            let dir = dir.clone();
            let stop = Arc::clone(&stop);
            let seq = Arc::clone(&current_seq);
            thread::spawn(move || {
                let mut lookups = 0u64;
                while !stop.load(Ordering::Relaxed) {
                    let s = seq.load(Ordering::Relaxed);
                    let path: PathBuf = dir.join(format!("journal.json.{s}.tmp"));
                    let _ = fs::symlink_metadata(&path);
                    let _ = File::open(&path);
                    lookups += 1;
                }
                lookups
            })
        })
        .collect();

    let start = Instant::now();
    let deadline = start + SHAPE_BUDGET;
    let mut rounds = 0u64;
    let mut outcome = Ok(());
    for round in 0..MAX_ROUNDS_PER_SHAPE {
        if round % DEADLINE_CHECK_STRIDE == 0 && Instant::now() >= deadline {
            break;
        }
        current_seq.store(round, Ordering::Relaxed);
        let tmp = dir.join(format!("journal.json.{round}.tmp"));
        if let Err(msg) = write_and_rename_unique(shape, round, &dir, &target, &tmp) {
            outcome = Err(msg);
            break;
        }
        rounds = round + 1;
    }

    stop.store(true, Ordering::Relaxed);
    for h in readers {
        let _ = h.join();
    }
    outcome.map(|()| (rounds, start.elapsed()))
}

#[test]
fn macos_rename_aliasing_diagnostic() {
    let root = crate::util::test_dir("macos-rename-diag");
    let mut hits = Vec::new();

    for (name, res) in [
        ("fixed_tmp_concurrent_lookup", run_shape_fixed_concurrent_lookup(&root)),
        ("fixed_tmp_dir_bounce_concurrent_lookup", run_shape_dir_bounce_concurrent_lookup(&root)),
        ("multi_dir_fixed_tmp_stress", run_shape_multi_dir_parallel(&root)),
        ("control_unique_tmp_concurrent_lookup", run_control_unique_tmp(&root)),
    ] {
        match res {
            Ok((rounds, elapsed)) => {
                println!("macos_rename_diag: {name} completed {rounds} rounds in {:.2}s with no hit", elapsed.as_secs_f64());
            }
            Err(scene) => {
                println!("{scene}");
                hits.push(scene);
            }
        }
    }

    assert!(hits.is_empty(), "macos rename aliasing diagnostic reproduced {} failure(s):\n\n{}", hits.len(), hits.join("\n\n"));
}
