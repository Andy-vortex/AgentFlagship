//! `GetDiskFreeSpaceExW` for the space, `GetVolumeInformationByHandleW` for the type,
//! `MoveFileExW` for the rename, `SetFileInformationByHandle` for removing a file that is held.

use std::fs::{File, OpenOptions};
use std::io::{self, Seek};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::AsRawHandle;
use std::path::Path;
use std::ptr::null_mut;

use windows_sys::Win32::Foundation::{ERROR_INVALID_FUNCTION, ERROR_INVALID_PARAMETER, ERROR_NOT_SUPPORTED, GENERIC_READ};
use windows_sys::Win32::Storage::FileSystem::{
    DELETE, FILE_DISPOSITION_FLAG_DELETE, FILE_DISPOSITION_FLAG_IGNORE_READONLY_ATTRIBUTE, FILE_DISPOSITION_FLAG_POSIX_SEMANTICS,
    FILE_DISPOSITION_INFO, FILE_DISPOSITION_INFO_EX, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_ID_INFO,
    FILE_INFO_BY_HANDLE_CLASS, FILE_SHARE_READ, FileDispositionInfo, FileDispositionInfoEx, FileIdInfo, GetDiskFreeSpaceExW,
    GetFileInformationByHandleEx, GetVolumeInformationByHandleW, MOVEFILE_WRITE_THROUGH, MoveFileExW, SetFileInformationByHandle,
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

/// The file ID of an already-opened handle, on volumes that keep a stable one (NTFS / ReFS).
pub(super) fn file_number_of(entry: &File) -> io::Result<u128> {
    if !["NTFS", "ReFS"].contains(&type_name(entry)?.as_str()) {
        return Err(io::ErrorKind::Unsupported.into());
    }
    let mut info = FILE_ID_INFO::default();
    // SAFETY: `entry` keeps the handle open during the call; `info` is what `FileIdInfo` asks for, writable for the
    // size passed with it.
    check(unsafe {
        GetFileInformationByHandleEx(entry.as_raw_handle(), FileIdInfo, (&raw mut info).cast(), size_of::<FILE_ID_INFO>() as u32)
    })?;
    Ok(u128::from_le_bytes(info.FileId.Identifier))
}

/// The file ID, on the volumes that keep one and do not give it again: the one of FAT is a place on the disk.
fn entry_number(path: &Path, is_dir: bool) -> io::Result<u128> {
    let flags = if is_dir { FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT } else { FILE_FLAG_OPEN_REPARSE_POINT };
    let entry = OpenOptions::new().access_mode(0).custom_flags(flags).open(path)?;
    file_number_of(&entry)
}

pub(super) fn folder_number(path: &Path) -> io::Result<u128> {
    entry_number(path, true)
}

pub(super) fn file_number(path: &Path) -> io::Result<u128> {
    entry_number(path, false)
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

/// A file open for reading and deleting that others can only read, see [`super::hold`].
#[derive(Debug)]
pub struct Held(File);

pub(super) fn hold(path: &Path) -> io::Result<Held> {
    let plain = |meta: std::fs::Metadata| {
        let plain = meta.is_file() && !meta.file_type().is_symlink();
        if plain { Ok(()) } else { Err(io::Error::new(io::ErrorKind::InvalidInput, "not a regular file")) }
    };
    // A folder would be refused by the open itself, but with the error of a file in use.
    plain(std::fs::symlink_metadata(path)?)?;
    let file = OpenOptions::new()
        .access_mode(GENERIC_READ | DELETE)
        // Not `FILE_SHARE_WRITE`: this is what fails while somebody can write, and keeps everybody from it after.
        // Not `FILE_SHARE_DELETE`: the file that is removed later is the one that has this name.
        .share_mode(FILE_SHARE_READ)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    plain(file.metadata()?)?;
    Ok(Held(file))
}

/// Opens `path` for reading with no sharing (`share_mode(0)`), without following reparse points.
/// Fails if any process holds a handle to the file or if it is not a plain regular file.
pub(super) fn open_exclusive_read(path: &Path) -> io::Result<File> {
    let plain = |meta: std::fs::Metadata| {
        let plain = meta.is_file() && !meta.file_type().is_symlink();
        if plain { Ok(()) } else { Err(io::Error::new(io::ErrorKind::InvalidInput, "not a regular file")) }
    };
    plain(std::fs::symlink_metadata(path)?)?;
    let file = OpenOptions::new().access_mode(GENERIC_READ).share_mode(0).custom_flags(FILE_FLAG_OPEN_REPARSE_POINT).open(path)?;
    plain(file.metadata()?)?;
    Ok(file)
}

impl Held {
    /// The file, from its start, and its length.
    pub fn content(&mut self) -> io::Result<(&mut File, u64)> {
        self.0.rewind()?;
        let len = self.0.metadata()?.len();
        Ok((&mut self.0, len))
    }

    /// Stable on-volume identity of this held handle.
    pub fn identity(&self) -> io::Result<String> {
        super::file_identity_of(&self.0)
    }

    /// Removes this very file, also a read-only one, as `std::fs::remove_file` does; its name is gone when this
    /// is dropped. After an error nothing has happened.
    pub fn remove(&self) -> io::Result<()> {
        let flags = FILE_DISPOSITION_FLAG_DELETE | FILE_DISPOSITION_FLAG_POSIX_SEMANTICS | FILE_DISPOSITION_FLAG_IGNORE_READONLY_ATTRIBUTE;
        let removed = self.set(FileDispositionInfoEx, &FILE_DISPOSITION_INFO_EX { Flags: flags });
        // FAT, exFAT and many shares know the older call only.
        const OLDER: [u32; 3] = [ERROR_INVALID_FUNCTION, ERROR_NOT_SUPPORTED, ERROR_INVALID_PARAMETER];
        match removed {
            Err(e) if e.raw_os_error().is_some_and(|code| OLDER.contains(&(code as u32))) => self.remove_by_the_older_call(),
            done => done,
        }
    }

    pub(super) fn remove_by_the_older_call(&self) -> io::Result<()> {
        self.set(FileDispositionInfo, &FILE_DISPOSITION_INFO { DeleteFile: true })
    }

    /// `info` has to be the structure that belongs to `class`.
    fn set<T>(&self, class: FILE_INFO_BY_HANDLE_CLASS, info: &T) -> io::Result<()> {
        // SAFETY: the handle is open as long as `self`; `info` is readable for the size passed with it and
        // lives past the call, which only reads it.
        check(unsafe { SetFileInformationByHandle(self.0.as_raw_handle(), class, (&raw const *info).cast(), size_of::<T>() as u32) })
    }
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
