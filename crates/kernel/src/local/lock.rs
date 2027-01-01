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

use std::collections::{HashMap, HashSet};
use std::fs::{self, File, OpenOptions, TryLockError};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{LazyLock, Mutex};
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

fn cli_file(project: &str) -> String {
    format!("{project}.cli.lock")
}

fn run_prefix(project: &str) -> String {
    format!("{project}.run-")
}

/// Monotonic generation assigned to each exclusive `<project>.lock` held by this process.
static NEXT_EXCLUSIVE_GEN: AtomicU64 = AtomicU64::new(0);

/// Exclusive `<project>.lock` handles currently held by this process, keyed by
/// `(normalized data_dir key, project_id) -> generation`.
/// Entries are inserted only after `File::try_lock()` succeeds and removed in `FileLock::drop`
/// BEFORE `File::unlock()`, so an entry's presence is OS-backed proof of exclusive ownership.
static HELD_PROJECT_EXCLUSIVE: LazyLock<Mutex<HashMap<(String, String), u64>>> = LazyLock::new(Mutex::default);

fn data_dir_key(data_dir: &Path) -> String {
    let norm = super::registry::normalize(data_dir);
    let raw = norm.to_string_lossy();
    #[cfg(windows)]
    let stripped = if let Some(unc) = raw.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{unc}")
    } else if let Some(rest) = raw.strip_prefix(r"\\?\") {
        rest.to_string()
    } else {
        raw.into_owned()
    };
    #[cfg(not(windows))]
    let stripped = raw.into_owned();

    #[cfg(windows)]
    let mut out = stripped.replace('/', "\\");
    #[cfg(not(windows))]
    let mut out = stripped;

    #[cfg(windows)]
    {
        while out.len() > 3 && out.ends_with('\\') {
            out.pop();
        }
        out.to_lowercase()
    }
    #[cfg(target_os = "macos")]
    {
        while out.len() > 1 && out.ends_with('/') {
            out.pop();
        }
        out.to_lowercase()
    }
    #[cfg(all(not(windows), not(target_os = "macos")))]
    {
        while out.len() > 1 && out.ends_with('/') {
            out.pop();
        }
        out
    }
}

/// Returns the generation token of this process's currently held exclusive OS lock on
/// `<data_dir>/local-locks/<project>.lock`, or `None` if this process does not hold it.
pub(crate) fn held_project_exclusive(data_dir: &Path, project: &str) -> Option<u64> {
    let key = (data_dir_key(data_dir), project.to_string());
    HELD_PROJECT_EXCLUSIVE.lock().unwrap_or_else(|p| p.into_inner()).get(&key).copied()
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
    /// Present only for an exclusive `<project>.lock` acquired via [`project`]; removed from
    /// [`HELD_PROJECT_EXCLUSIVE`] before unlocking so ownership is never overstated.
    exclusive_key: Option<((String, String), u64)>,
}

impl Drop for FileLock {
    fn drop(&mut self) {
        if let Some((key, token)) = self.exclusive_key.take() {
            let mut table = HELD_PROJECT_EXCLUSIVE.lock().unwrap_or_else(|p| p.into_inner());
            if table.get(&key) == Some(&token) {
                table.remove(&key);
            }
        }
        if let Some(path) = &self.once {
            let _ = fs::remove_file(path);
        }
        #[cfg(test)]
        test_before_unlock::run_hook();
        // Said explicitly: closing the file alone may give the lock back later (Windows), or not
        // while a child process that is just starting still has a copy of the handle (Unix).
        let _ = self.file.unlock();
    }
}

fn reading_file(project: &str) -> String {
    format!("{project}.reading.lock")
}

fn try_file(path: &Path, create: bool) -> io::Result<Option<File>> {
    crate::fsutil::try_lock_file(path, create)
}

/// The lock of a project's copy; `None` while someone else has it, in this process or another.
pub fn project(data_dir: &Path, project: &str) -> io::Result<Option<FileLock>> {
    crate::fsutil::ensure_private_dir(&dir(data_dir))?;
    let Some(file) = try_file(&dir(data_dir).join(project_file(project)), true)? else {
        return Ok(None);
    };
    let token = NEXT_EXCLUSIVE_GEN.fetch_add(1, Ordering::Relaxed) + 1;
    let key = (data_dir_key(data_dir), project.to_string());
    HELD_PROJECT_EXCLUSIVE.lock().unwrap_or_else(|p| p.into_inner()).insert(key.clone(), token);
    Ok(Some(FileLock { file, once: None, exclusive_key: Some((key, token)) }))
}

/// Shared cross-process lock on `<project>.lock`; mutually exclusive with [`project`] across
/// processes and within this process. Never counts as exclusive ownership for orphan lock cleanup.
#[cfg(test)]
pub fn project_shared(data_dir: &Path, project: &str) -> io::Result<Option<FileLock>> {
    try_named(data_dir, &project_file(project), File::try_lock_shared)
}

fn try_named(data_dir: &Path, name: &str, take: fn(&File) -> Result<(), TryLockError>) -> io::Result<Option<FileLock>> {
    crate::fsutil::ensure_private_dir(&dir(data_dir))?;
    let mut options = OpenOptions::new();
    options.read(true).write(true).create(true);
    crate::fsutil::owner_only_create(&mut options);
    let file = options.open(dir(data_dir).join(name))?;
    match take(&file) {
        Ok(()) => Ok(Some(FileLock { file, once: None, exclusive_key: None })),
        Err(TryLockError::WouldBlock) => Ok(None),
        Err(TryLockError::Error(e)) => Err(e),
    }
}

/// One attempt of [`cli_shared`]: opens `<project>.cli.lock` and takes it shared with the
/// non-blocking `try_lock_shared`. While somebody holds it exclusively (the brief [`try_no_cli`]
/// probe, or a writer for as long as it changes the copy) it looks again every [`RUN_PAUSE`], for as long as that takes: these looks
/// are not errors and never count against [`RUN_ATTEMPTS`]. Any other error is returned for
/// [`cli_shared`] to retry.
///
/// It never waits inside the system's blocking shared lock: when an exclusive holder lets go,
/// macOS `flock` wakes only one of the blocked shared waiters and the others stay queued behind it
/// until it unlocks again, so a second supervisor CLI would wait for the whole run of the first.
/// Looking again by itself, every waiter sees the exclusive holder gone within one pause, whoever else holds
/// the shared lock meanwhile. The pause is the same as the run lock's ([`RUN_PAUSE`], 50 ms): short
/// next to starting a CLI, and at most 20 looks a second per waiter.
fn cli_shared_once(data_dir: &Path, project: &str) -> io::Result<FileLock> {
    crate::fsutil::ensure_private_dir(&dir(data_dir))?;
    let mut options = OpenOptions::new();
    options.read(true).write(true).create(true);
    crate::fsutil::owner_only_create(&mut options);
    let file = options.open(dir(data_dir).join(cli_file(project)))?;
    #[cfg(test)]
    let mut waits: u64 = 0;
    loop {
        match file.try_lock_shared() {
            Ok(()) => return Ok(FileLock { file, once: None, exclusive_key: None }),
            Err(TryLockError::WouldBlock) => {
                #[cfg(test)]
                {
                    waits += 1;
                    test_cli_shared_wait::run_hook(data_dir, project, waits);
                }
                std::thread::sleep(RUN_PAUSE);
            }
            Err(TryLockError::Error(e)) => return Err(e),
        }
    }
}

/// Shared cross-process lock held by a tool-enabled supervisor CLI (`orchestrator/direct.rs`) while
/// it runs with `cwd` inside a project's internal copy. While [`try_no_cli`] holds
/// `<project>.cli.lock` exclusively (the only contention: a brief probe, or a writer that keeps
/// readers out, `work::NoReadersGuard`), it waits without giving up, looking again
/// every [`RUN_PAUSE`] (see [`cli_shared_once`]); once that is over every waiter gets the
/// lock, whether or not other waiters still hold it. Retries transient I/O errors (such as a
/// virus scanner briefly holding `<project>.cli.lock` with no sharing) up to [`RUN_ATTEMPTS`]
/// times with [`RUN_PAUSE`] between attempts (at most 1,950 ms of pauses) and then returns the
/// last error. Does not block `work::Turn` (`<project>.lock`) so MCP `dispatch_worker` cannot
/// deadlock, while blocking orphan lock recognition/cleanup via [`try_no_cli`].
pub(crate) fn cli_shared(data_dir: &Path, project: &str) -> io::Result<FileLock> {
    let mut last_err = None;
    for attempt in 0..RUN_ATTEMPTS {
        if attempt > 0 {
            std::thread::sleep(RUN_PAUSE);
        }
        #[cfg(test)]
        test_cli_shared_attempt::run_hook(data_dir, project, attempt);
        match cli_shared_once(data_dir, project) {
            Ok(lock) => return Ok(lock),
            Err(err) => last_err = Some(err),
        }
    }
    Err(last_err.expect("RUN_ATTEMPTS >= 1"))
}

/// Non-blocking exclusive probe on `<project>.cli.lock`: succeeds (`Ok(Some(_))`) only when no
/// process currently holds [`cli_shared`] for this project, and nobody, this process included, has
/// it by this same function.
pub(crate) fn try_no_cli(data_dir: &Path, project: &str) -> io::Result<Option<FileLock>> {
    try_named(data_dir, &cli_file(project), File::try_lock)
}

fn try_reading(data_dir: &Path, project: &str, take: fn(&File) -> Result<(), TryLockError>) -> io::Result<Option<FileLock>> {
    try_named(data_dir, &reading_file(project), take)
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
    Ok(FileLock { file, once: None, exclusive_key: None })
}

/// Removes the lock files of a project that is gone. Whoever still waits on one finds no project.
pub fn forget_project(data_dir: &Path, project: &str) {
    for file in [project_file(project), reading_file(project), cli_file(project)] {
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
            return Ok(Some(FileLock { file, once: Some(path), exclusive_key: None }));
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
            Ok(Some(file)) => drop(FileLock { file, once: Some(entry.path()), exclusive_key: None }),
            Ok(None) => return Ok(true),
            // Its run ended between the listing and here.
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
    }
    Ok(false)
}

#[cfg(test)]
pub(crate) mod test_cli_shared_attempt {
    use super::*;

    type Hook = Box<dyn FnMut(u32) + Send>;
    static HOOKS: LazyLock<Mutex<HashMap<(String, String), Hook>>> = LazyLock::new(Mutex::default);

    pub(crate) struct Guard((String, String));

    impl Drop for Guard {
        fn drop(&mut self) {
            HOOKS.lock().unwrap_or_else(|p| p.into_inner()).remove(&self.0);
        }
    }

    pub(crate) fn arm(data_dir: &Path, project: &str, hook: impl FnMut(u32) + Send + 'static) -> Guard {
        let key = (data_dir_key(data_dir), project.to_string());
        HOOKS.lock().unwrap_or_else(|p| p.into_inner()).insert(key.clone(), Box::new(hook));
        Guard(key)
    }

    pub(super) fn run_hook(data_dir: &Path, project: &str, attempt: u32) {
        let key = (data_dir_key(data_dir), project.to_string());
        if let Some(hook) = HOOKS.lock().unwrap_or_else(|p| p.into_inner()).get_mut(&key) {
            hook(attempt);
        }
    }
}

/// Called each time [`cli_shared_once`] finds `<project>.cli.lock` held exclusively and is about
/// to look again, with how many times that attempt has done so; [`test_cli_shared_attempt`] is
/// still called once per attempt only.
#[cfg(test)]
pub(crate) mod test_cli_shared_wait {
    use super::*;

    type Hook = Box<dyn FnMut(u64) + Send>;
    static HOOKS: LazyLock<Mutex<HashMap<(String, String), Hook>>> = LazyLock::new(Mutex::default);

    pub(crate) struct Guard((String, String));

    impl Drop for Guard {
        fn drop(&mut self) {
            HOOKS.lock().unwrap_or_else(|p| p.into_inner()).remove(&self.0);
        }
    }

    pub(crate) fn arm(data_dir: &Path, project: &str, hook: impl FnMut(u64) + Send + 'static) -> Guard {
        let key = (data_dir_key(data_dir), project.to_string());
        HOOKS.lock().unwrap_or_else(|p| p.into_inner()).insert(key.clone(), Box::new(hook));
        Guard(key)
    }

    pub(super) fn run_hook(data_dir: &Path, project: &str, waits: u64) {
        let key = (data_dir_key(data_dir), project.to_string());
        if let Some(hook) = HOOKS.lock().unwrap_or_else(|p| p.into_inner()).get_mut(&key) {
            hook(waits);
        }
    }
}

#[cfg(test)]
mod test_before_unlock {
    use std::cell::RefCell;

    type Hook = Box<dyn FnOnce()>;

    thread_local! {
        static HOOK: RefCell<Option<Hook>> = const { RefCell::new(None) };
    }

    pub(super) struct Guard;

    impl Drop for Guard {
        fn drop(&mut self) {
            HOOK.with_borrow_mut(|slot| {
                slot.take();
            });
        }
    }

    pub(super) fn arm(hook: impl FnOnce() + 'static) -> Guard {
        HOOK.with_borrow_mut(|slot| {
            *slot = Some(Box::new(hook));
        });
        Guard
    }

    pub(super) fn run_hook() {
        let hook = HOOK.with_borrow_mut(Option::take);
        if let Some(hook) = hook {
            hook();
        }
    }
}

#[cfg(test)]
#[path = "lock_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "acc_lfmac_tests.rs"]
mod acc_lfmac_tests;
