//! When an entry of a folder was changed last, as the file system itself keeps it. Unlike the time of the last write,
//! no program sets that one back by the way: `SetFileTime`, and so every tool that restores times, changes it.

use std::fs::{File, Metadata, OpenOptions};
use std::io;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::AsRawHandle;
use std::path::Path;

use windows_sys::Win32::Storage::FileSystem::{
    FILE_BASIC_INFO, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FileBasicInfo, GetFileInformationByHandleEx,
};

use super::check;

/// What `fs::symlink_metadata` tells of `path`, and the time of its last change in units of 100 ns; 0 on a file system
/// that keeps none (FAT). It is opened once, as `symlink_metadata` does it: without any access right, and a link as itself.
pub fn metadata_and_change(path: &Path) -> io::Result<(Metadata, i64)> {
    let flags = FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT;
    let file: File = OpenOptions::new().access_mode(0).custom_flags(flags).open(path)?;
    let mut info = FILE_BASIC_INFO::default();
    // SAFETY: `file` keeps the handle open during the call; `info` is writable for the size passed with it, and is what
    // `FileBasicInfo` asks for.
    check(unsafe {
        GetFileInformationByHandleEx(file.as_raw_handle(), FileBasicInfo, (&raw mut info).cast(), size_of::<FILE_BASIC_INFO>() as u32)
    })?;
    Ok((file.metadata()?, info.ChangeTime))
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::time::Duration;

    use super::*;

    #[test]
    fn a_write_that_sets_the_time_back_shows() {
        let path = std::env::temp_dir().join(format!("af-changed-{}", std::process::id()));
        fs::write(&path, "one").unwrap();
        let (old, before) = metadata_and_change(&path).unwrap();
        assert_eq!(metadata_and_change(&path).unwrap().1, before);
        std::thread::sleep(Duration::from_millis(20));
        fs::write(&path, "two").unwrap();
        File::options().write(true).open(&path).unwrap().set_modified(old.modified().unwrap()).unwrap();
        let (new, after) = metadata_and_change(&path).unwrap();
        fs::remove_file(&path).unwrap();
        assert_eq!((new.len(), new.modified().unwrap()), (old.len(), old.modified().unwrap()));
        assert!(new.is_file() && after > before);
    }
}
