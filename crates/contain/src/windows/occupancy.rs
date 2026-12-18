//! The folder-in-use probe of design 2.1 and 3.4: rename the folder to a sibling name and straight
//! back. Windows refuses the rename while some process has the folder, or a folder below it, as
//! its current directory, and while a file inside is open without `FILE_SHARE_DELETE` (K1v V3,
//! `tests/windows_cwd_lock.rs`). The probe cannot tell who: no process id comes out of it.
//!
//! What it guarantees: a process whose current directory is inside the folder is found. Open
//! files are best effort (one opened with `FILE_SHARE_DELETE` is not seen). Callers must probe
//! before deleting, not rely on a failed delete (design 3.4: a recursive delete may remove part of
//! the tree before it hits the occupied folder).
//!
//! The probe moves the folder for a moment: a process that opens a path inside it during that
//! moment fails to find it. Only probe folders the kernel itself manages.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::thread;
use std::time::Duration;

use crate::common::DirUse;

/// "In use", without process ids: the probe cannot name the holder.
fn in_use() -> DirUse {
    DirUse::InUse { pids: Vec::new() }
}

/// How many times, 50 ms apart, the rename back is tried before giving up.
const RESTORE_TRIES: u32 = 100;

/// Probes `dir` (see the module notes). Any refusal of the first rename counts as "in use",
/// because an unknown state must keep the folder (design 3.4: "查不出来就继续隔离").
///
/// `Err` only when the folder was moved away and could not be moved back within about 5 s; the
/// error names the place it was left at, which the caller must report.
pub fn probe_folder(dir: &Path) -> io::Result<DirUse> {
    match fs::symlink_metadata(dir) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(DirUse::Missing(dir.to_path_buf())),
        Err(_) => return Ok(in_use()),
        Ok(_) => {}
    }
    let aside = aside_name(dir)?;
    if let Err(e) = fs::rename(dir, &aside) {
        return Ok(if e.kind() == io::ErrorKind::NotFound { DirUse::Missing(dir.to_path_buf()) } else { in_use() });
    }
    let mut last = None;
    for _ in 0..RESTORE_TRIES {
        match fs::rename(&aside, dir) {
            Ok(()) => return Ok(DirUse::Idle),
            Err(e) => last = Some(e),
        }
        thread::sleep(Duration::from_millis(50));
    }
    let cause = last.map_or_else(String::new, |e| e.to_string());
    Err(io::Error::other(format!("probe moved {} to {} and could not move it back: {cause}", dir.display(), aside.display())))
}

/// A sibling name that no other probe (in this or another process) uses at the same time.
fn aside_name(dir: &Path) -> io::Result<PathBuf> {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let name = dir.file_name().ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "the folder has no name"))?;
    let mut aside = name.to_os_string();
    aside.push(format!(".af-probe-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
    Ok(dir.with_file_name(aside))
}
