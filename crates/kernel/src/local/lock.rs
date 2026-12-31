//! Locks that hold between processes: the kernel and every `--mcp-stdio` process work on the same
//! data folder. A lock is an operating system lock on an empty file in `<data>/local-locks`
//! (`std::fs::File::try_lock`), so the system gives it back when its process ends, however it
//! ends; a file left behind by a killed process locks nothing.
//!
//! Four kinds: `<project>.lock`, held by whoever changes a project's internal copy or starts a run on
//! it (`work::Turn`), and `<project>.run-<hash of the run id>.lock`, held by the process a run works
//! in until the run has reported (`RunCtl`); `<project>.reading.lock`, shared by everyone who reads in the copy
//! (`work::Reading`) and held alone by whoever deletes it; and `index-<hash of the folder>.lock`, held while the code
//! index of any folder, local project or not, is built. Nothing here touches the user's folder.

use std::collections::HashSet;
use std::fs::{self, File, OpenOptions, TryLockError};
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use sha2::{Digest, Sha256};

const DIR: &str = "local-locks";
/// Another process that looks whether a run's lock is held takes it for a moment.
const RUN_ATTEMPTS: u32 = 40;
const RUN_PAUSE: Duration = Duration::from_millis(50);

fn dir(data_dir: &Path) -> PathBuf {
    data_dir.join(DIR)
}

fn project_file(project: &str) -> String {
    format!("{project}.lock")
}

fn run_prefix(project: &str) -> String {
    format!("{project}.run-")
}

/// The file name of a run's lock; the id is hashed, so any text is a safe name.
pub fn run_file(project: &str, run_id: &str) -> String {
    let hash = crate::util::hex(&Sha256::digest(run_id.as_bytes()));
    format!("{}{}.lock", run_prefix(project), &hash[..32])
}

/// A held lock; given back when dropped.
#[derive(Debug)]
pub struct FileLock {
    file: File,
    /// The file to remove with it: a run's lock is never used again.
    once: Option<PathBuf>,
}

impl Drop for FileLock {
    fn drop(&mut self) {
        if let Some(path) = &self.once {
            let _ = fs::remove_file(path);
        }
        // Said explicitly: closing the file alone may give the lock back later (Windows), or not
        // while a child process that is just starting still has a copy of the handle (Unix).
        let _ = self.file.unlock();
    }
}

fn reading_file(project: &str) -> String {
    format!("{project}.reading.lock")
}

fn try_file(path: &Path, create: bool) -> io::Result<Option<File>> {
    let mut options = OpenOptions::new();
    options.read(true).write(true).create(create);
    crate::fsutil::owner_only_create(&mut options);
    let file = options.open(path)?;
    match file.try_lock() {
        Ok(()) => Ok(Some(file)),
        Err(TryLockError::WouldBlock) => Ok(None),
        Err(TryLockError::Error(e)) => Err(e),
    }
}

/// The lock of a project's copy; `None` while someone else has it, in this process or another.
pub fn project(data_dir: &Path, project: &str) -> io::Result<Option<FileLock>> {
    crate::fsutil::ensure_private_dir(&dir(data_dir))?;
    let file = try_file(&dir(data_dir).join(project_file(project)), true)?;
    Ok(file.map(|file| FileLock { file, once: None }))
}

fn try_reading(data_dir: &Path, project: &str, take: fn(&File) -> Result<(), TryLockError>) -> io::Result<Option<FileLock>> {
    crate::fsutil::ensure_private_dir(&dir(data_dir))?;
    let mut options = OpenOptions::new();
    options.read(true).write(true).create(true);
    crate::fsutil::owner_only_create(&mut options);
    let file = options.open(dir(data_dir).join(reading_file(project)))?;
    match take(&file) {
        Ok(()) => Ok(Some(FileLock { file, once: None })),
        Err(TryLockError::WouldBlock) => Ok(None),
        Err(TryLockError::Error(e)) => Err(e),
    }
}

/// Reads in the copy of a project, together with everyone else who does; `None` while somebody deletes it.
pub fn reading(data_dir: &Path, project: &str) -> io::Result<Option<FileLock>> {
    try_reading(data_dir, project, File::try_lock_shared)
}

/// Keeps everyone from reading in the copy of a project; `None` while somebody does, in this process or another. The
/// system does not keep a folder that a process works in from being deleted, but on Windows.
pub fn no_readers(data_dir: &Path, project: &str) -> io::Result<Option<FileLock>> {
    try_reading(data_dir, project, File::try_lock)
}

/// The turn to build the code index of `folder`. Blocks while another process builds it.
pub fn index(data_dir: &Path, folder: &str) -> io::Result<FileLock> {
    crate::fsutil::ensure_private_dir(&dir(data_dir))?;
    let hash = crate::util::hex(&Sha256::digest(folder.as_bytes()));
    let mut options = OpenOptions::new();
    options.read(true).write(true).create(true);
    crate::fsutil::owner_only_create(&mut options);
    let file = options.open(dir(data_dir).join(format!("index-{}.lock", &hash[..32])))?;
    file.lock()?;
    Ok(FileLock { file, once: None })
}

/// Removes the lock files of a project that is gone. Whoever still waits on one finds no project.
pub fn forget_project(data_dir: &Path, project: &str) {
    for file in [project_file(project), reading_file(project)] {
        let _ = fs::remove_file(dir(data_dir).join(file));
    }
}

/// Marks `run_id` as working on `project`; `None` when another process works on that very run.
/// Blocks up to two seconds.
pub fn run(data_dir: &Path, project: &str, run_id: &str) -> io::Result<Option<FileLock>> {
    crate::fsutil::ensure_private_dir(&dir(data_dir))?;
    let path = dir(data_dir).join(run_file(project, run_id));
    for attempt in 0..RUN_ATTEMPTS {
        if attempt > 0 {
            std::thread::sleep(RUN_PAUSE);
        }
        if let Some(file) = try_file(&path, true)? {
            return Ok(Some(FileLock { file, once: Some(path) }));
        }
    }
    Ok(None)
}

/// Whether a run of `project` works in another process: a run lock that is held and whose file name
/// is not in `own` (this process knows its own runs better). Files of killed processes are removed.
/// Only for the holder of the project's lock: no run starts meanwhile.
pub fn others_work(data_dir: &Path, project: &str, own: &HashSet<String>) -> io::Result<bool> {
    let entries = match fs::read_dir(dir(data_dir)) {
        Ok(entries) => entries,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(e),
    };
    let prefix = run_prefix(project);
    for entry in entries {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if !name.starts_with(&prefix) || own.contains(&name) {
            continue;
        }
        match try_file(&entry.path(), false) {
            Ok(Some(file)) => drop(FileLock { file, once: Some(entry.path()) }),
            Ok(None) => return Ok(true),
            // Its run ended between the listing and here.
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
    }
    Ok(false)
}

#[cfg(test)]
#[path = "lock_tests.rs"]
mod tests;
