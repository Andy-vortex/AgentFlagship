//! `statfs` for both answers (through nix). Not `statvfs`: its block counts
//! have 32 bits on macOS.

use std::io;
use std::path::Path;

pub(super) fn query(dir: &Path) -> io::Result<(u64, String)> {
    let info = nix::sys::statfs::statfs(dir)?;
    let free = info.blocks_available().saturating_mul(u64::from(info.block_size()));
    Ok((free, info.filesystem_type_name().to_string()))
}

pub(super) const NO_SUCH_RENAME: [i32; 4] = [libc::ENOTSUP, libc::EOPNOTSUPP, libc::EINVAL, libc::ENOSYS];

pub(super) fn rename_no_replace(from: &Path, to: &Path) -> io::Result<()> {
    let (from, to) = (super::c_path(from)?, super::c_path(to)?);
    // SAFETY: both paths end with a NUL and live past the call, which only reads them.
    let r = unsafe { libc::renamex_np(from.as_ptr(), to.as_ptr(), libc::RENAME_EXCL) };
    if r == 0 { Ok(()) } else { Err(io::Error::last_os_error()) }
}

/// Size of the whole volume.
#[cfg(test)]
pub(super) fn total(dir: &Path) -> u64 {
    let info = nix::sys::statfs::statfs(dir).unwrap();
    info.blocks() * u64::from(info.block_size())
}
