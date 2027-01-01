//! Free space and file system type of the volume a folder is on, whether files on such a volume can
//! have hard links, a rename that never replaces anything, and a file that is read and removed while
//! nobody else can write in it ([`hold`]).
//!
//! For the local folder import: a copy needs room on the data volume, and writing back places files
//! with hard links, or, where there are none (FAT32 and exFAT, most USB sticks), with
//! [`rename_no_replace`]. The hard-link answer comes from the type name alone: nothing is written and
//! no command is started. The write-back itself tries both on names of its own before it touches a
//! file.

use std::io;
use std::path::Path;

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
use linux as sys;

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
use macos as sys;

#[cfg(windows)]
mod windows;
#[cfg(windows)]
use windows as sys;

/// What a file system type says about hard links.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HardLinks {
    Supported,
    Unsupported,
    /// The type does not decide it: ReFS (depends on its version), network and FUSE volumes
    /// (depends on what is behind them), and every name not listed here.
    Unknown,
}

impl HardLinks {
    /// By type name as [`volume_info`] reports it, in any case.
    pub fn by_type(name: &str) -> HardLinks {
        match name.to_ascii_lowercase().as_str() {
            "ntfs" | "apfs" | "hfs" | "ext" | "xfs" | "btrfs" | "f2fs" | "zfs" | "tmpfs" | "overlay" => HardLinks::Supported,
            "fat" | "fat12" | "fat16" | "fat32" | "msdos" | "vfat" | "exfat" => HardLinks::Unsupported,
            _ => HardLinks::Unknown,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VolumeInfo {
    /// Bytes this user can still write (quotas and space reserved for the system taken off).
    pub free_bytes: u64,
    /// The system's name for the type: `NTFS`, `exFAT`, `FAT32` on Windows; `apfs`, `exfat`,
    /// `msdos` on macOS; on Linux a name for the magic number, or the number (`0x…`).
    pub fs_type: String,
    pub hard_links: HardLinks,
}

/// The volume that holds `dir`, an existing folder (links are followed). Any other path is an
/// error: `NotFound` or `NotADirectory`.
///
/// Reads only. A network volume that does not answer can block the call for as long as the system
/// waits, so do not call it on an async thread.
pub fn volume_info(dir: &Path) -> io::Result<VolumeInfo> {
    if !std::fs::metadata(dir)?.is_dir() {
        return Err(io::ErrorKind::NotADirectory.into());
    }
    let (free_bytes, fs_type) = sys::query(dir)?;
    let hard_links = HardLinks::by_type(&fs_type);
    Ok(VolumeInfo { free_bytes, fs_type, hard_links })
}

/// Gives the file or folder `from` the name `to`, unless anything (a file, a folder, a link, even one
/// that leads nowhere) is there: then it fails with `AlreadyExists`, and neither is changed. One step
/// of the file system, not a look and a rename. Handles that are open on `from` stay with it. Never
/// copies: another volume is an error.
///
/// `Unsupported` where the system or the file system cannot do that; nothing has happened then.
/// Linux says `EINVAL` for this, and also for a folder moved into itself.
///
/// - Windows: `MoveFileExW` without `MOVEFILE_REPLACE_EXISTING` and `MOVEFILE_COPY_ALLOWED`:
///   <https://learn.microsoft.com/windows/win32/api/winbase/nf-winbase-movefileexw>
/// - Linux: `renameat2` with `RENAME_NOREPLACE` (`EEXIST`; `EINVAL` where the file system lacks it;
///   vfat has it since 4.9): <https://man7.org/linux/man-pages/man2/rename.2.html>
/// - macOS: `renamex_np` with `RENAME_EXCL` (`EEXIST`; `ENOTSUP` where the volume lacks it):
///   <https://github.com/apple-oss-distributions/xnu/blob/main/bsd/man/man2/rename.2>
pub fn rename_no_replace(from: &Path, to: &Path) -> io::Result<()> {
    sys::rename_no_replace(from, to).map_err(|e| {
        if e.raw_os_error().is_some_and(|code| sys::NO_SUCH_RENAME.contains(&code)) {
            return io::Error::new(io::ErrorKind::Unsupported, e);
        }
        e
    })
}

/// The regular file at `path`, held so that nobody else can write in it, rename or delete it until the
/// [`Held`] is dropped. Others can go on reading it. An error like that of any file in use (32) when
/// somebody has it open for writing, or does not let others delete it. A link is not followed: that, and
/// anything else that is no regular file, is `InvalidInput`.
///
/// `None` where the system has no such thing, and nothing was looked at then: on Linux and macOS locks bind
/// only the programs that ask for them.
pub fn hold(path: &Path) -> io::Result<Option<Held>> {
    #[cfg(windows)]
    return windows::hold(path).map(Some);
    #[cfg(not(windows))]
    {
        let _ = path;
        Ok(None)
    }
}

#[cfg(windows)]
pub use windows::Held;

/// See [`hold`]: there are none here.
#[cfg(not(windows))]
#[derive(Debug)]
pub enum Held {}

#[cfg(not(windows))]
impl Held {
    pub fn content(&mut self) -> io::Result<(&mut std::fs::File, u64)> {
        match *self {}
    }

    pub fn identity(&self) -> io::Result<String> {
        match *self {}
    }

    pub fn remove(&self) -> io::Result<()> {
        match *self {}
    }
}

/// What tells the folder at `path` from every other one that has had or will have this name on this volume. It is the
/// same as long as the folder is there, and after a restart. Compare it for equality only. It is made of:
///
/// - the number of the folder. Never given twice on NTFS (it counts how often its place in the table was used), ReFS
///   and APFS. ext4 and others on Linux do give it again, at once even; so with it goes
/// - the time the folder was made, as fine as the clock of the disk (some milliseconds on Linux): two that were made
///   one after the other within that are not told apart. No program can set it on Linux; on Windows and macOS one can, which makes it
///   another folder here, never the same one again.
///
/// An error where one of the two is missing (FAT and exFAT on Windows, older Linux file systems), for a link and for
/// anything else that is no folder. `path` itself is looked at, not what a link leads to.
pub fn folder_identity(path: &Path) -> io::Result<String> {
    let meta = std::fs::symlink_metadata(path)?;
    if !meta.is_dir() {
        return Err(io::ErrorKind::NotADirectory.into());
    }
    let made = meta.created()?.duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_nanos();
    if made == 0 {
        return Err(io::ErrorKind::Unsupported.into());
    }
    #[cfg(unix)]
    let number = std::os::unix::fs::MetadataExt::ino(&meta);
    #[cfg(windows)]
    let number = sys::folder_number(path)?;
    Ok(format!("{number}-{made}"))
}

/// Opens the regular file at `path` for reading without following links.
/// On Windows, opens with `share_mode(0)` so any existing open handle causes this call to fail.
/// On Unix, opens with `O_NOFOLLOW | O_NONBLOCK` and verifies it is a regular file.
pub fn open_exclusive_read(path: &Path) -> io::Result<std::fs::File> {
    #[cfg(windows)]
    {
        windows::open_exclusive_read(path)
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        let file = std::fs::OpenOptions::new().read(true).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK).open(path)?;
        let meta = file.metadata()?;
        if !meta.is_file() || meta.file_type().is_symlink() {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "not a regular file"));
        }
        Ok(file)
    }
}

/// Stable on-volume identity read directly from an already-opened regular file handle.
/// Fails for non-regular files or volumes without a stable file identity (e.g. FAT/exFAT on Windows).
pub fn file_identity_of(file: &std::fs::File) -> io::Result<String> {
    let meta = file.metadata()?;
    if !meta.is_file() || meta.file_type().is_symlink() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let made = meta.created().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_nanos());
        Ok(format!("{}-{}-{}-{}-{made}", meta.dev(), meta.ino(), meta.ctime(), meta.ctime_nsec()))
    }
    #[cfg(windows)]
    {
        let made = meta.created()?.duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_nanos();
        if made == 0 {
            return Err(io::ErrorKind::Unsupported.into());
        }
        let number = sys::file_number_of(file)?;
        Ok(format!("{number}-{made}"))
    }
}

/// What tells the regular file at `path` from every other one that has had or will have this name on this volume.
/// Follows no link. Fails for links, folders, or volumes without a stable file identity.
pub fn file_identity(path: &Path) -> io::Result<String> {
    let meta = std::fs::symlink_metadata(path)?;
    if !meta.is_file() || meta.file_type().is_symlink() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let made = meta.created().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_nanos());
        Ok(format!("{}-{}-{}-{}-{made}", meta.dev(), meta.ino(), meta.ctime(), meta.ctime_nsec()))
    }
    #[cfg(windows)]
    {
        let made = meta.created()?.duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_nanos();
        if made == 0 {
            return Err(io::ErrorKind::Unsupported.into());
        }
        let number = sys::file_number(path)?;
        Ok(format!("{number}-{made}"))
    }
}

#[cfg(unix)]
fn c_path(path: &Path) -> io::Result<std::ffi::CString> {
    use std::os::unix::ffi::OsStrExt;
    std::ffi::CString::new(path.as_os_str().as_bytes()).map_err(|_| io::ErrorKind::InvalidInput.into())
}

#[cfg(all(test, windows))]
mod hold_tests;
#[cfg(test)]
mod tests;
