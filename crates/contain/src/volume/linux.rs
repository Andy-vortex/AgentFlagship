//! `statvfs` for the space, `statfs` for the type (both through nix); `renameat2` as a system call, because
//! the wrapper in nix is for glibc only.

use std::io;
use std::path::Path;

/// Names for the magic numbers of `statfs(2)` this crate says something about. Written out because
/// the types of the libc constants differ between targets and exFAT has none.
const TYPES: [(u64, &str); 15] = [
    (0xef53, "ext"),
    (0x5846_5342, "xfs"),
    (0x9123_683e, "btrfs"),
    (0xf2f5_2010, "f2fs"),
    (0x2fc1_2fc1, "zfs"),
    (0x0102_1994, "tmpfs"),
    (0x794c_7630, "overlay"),
    (0x7366_746e, "ntfs"),
    (0x4d44, "vfat"),
    (0x2011_bab0, "exfat"),
    (0x6573_5546, "fuse"),
    (0x6969, "nfs"),
    (0xff53_4d42, "cifs"),
    (0xfe53_4d42, "smb2"),
    (0x0102_1997, "9p"),
];

pub(super) fn type_name(magic: u64) -> String {
    // Some targets keep the 32-bit number in a signed field.
    let magic = magic & 0xffff_ffff;
    TYPES.iter().find(|(known, _)| *known == magic).map_or_else(|| format!("0x{magic:x}"), |(_, name)| name.to_string())
}

pub(super) fn query(dir: &Path) -> io::Result<(u64, String)> {
    let space = nix::sys::statvfs::statvfs(dir)?;
    let kind = nix::sys::statfs::statfs(dir)?.filesystem_type();
    // POSIX counts `f_bavail` in units of `f_frsize`.
    Ok((space.blocks_available().saturating_mul(space.fragment_size()), type_name(kind.0 as u64)))
}

/// `EINVAL`: this file system does not know the flag. `ENOSYS`: the kernel is older than 3.15.
pub(super) const NO_SUCH_RENAME: [i32; 3] = [libc::EINVAL, libc::ENOSYS, libc::EOPNOTSUPP];

pub(super) fn rename_no_replace(from: &Path, to: &Path) -> io::Result<()> {
    let (from, to) = (super::c_path(from)?, super::c_path(to)?);
    // SAFETY: both paths end with a NUL and live past the call, which only reads them; `AT_FDCWD`
    // is what `renameat2(2)` takes for paths as `rename` does.
    let r =
        unsafe { libc::syscall(libc::SYS_renameat2, libc::AT_FDCWD, from.as_ptr(), libc::AT_FDCWD, to.as_ptr(), libc::RENAME_NOREPLACE) };
    if r == 0 { Ok(()) } else { Err(io::Error::last_os_error()) }
}

/// Size of the whole volume.
#[cfg(test)]
pub(super) fn total(dir: &Path) -> u64 {
    let space = nix::sys::statvfs::statvfs(dir).unwrap();
    space.blocks() * space.fragment_size()
}
