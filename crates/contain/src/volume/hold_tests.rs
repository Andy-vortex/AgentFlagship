//! [`hold`]: what others can do with a file while it is held, and that this very file is the one removed.

use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::os::windows::fs::OpenOptionsExt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};

use super::windows::Held;
use super::*;

const READ: u32 = 1;
const WRITE: u32 = 2;
const DELETE: u32 = 4;
const IN_USE: Option<i32> = Some(32);

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Scratch {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let name = format!("af-hold-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed));
        let dir = std::env::current_exe().unwrap().parent().unwrap().join(name);
        fs::create_dir(&dir).unwrap();
        Scratch(dir)
    }

    fn file(&self, name: &str) -> PathBuf {
        let path = self.0.join(name);
        fs::write(&path, "content").unwrap();
        path
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn held(path: &Path) -> Held {
    hold(path).unwrap().unwrap()
}

#[test]
fn others_can_read_a_held_file_and_nothing_else() {
    let scratch = Scratch::new();
    let path = scratch.file("a");
    let mut mine = held(&path);
    assert_eq!(fs::read(&path).unwrap(), b"content");
    // As generous as a program can be about what others do.
    let open = |write: bool| OpenOptions::new().read(!write).write(write).share_mode(READ | WRITE | DELETE).open(&path);
    assert!(open(false).is_ok());
    assert_eq!(open(true).unwrap_err().raw_os_error(), IN_USE);
    assert_eq!(OpenOptions::new().append(true).open(&path).unwrap_err().raw_os_error(), IN_USE);
    assert_eq!(fs::rename(&path, scratch.0.join("b")).unwrap_err().raw_os_error(), IN_USE);
    assert_eq!(fs::remove_file(&path).unwrap_err().raw_os_error(), IN_USE);
    for _ in 0..2 {
        let (file, len) = mine.content().unwrap();
        let mut text = String::new();
        file.read_to_string(&mut text).unwrap();
        assert_eq!((text.as_str(), len), ("content", 7));
    }
    // Let go without a word: nothing has happened to it.
    drop(mine);
    open(true).unwrap().write_all(b"CONTENT").unwrap();
    assert_eq!(fs::read(&path).unwrap(), b"CONTENT");
}

#[test]
fn a_file_that_somebody_can_write_in_is_not_held() {
    let scratch = Scratch::new();
    let path = scratch.file("a");
    let open = |options: &mut OpenOptions, share: u32| options.share_mode(share).open(&path).unwrap();
    let writer = open(OpenOptions::new().append(true), READ | WRITE | DELETE);
    assert_eq!(hold(&path).unwrap_err().raw_os_error(), IN_USE);
    drop(writer);
    // One that only reads, but lets nobody delete it.
    let reader = open(OpenOptions::new().read(true), READ | WRITE);
    assert_eq!(hold(&path).unwrap_err().raw_os_error(), IN_USE);
    drop(reader);
    for share in [READ | DELETE, READ | WRITE | DELETE] {
        let reader = open(OpenOptions::new().read(true), share);
        drop(held(&path));
        drop(reader);
    }
}

/// Also with the call for file systems that do not know the newer one.
#[test]
fn the_held_file_is_the_one_removed() {
    let scratch = Scratch::new();
    for older in [false, true] {
        let (path, other) = (scratch.file("a"), scratch.0.join("other"));
        fs::hard_link(&path, &other).unwrap();
        let mine = held(&path);
        if older { mine.remove_by_the_older_call() } else { mine.remove() }.unwrap();
        drop(mine);
        assert!(!path.exists(), "older: {older}");
        // Only the name that was asked for.
        assert_eq!(fs::read(&other).unwrap(), b"content");
        fs::remove_file(&other).unwrap();
    }
}

#[test]
fn a_file_somebody_reads_is_removed_and_its_name_is_free_at_once() {
    let scratch = Scratch::new();
    let path = scratch.file("a");
    let mut reader = File::open(&path).unwrap();
    let mine = held(&path);
    mine.remove().unwrap();
    drop(mine);
    assert_eq!(fs::read_dir(&scratch.0).unwrap().count(), 0);
    let mut text = String::new();
    reader.read_to_string(&mut text).unwrap();
    assert_eq!(text, "content");
}

/// As `std::fs::remove_file` does.
#[test]
fn a_read_only_file_and_one_with_a_long_name_are_removed() {
    let scratch = Scratch::new();
    let mut dir = scratch.0.join("空 格 é");
    for _ in 0..6 {
        dir.push("d".repeat(50));
    }
    fs::create_dir_all(&dir).unwrap();
    for path in [scratch.0.join("read-only"), dir.join("甲 a.txt")] {
        fs::write(&path, "x").unwrap();
        let mut permissions = fs::metadata(&path).unwrap().permissions();
        permissions.set_readonly(true);
        fs::set_permissions(&path, permissions).unwrap();
        let mine = held(&path);
        mine.remove().unwrap();
        drop(mine);
        assert!(!path.exists(), "{}", path.display());
    }
}

/// None of them looks like a file in use, for which a caller would wait.
#[test]
fn only_a_regular_file_is_held() {
    let scratch = Scratch::new();
    let kind = |path: &Path| hold(path).unwrap_err().kind();
    assert_eq!(kind(&scratch.0), io::ErrorKind::InvalidInput);
    assert_eq!(kind(&scratch.0.join("missing")), io::ErrorKind::NotFound);
    let (file, link) = (scratch.file("a"), scratch.0.join("link"));
    // Needs a right that not everybody has.
    if std::os::windows::fs::symlink_file(&file, &link).is_ok() {
        assert_eq!(kind(&link), io::ErrorKind::InvalidInput);
    }
}
