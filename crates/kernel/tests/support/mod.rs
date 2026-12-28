//! Shared by the integration tests of the kernel.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

/// A temp folder of one test alone, removed when the test ends, also when it fails.
pub struct TempRoot(pub PathBuf);

impl std::ops::Deref for TempRoot {
    type Target = Path;
    fn deref(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempRoot {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A new folder `<prefix><process id>-<digits>` in the temp folder. `scripts/own-mac-clean.mjs` knows
/// the folders by that form.
pub fn temp_root(prefix: &str) -> TempRoot {
    new_root(std::env::temp_dir().join(temp_name(prefix, SystemTime::now())))
}

/// Never the same name twice. The tests of one file run at once in one process, and the clock of
/// macOS counts whole microseconds, so two of them can read the same time: the number behind the
/// time, which never repeats in a process, tells them apart.
pub fn temp_name(prefix: &str, now: SystemTime) -> String {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let nanos = now.duration_since(UNIX_EPOCH).unwrap().as_nanos();
    format!("{prefix}{}-{nanos}{:03}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed))
}

/// Makes the folder `dir`; one that is there already is somebody else's and is never shared.
pub fn new_root(dir: PathBuf) -> TempRoot {
    if let Err(e) = std::fs::create_dir(&dir) {
        panic!("a test needs a temp folder of its own, and {} cannot be made: {e}", dir.display());
    }
    TempRoot(dir)
}
