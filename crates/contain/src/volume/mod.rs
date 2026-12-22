//! Free space and file system type of the volume a folder is on, and whether files on such a
//! volume can have hard links.
//!
//! For the local folder import: a copy needs room on the data volume, and writing back places files with
//! hard links, or, where there are none (FAT32 and exFAT, most USB sticks), by creating them
//! exclusively. The hard-link answer comes from the type name alone: nothing is written and no
//! command is started. The write-back itself still tries a real link before it touches a file.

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

#[cfg(test)]
mod tests;
