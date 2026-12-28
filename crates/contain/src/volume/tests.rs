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

fn exists_error(from: &Path, to: &Path) {
    let error = rename_no_replace(from, to).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::AlreadyExists, "{error:?}");
}

#[test]
fn a_rename_takes_a_free_name() {
    let scratch = Scratch::new();
    let (a, b) = (scratch.0.join("a"), scratch.0.join("b"));
    fs::write(&a, "content").unwrap();
    rename_no_replace(&a, &b).unwrap();
    assert_eq!(fs::read(&b).unwrap(), b"content");
    assert_eq!(fs::read_dir(&scratch.0).unwrap().count(), 1);
}

/// Whatever has the name keeps it, and the file keeps its own.
#[test]
fn a_rename_never_replaces() {
    let scratch = Scratch::new();
    let (a, b, dir) = (scratch.0.join("a"), scratch.0.join("b"), scratch.0.join("dir"));
    fs::create_dir(&dir).unwrap();
    for (mine, theirs) in [("mine", "theirs"), ("mine", ""), ("", "theirs"), ("", ""), ("same", "same")] {
        fs::write(&a, mine).unwrap();
        fs::write(&b, theirs).unwrap();
        exists_error(&a, &b);
        assert_eq!((fs::read_to_string(&a).unwrap(), fs::read_to_string(&b).unwrap()), (mine.into(), theirs.into()));
    }
    // An empty folder too, which a POSIX rename of a folder would replace.
    exists_error(&a, &dir);
    let other = scratch.0.join("other");
    fs::create_dir(&other).unwrap();
    fs::write(other.join("inside"), "x").unwrap();
    exists_error(&other, &dir);
    exists_error(&other, &b);
    assert!(a.is_file() && dir.is_dir() && other.join("inside").is_file());
    assert_eq!(fs::read_dir(&dir).unwrap().count(), 0);
    // A name in use by an open file, and one that is read-only.
    let held = fs::File::open(&b).unwrap();
    exists_error(&a, &b);
    drop(held);
    let mut read_only = fs::metadata(&b).unwrap().permissions();
    let before = read_only.clone();
    read_only.set_readonly(true);
    fs::set_permissions(&b, read_only).unwrap();
    exists_error(&a, &b);
    fs::set_permissions(&b, before).unwrap();
}

#[cfg(unix)]
#[test]
fn a_link_that_leads_nowhere_keeps_its_name() {
    let scratch = Scratch::new();
    let (a, link) = (scratch.0.join("a"), scratch.0.join("link"));
    fs::write(&a, "mine").unwrap();
    std::os::unix::fs::symlink("nowhere", &link).unwrap();
    exists_error(&a, &link);
    assert_eq!(fs::read_link(&link).unwrap(), Path::new("nowhere"));
    assert_eq!(fs::read(&a).unwrap(), b"mine");
}

#[test]
fn a_missing_source_or_folder_is_an_error() {
    let scratch = Scratch::new();
    let (a, b) = (scratch.0.join("a"), scratch.0.join("b"));
    assert_eq!(rename_no_replace(&a, &b).unwrap_err().kind(), io::ErrorKind::NotFound);
    assert!(!b.exists());
    fs::write(&a, "x").unwrap();
    assert_eq!(rename_no_replace(&a, &scratch.0.join("no/b")).unwrap_err().kind(), io::ErrorKind::NotFound);
    assert_eq!(rename_no_replace(&a, Path::new("nul\0inside")).unwrap_err().kind(), io::ErrorKind::InvalidInput);
    assert_eq!(fs::read(&a).unwrap(), b"x");
}

#[test]
fn a_folder_is_renamed_with_what_is_in_it() {
    let scratch = Scratch::new();
    let (a, b) = (scratch.0.join("a"), scratch.0.join("b"));
    fs::create_dir(&a).unwrap();
    fs::write(a.join("inside"), "x").unwrap();
    rename_no_replace(&a, &b).unwrap();
    assert!(!a.exists());
    assert_eq!(fs::read(b.join("inside")).unwrap(), b"x");
}

/// What a program writes into a file it has open lands under the new name.
#[test]
fn an_open_handle_follows_the_file() {
    use std::io::Write;
    let scratch = Scratch::new();
    let (a, b) = (scratch.0.join("a"), scratch.0.join("b"));
    fs::write(&a, "one").unwrap();
    let mut held = fs::OpenOptions::new().append(true).open(&a).unwrap();
    rename_no_replace(&a, &b).unwrap();
    held.write_all(b" two").unwrap();
    drop(held);
    assert_eq!(fs::read(&b).unwrap(), b"one two");
}

/// Of many that want one name, one gets it, and nobody's file is lost.
#[test]
fn only_one_of_many_gets_the_name() {
    let scratch = Scratch::new();
    let target = scratch.0.join("target");
    let start = std::sync::Barrier::new(8);
    let won: Vec<bool> = std::thread::scope(|scope| {
        let threads: Vec<_> = (0..8)
            .map(|i| {
                let (mine, target, start) = (scratch.0.join(format!("m{i}")), &target, &start);
                fs::write(&mine, i.to_string()).unwrap();
                scope.spawn(move || {
                    start.wait();
                    rename_no_replace(&mine, target).is_ok()
                })
            })
            .collect();
        threads.into_iter().map(|t| t.join().unwrap()).collect()
    });
    assert_eq!(won.iter().filter(|w| **w).count(), 1, "{won:?}");
    let winner = won.iter().position(|w| *w).unwrap();
    assert_eq!(fs::read_to_string(&target).unwrap(), winner.to_string());
    assert_eq!(fs::read_dir(&scratch.0).unwrap().count(), 8);
}

#[test]
fn long_and_unusual_names_are_renamed() {
    let scratch = Scratch::new();
    let mut dir = scratch.0.join("空 格 é");
    for _ in 0..6 {
        dir.push("d".repeat(50));
    }
    fs::create_dir_all(&dir).unwrap();
    let (a, b) = (dir.join("甲 a.txt"), dir.join(".b é"));
    fs::write(&a, "x").unwrap();
    rename_no_replace(&a, &b).unwrap();
    assert_eq!(fs::read(&b).unwrap(), b"x");
    fs::write(&a, "y").unwrap();
    exists_error(&a, &b);
}

/// Where there is a second volume to try: the temporary folder (often `C:`, with the build on `D:`), or
/// `/dev/shm`.
#[cfg(any(windows, target_os = "linux"))]
#[test]
fn another_volume_is_an_error_and_not_a_copy() {
    let scratch = Scratch::new();
    let a = scratch.0.join("a");
    fs::write(&a, "x").unwrap();
    #[cfg(windows)]
    let (volume, elsewhere) = {
        let root = |path: &Path| fs::canonicalize(path).unwrap().components().next().unwrap().as_os_str().to_ascii_lowercase();
        let temp = std::env::temp_dir();
        (temp.clone(), root(&temp) != root(&a))
    };
    #[cfg(target_os = "linux")]
    let (volume, elsewhere) = {
        use std::os::unix::fs::MetadataExt;
        let shm = Path::new("/dev/shm");
        (shm.to_path_buf(), fs::metadata(shm).is_ok_and(|m| m.dev() != fs::metadata(&a).unwrap().dev()))
    };
    if elsewhere {
        let other = volume.join(format!("af-volume-{}", std::process::id()));
        let result = rename_no_replace(&a, &other);
        let copied = fs::remove_file(&other).is_ok();
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::CrossesDevices);
        assert!(!copied);
    }
    assert_eq!(fs::read(&a).unwrap(), b"x");
}

/// The errors that mean "cannot do that here", as the systems report them.
#[test]
fn the_codes_for_unsupported_are_known() {
    #[cfg(windows)]
    let codes = [1, 50];
    #[cfg(target_os = "linux")]
    let codes = [libc::EINVAL, libc::ENOSYS, libc::EOPNOTSUPP];
    #[cfg(target_os = "macos")]
    let codes = [libc::ENOTSUP, libc::EINVAL, libc::ENOSYS];
    assert!(codes.iter().all(|code| sys::NO_SUCH_RENAME.contains(code)));
    let kind = |code: &i32| io::Error::from_raw_os_error(*code).kind();
    assert!(sys::NO_SUCH_RENAME.iter().all(|code| !matches!(kind(code), io::ErrorKind::AlreadyExists | io::ErrorKind::NotFound)));
}

#[test]
fn a_folder_is_the_same_one_until_it_is_made_again() {
    let scratch = Scratch::new();
    let folder = scratch.0.join("entry");
    let mut seen = std::collections::HashSet::new();
    for n in 0..30 {
        fs::create_dir(&folder).unwrap();
        let is = match folder_identity(&folder) {
            // A disk that keeps no such thing says so, and never gives a number that is good for two.
            Err(e) if e.kind() == io::ErrorKind::Unsupported => return eprintln!("SKIPPED: {e}"),
            is => is.unwrap(),
        };
        fs::write(folder.join("gitdir"), "x").unwrap();
        fs::write(folder.join("locked"), "x").unwrap();
        fs::remove_file(folder.join("locked")).unwrap();
        fs::rename(&folder, scratch.0.join("away")).unwrap();
        fs::rename(scratch.0.join("away"), &folder).unwrap();
        assert_eq!(folder_identity(&folder).unwrap(), is, "{n}");
        // The number may come again at once, and so may the name; together with the time they do not, once the clock of
        // the disk has gone on.
        let probe = scratch.0.join("probe");
        let made = fs::metadata(&folder).unwrap().created().unwrap();
        loop {
            fs::create_dir(&probe).unwrap();
            let now = fs::metadata(&probe).unwrap().created().unwrap();
            fs::remove_dir(&probe).unwrap();
            if now != made {
                break;
            }
        }
        fs::remove_dir_all(&folder).unwrap();
        assert!(seen.insert(is), "{n}");
    }
}

#[test]
fn only_a_folder_has_an_identity() {
    let scratch = Scratch::new();
    let (file, link) = (scratch.0.join("file"), scratch.0.join("link"));
    fs::write(&file, "x").unwrap();
    assert_eq!(folder_identity(&file).unwrap_err().kind(), io::ErrorKind::NotADirectory);
    assert_eq!(folder_identity(&scratch.0.join("gone")).unwrap_err().kind(), io::ErrorKind::NotFound);
    #[cfg(unix)]
    std::os::unix::fs::symlink(&scratch.0, &link).unwrap();
    #[cfg(windows)]
    if std::os::windows::fs::symlink_dir(&scratch.0, &link).is_err() {
        return eprintln!("SKIPPED links: no right to make one");
    }
    assert_eq!(folder_identity(&link).unwrap_err().kind(), io::ErrorKind::NotADirectory);
}
