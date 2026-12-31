//! Data directory location and owner-only permissions (process.md "Data directory",
//! platforms.md 6–7). On POSIX the folder is 0700 and its files 0600; on Windows mode bits do
//! not apply and every helper here leaves the file system as it is (the profile ACL protects it).

use std::fs::{self, File, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

pub const PRIVATE_DIR_MODE: u32 = 0o700;
pub const PRIVATE_FILE_MODE: u32 = 0o600;

static NEXT_TMP_SEQ: AtomicU64 = AtomicU64::new(0);
const MAX_TMP_NAME_TRIES: usize = 64;

fn next_temp_name(prefix: &str) -> String {
    let seq = NEXT_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    let nonce = crate::util::hex(&crate::util::random_bytes::<6>());
    format!("{prefix}.{pid}-{seq}-{nonce}.tmp")
}

/// Create a brand-new private temporary file `<dir>/<prefix>.<pid>-<seq>-<12-hex>.tmp`
/// with `create_new(true)` (0600 on POSIX). Retries with a fresh name on `AlreadyExists`,
/// never truncating any existing file.
pub fn create_new_temp_file(dir: &Path, prefix: &str) -> io::Result<(PathBuf, File)> {
    let mut opts = OpenOptions::new();
    opts.write(true).create_new(true);
    owner_only_create(&mut opts);
    let mut last_err = None;
    for _ in 0..MAX_TMP_NAME_TRIES {
        let tmp = dir.join(next_temp_name(prefix));
        match opts.open(&tmp) {
            Ok(file) => return Ok((tmp, file)),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                last_err = Some(e);
            }
            Err(e) => return Err(e),
        }
    }
    Err(last_err.unwrap_or_else(|| io::Error::new(io::ErrorKind::AlreadyExists, "could not pick a fresh temp file name")))
}

/// Whether `name` is a temporary file for `prefix`: either the current unique format
/// `<prefix>.<pid>-<seq>-<12-hex>.tmp` or the legacy fixed `<prefix>.tmp`.
pub fn is_temp_file_name(name: &str, prefix: &str) -> bool {
    let Some(stem) = name.strip_suffix(".tmp") else {
        return false;
    };
    if stem == prefix {
        return true;
    }
    let Some(tag) = stem.strip_prefix(prefix).and_then(|s| s.strip_prefix('.')) else {
        return false;
    };
    let mut parts = tag.split('-');
    let (Some(pid), Some(seq), Some(nonce), None) = (parts.next(), parts.next(), parts.next(), parts.next()) else {
        return false;
    };
    !pid.is_empty()
        && pid.bytes().all(|b| b.is_ascii_digit())
        && !seq.is_empty()
        && seq.bytes().all(|b| b.is_ascii_digit())
        && nonce.len() == 12
        && nonce.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// The user's home folder: `HOME` on macOS and Linux, `USERPROFILE` on Windows (what Node's
/// `os.homedir()` reads first). Falls back to the other variable, then to the current folder.
pub fn home_dir() -> PathBuf {
    let first = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
    let second = if cfg!(windows) { "HOME" } else { "USERPROFILE" };
    for name in [first, second] {
        if let Some(value) = std::env::var_os(name)
            && !value.is_empty()
        {
            return PathBuf::from(value);
        }
    }
    std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
}

/// `<home>/.agenthub`
pub fn data_dir(home: &Path) -> PathBuf {
    home.join(".agenthub")
}

/// Create the folder (and parents) when missing; the last level is owner-only.
pub fn ensure_private_dir(dir: &Path) -> io::Result<()> {
    if !dir.exists() {
        let mut builder = fs::DirBuilder::new();
        builder.recursive(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(PRIVATE_DIR_MODE);
        }
        builder.create(dir)?;
    }
    chmod_if_loose(dir, PRIVATE_DIR_MODE, &mut |_| {});
    Ok(())
}

/// New files opened with these options are created 0600 on POSIX.
pub fn owner_only_create(options: &mut OpenOptions) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(PRIVATE_FILE_MODE);
    }
    #[cfg(not(unix))]
    let _ = options;
}

/// Opens `path` (owner-only when newly created) and tries an exclusive non-blocking OS file lock
/// (`File::try_lock`). Returns `Ok(None)` when another handle holds the lock.
pub fn try_lock_file(path: &Path, create: bool) -> io::Result<Option<File>> {
    let mut options = OpenOptions::new();
    options.read(true).write(true).create(create);
    owner_only_create(&mut options);
    let file = options.open(path)?;
    match file.try_lock() {
        Ok(()) => Ok(Some(file)),
        Err(fs::TryLockError::WouldBlock) => Ok(None),
        Err(fs::TryLockError::Error(e)) => Err(e),
    }
}

/// Write a new file that must not exist yet, owner-only from the first byte.
pub fn write_new_private_file(path: &Path, data: &[u8]) -> io::Result<()> {
    use std::io::Write;
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    owner_only_create(&mut options);
    let mut file = options.open(path)?;
    file.write_all(data)?;
    file.sync_all()
}

/// Set an existing file to owner read/write only. Missing files are ignored; failures are warned.
pub fn make_file_private(path: &Path, warn: &mut dyn FnMut(String)) {
    chmod_if_loose(path, PRIVATE_FILE_MODE, warn);
}

#[cfg(unix)]
fn chmod_if_loose(path: &Path, mode: u32, warn: &mut dyn FnMut(String)) {
    use std::os::unix::fs::PermissionsExt;
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return,
        Err(error) => {
            warn(format!("无法收紧本地数据权限: {} ({error})", path.display()));
            return;
        }
    };
    if meta.file_type().is_symlink() || meta.permissions().mode() & 0o777 == mode {
        return;
    }
    if let Err(error) = fs::set_permissions(path, fs::Permissions::from_mode(mode)) {
        warn(format!("无法收紧本地数据权限: {} ({error})", path.display()));
    }
}

#[cfg(not(unix))]
fn chmod_if_loose(_path: &Path, _mode: u32, _warn: &mut dyn FnMut(String)) {}

/// Owner-only for every regular file directly inside `dir`.
pub fn tighten_files_in(dir: &Path, warn: &mut dyn FnMut(String)) {
    if cfg!(not(unix)) {
        return;
    }
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) => {
            if error.kind() != io::ErrorKind::NotFound {
                warn(format!("无法读取本地数据目录: {} ({error})", dir.display()));
            }
            return;
        }
    };
    for entry in entries.flatten() {
        if entry.file_type().map(|t| t.is_file()).unwrap_or(false) {
            chmod_if_loose(&entry.path(), PRIVATE_FILE_MODE, warn);
        }
    }
}

/// On every start: the data folder, its files and the files of `logs`, `uploads` and `mcp`
/// (each only if it exists) become owner-only. Never fails start-up.
pub fn tighten_data_dir(dir: &Path, warn: &mut dyn FnMut(String)) {
    if cfg!(not(unix)) || !dir.exists() {
        return;
    }
    chmod_if_loose(dir, PRIVATE_DIR_MODE, warn);
    tighten_files_in(dir, warn);
    for name in ["logs", "uploads", "mcp"] {
        let sub = dir.join(name);
        match fs::symlink_metadata(&sub) {
            Ok(meta) if meta.is_dir() => {
                chmod_if_loose(&sub, PRIVATE_DIR_MODE, warn);
                tighten_files_in(&sub, warn);
            }
            _ => {}
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn mode(path: &Path) -> u32 {
        fs::metadata(path).unwrap().permissions().mode() & 0o777
    }

    #[test]
    fn tightens_data_folder_and_listed_subfolders_only() {
        let root = crate::util::test_dir("tighten");
        let data = root.join(".agenthub");
        fs::create_dir_all(data.join("logs")).unwrap();
        fs::create_dir_all(data.join("skills")).unwrap();
        fs::write(data.join("history.db"), b"").unwrap();
        fs::write(data.join("logs/kernel.log"), b"").unwrap();
        fs::write(data.join("skills/a.md"), b"").unwrap();
        for p in [data.join("history.db"), data.join("logs/kernel.log"), data.join("skills/a.md")] {
            fs::set_permissions(&p, fs::Permissions::from_mode(0o644)).unwrap();
        }
        fs::set_permissions(&data, fs::Permissions::from_mode(0o755)).unwrap();
        tighten_data_dir(&data, &mut |m| panic!("{m}"));
        assert_eq!(mode(&data), 0o700);
        assert_eq!(mode(&data.join("history.db")), 0o600);
        assert_eq!(mode(&data.join("logs")), 0o700);
        assert_eq!(mode(&data.join("logs/kernel.log")), 0o600);
        assert_eq!(mode(&data.join("skills/a.md")), 0o644, "skills are left alone");
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn new_private_files_start_owner_only() {
        let root = crate::util::test_dir("newfile");
        let file = root.join("x");
        write_new_private_file(&file, b"1").unwrap();
        assert_eq!(mode(&file), 0o600);
        assert!(write_new_private_file(&file, b"2").is_err(), "never overwrites");
        fs::remove_dir_all(&root).unwrap();
    }

    // TS: secret-storage.test.ts — data directory, database, WAL, backup, key and log files are owner-only on POSIX
    #[test]
    fn tightens_quota_and_schema_backup_files_to_owner_only() {
        let root = crate::util::test_dir("tighten-quota-bak");
        let data = root.join(".agenthub");
        fs::create_dir_all(&data).unwrap();
        let quota = data.join("quota-usage.json");
        let backup = data.join("history.db.schema-v4.bak");
        fs::write(&quota, b"{}").unwrap();
        fs::write(&backup, b"bak").unwrap();
        fs::set_permissions(&quota, fs::Permissions::from_mode(0o644)).unwrap();
        fs::set_permissions(&backup, fs::Permissions::from_mode(0o644)).unwrap();

        tighten_data_dir(&data, &mut |m| panic!("{m}"));
        assert_eq!(mode(&quota), 0o600);
        assert_eq!(mode(&backup), 0o600);
        fs::remove_dir_all(&root).unwrap();
    }
}
