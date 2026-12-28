//! `GetDiskFreeSpaceExW` for the space, `GetVolumeInformationByHandleW` for the type,
//! `MoveFileExW` for the rename.

use std::fs::{File, OpenOptions};
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::AsRawHandle;
use std::path::Path;
use std::ptr::null_mut;

use windows_sys::Win32::Foundation::{ERROR_INVALID_FUNCTION, ERROR_NOT_SUPPORTED};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_ID_INFO, FileIdInfo, GetDiskFreeSpaceExW, GetFileInformationByHandleEx,
    GetVolumeInformationByHandleW, MOVEFILE_WRITE_THROUGH, MoveFileExW,
};

use crate::windows::check;

/// `dir` for a Win32 call: the real path (its `\\?\` form also works beyond 260 characters), with
/// the closing backslash that a network share needs, and a final NUL.
fn wide(dir: &Path) -> io::Result<Vec<u16>> {
    // Some volumes (RAM disks, for example) have no real path; the given one is then used.
    let real = std::fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf());
    let mut text: Vec<u16> = real.as_os_str().encode_wide().collect();
    if text.contains(&0) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    if text.last() != Some(&u16::from(b'\\')) {
        text.push(u16::from(b'\\'));
    }
    text.push(0);
    Ok(text)
}

/// Bytes free for this user, and the size of the volume.
pub(super) fn space(dir: &Path) -> io::Result<(u64, u64)> {
    let path = wide(dir)?;
    let (mut free, mut total) = (0u64, 0u64);
    // SAFETY: `path` ends with a NUL and, like `free` and `total`, lives past the call; the last
    // out-pointer may be null.
    check(unsafe { GetDiskFreeSpaceExW(path.as_ptr(), &raw mut free, &raw mut total, null_mut()) })?;
    Ok((free, total))
}

/// The folder opened without any access right: enough to ask about its volume, and it neither
/// blocks others nor reads anything. `FILE_FLAG_BACKUP_SEMANTICS` is what allows a folder.
fn open(dir: &Path) -> io::Result<File> {
    OpenOptions::new().access_mode(0).custom_flags(FILE_FLAG_BACKUP_SEMANTICS).open(dir)
}

fn type_name(folder: &File) -> io::Result<String> {
    // MAX_PATH + 1, the size the documentation asks for.
    let mut name = [0u16; 261];
    // SAFETY: `folder` keeps the handle open during the call; `name` is writable for the length
    // passed with it; every other out-pointer may be null (the volume name with length 0).
    check(unsafe {
        GetVolumeInformationByHandleW(
            folder.as_raw_handle(),
            null_mut(),
            0,
            null_mut(),
            null_mut(),
            null_mut(),
            name.as_mut_ptr(),
            name.len() as u32,
        )
    })?;
    let end = name.iter().position(|unit| *unit == 0).unwrap_or(name.len());
    Ok(String::from_utf16_lossy(&name[..end]))
}

pub(super) fn query(dir: &Path) -> io::Result<(u64, String)> {
    Ok((space(dir)?.0, type_name(&open(dir)?)?))
}

/// The file ID, on the volumes that keep one and do not give it again: the one of FAT is a place on the disk.
pub(super) fn folder_number(path: &Path) -> io::Result<u128> {
    let folder = OpenOptions::new().access_mode(0).custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT).open(path)?;
    if !["NTFS", "ReFS"].contains(&type_name(&folder)?.as_str()) {
        return Err(io::ErrorKind::Unsupported.into());
    }
    let mut info = FILE_ID_INFO::default();
    // SAFETY: `folder` keeps the handle open during the call; `info` is what `FileIdInfo` asks for, writable for the
    // size passed with it.
    check(unsafe {
        GetFileInformationByHandleEx(folder.as_raw_handle(), FileIdInfo, (&raw mut info).cast(), size_of::<FILE_ID_INFO>() as u32)
    })?;
    Ok(u128::from_le_bytes(info.FileId.Identifier))
}

pub(super) const NO_SUCH_RENAME: [i32; 2] = [ERROR_INVALID_FUNCTION as i32, ERROR_NOT_SUPPORTED as i32];

/// `path` for a Win32 call: the real folder it is in, for names beyond 260 characters, the name in it
/// as given, and a final NUL.
fn wide_entry(path: &Path) -> io::Result<Vec<u16>> {
    let absolute = std::path::absolute(path)?;
    let (Some(parent), Some(name)) = (absolute.parent(), absolute.file_name()) else {
        return Err(io::ErrorKind::InvalidInput.into());
    };
    let mut text = wide(parent)?;
    text.pop();
    text.extend(name.encode_wide());
    text.push(0);
    Ok(text)
}

pub(super) fn rename_no_replace(from: &Path, to: &Path) -> io::Result<()> {
    let (from, to) = (wide_entry(from)?, wide_entry(to)?);
    // SAFETY: both texts end with a NUL and live past the call, which only reads them.
    check(unsafe { MoveFileExW(from.as_ptr(), to.as_ptr(), MOVEFILE_WRITE_THROUGH) })
}

/// A network share is refused without the closing backslash; a local folder is not, so only this
/// shows it.
#[cfg(test)]
#[test]
fn the_path_for_win32_ends_with_a_backslash() {
    let text = wide(&std::env::temp_dir()).unwrap();
    assert!(text.ends_with(&[u16::from(b'\\'), 0]) && !text.ends_with(&[u16::from(b'\\'), u16::from(b'\\'), 0]));
}

/// Size of the whole volume.
#[cfg(test)]
pub(super) fn total(dir: &Path) -> u64 {
    space(dir).unwrap().1
}
