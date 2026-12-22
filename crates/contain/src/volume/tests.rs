use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};

use super::*;

/// The folder of the test program: it is on a real disk that is not empty.
fn build_dir() -> PathBuf {
    std::env::current_exe().unwrap().parent().unwrap().to_path_buf()
}

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Scratch {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let name = format!("af-volume-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed));
        let dir = build_dir().join(name);
        fs::create_dir(&dir).unwrap();
        Scratch(dir)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn the_type_name_decides_hard_links() {
    for name in ["NTFS", "ntfs", "apfs", "hfs", "ext", "xfs", "btrfs", "f2fs", "zfs", "tmpfs", "overlay"] {
        assert_eq!(HardLinks::by_type(name), HardLinks::Supported, "{name}");
    }
    for name in ["FAT", "FAT12", "FAT16", "FAT32", "exFAT", "msdos", "vfat", "exfat"] {
        assert_eq!(HardLinks::by_type(name), HardLinks::Unsupported, "{name}");
    }
    for name in ["ReFS", "CDFS", "UDF", "smbfs", "nfs", "fuse", "macfuse", "cifs", "smb2", "9p", "0x1234", "", "ntfs "] {
        assert_eq!(HardLinks::by_type(name), HardLinks::Unknown, "{name}");
    }
}

#[test]
fn a_real_folder_reports_its_volume() {
    let dir = build_dir();
    let info = volume_info(&dir).unwrap();
    // The volume holds at least this program, so what is free is less than its size.
    assert!(info.free_bytes > 0 && info.free_bytes < sys::total(&dir), "{info:?} of {}", sys::total(&dir));
    assert!(!info.fs_type.is_empty() && !info.fs_type.contains('\0'), "{info:?}");
    assert_eq!(info.hard_links, HardLinks::by_type(&info.fs_type));
}

/// What the type promises holds on the volume the tests run on.
#[test]
fn the_answer_agrees_with_a_real_link() {
    let scratch = Scratch::new();
    let (a, b) = (scratch.0.join("a"), scratch.0.join("b"));
    fs::write(&a, "x").unwrap();
    let linked = fs::hard_link(&a, &b).is_ok();
    let info = volume_info(&scratch.0).unwrap();
    match info.hard_links {
        HardLinks::Supported => assert!(linked, "{info:?}"),
        HardLinks::Unsupported => assert!(!linked, "{info:?}"),
        HardLinks::Unknown => {}
    }
}

#[test]
fn only_an_existing_folder_is_accepted() {
    let scratch = Scratch::new();
    let missing = volume_info(&scratch.0.join("missing")).unwrap_err();
    assert_eq!(missing.kind(), io::ErrorKind::NotFound);
    let file = scratch.0.join("file");
    fs::write(&file, "x").unwrap();
    assert_eq!(volume_info(&file).unwrap_err().kind(), io::ErrorKind::NotADirectory);
    assert!(volume_info(Path::new("nul\0inside")).is_err());
}

/// Asking changes nothing in the folder, and names with spaces, other scripts and more than 260
/// characters work.
#[test]
fn long_and_unusual_names_work_and_nothing_is_written() {
    let scratch = Scratch::new();
    let mut dir = scratch.0.join("空 格 é");
    for _ in 0..6 {
        dir.push("d".repeat(50));
    }
    fs::create_dir_all(&dir).unwrap();
    assert!(dir.as_os_str().len() > 300);
    let info = volume_info(&dir).unwrap();
    assert_eq!(info.fs_type, volume_info(&scratch.0).unwrap().fs_type);
    assert_eq!(fs::read_dir(&dir).unwrap().count(), 0);
}

#[cfg(target_os = "linux")]
#[test]
fn linux_magic_numbers_have_names() {
    for (magic, name) in [(0xef53, "ext"), (0x4d44, "vfat"), (0x2011_bab0, "exfat"), (0x6573_5546, "fuse"), (0x1234, "0x1234")] {
        assert_eq!(linux::type_name(magic), name);
    }
    // Sign-extended from a 32-bit field.
    assert_eq!(linux::type_name(0xffff_ffff_9123_683e), "btrfs");
}
