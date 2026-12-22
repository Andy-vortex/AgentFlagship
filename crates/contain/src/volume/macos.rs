//! `statfs` for both answers (through nix, no unsafe code here). Not `statvfs`: its block counts
//! have 32 bits on macOS.

use std::io;
use std::path::Path;

pub(super) fn query(dir: &Path) -> io::Result<(u64, String)> {
    let info = nix::sys::statfs::statfs(dir)?;
    let free = info.blocks_available().saturating_mul(u64::from(info.block_size()));
    Ok((free, info.filesystem_type_name().to_string()))
}

/// Size of the whole volume.
#[cfg(test)]
pub(super) fn total(dir: &Path) -> u64 {
    let info = nix::sys::statfs::statfs(dir).unwrap();
    info.blocks() * u64::from(info.block_size())
}
