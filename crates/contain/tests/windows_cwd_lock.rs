//! The folder-in-use probe (`contain::windows::probe_folder`, design 2.1, 3.4), Windows only.
//! Started as the K1v V3 probe: a directory that is some process's current directory (or contains
//! one, or contains a file it holds open without `FILE_SHARE_DELETE`) cannot be renamed or
//! removed, so "rename away and back" detects an occupied workspace.
#![cfg(windows)]
#![deny(clippy::undocumented_unsafe_blocks)]

use std::fs;
use std::os::windows::io::AsRawHandle;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::Duration;

use contain::common::DirUse;
use contain::windows::{CREATE_NO_WINDOW, CREATE_SUSPENDED, Job, Process, probe_folder};

struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Scratch {
        let dir = std::env::temp_dir().join(format!("contain-v3-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        Scratch(dir)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// A process that sits in `cwd` for up to a minute; optionally redirects its output into `log`.
/// It runs in its own kill-on-close Job so the test can end it and its ping together.
fn occupant(cwd: &Path, log: Option<&Path>) -> (Child, Job) {
    let script = match log {
        Some(log) => format!("ping -n 60 127.0.0.1 > \"{}\"", log.display()),
        None => "ping -n 60 127.0.0.1 >nul".to_string(),
    };
    let child = Command::new("cmd.exe")
        // raw_arg: cmd does not understand the \" escaping Rust would apply to the quoted path.
        .raw_arg(format!("/d /c {script}"))
        .current_dir(cwd)
        .creation_flags(CREATE_NO_WINDOW | CREATE_SUSPENDED)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn the occupant");
    let job = Job::new().unwrap();
    job.adopt_suspended(&Process::from_raw_pinned(child.as_raw_handle(), child.id()).unwrap()).unwrap();
    // Let cmd start ping (ping inherits the same current directory).
    for _ in 0..100 {
        if job.process_ids().unwrap().len() >= 2 {
            break;
        }
        thread::sleep(Duration::from_millis(50));
    }
    thread::sleep(Duration::from_millis(200));
    (child, job)
}

fn probe(dir: &Path) -> DirUse {
    probe_folder(dir).expect("the probe puts the folder back")
}

/// Ends the occupant and everything it started (its Job), then reaps it.
fn finish((mut child, job): (Child, Job)) {
    job.terminate(1).unwrap();
    child.wait().unwrap();
    assert!(job.wait_empty(Duration::from_secs(5)).unwrap());
}

fn wait_free(dir: &Path) -> bool {
    for _ in 0..100 {
        if probe(dir) == DirUse::Idle {
            return true;
        }
        thread::sleep(Duration::from_millis(100));
    }
    false
}

#[test]
fn a_free_folder_is_idle_and_left_in_place_and_a_missing_one_is_missing() {
    let root = Scratch::new("free");
    let d = root.0.join("ws");
    fs::create_dir_all(d.join("sub")).unwrap();
    fs::write(d.join("sub").join("f.txt"), "x").unwrap();
    assert_eq!(probe(&d), DirUse::Idle);
    assert_eq!(fs::read_to_string(d.join("sub").join("f.txt")).unwrap(), "x", "the folder is back with its contents");
    let names: Vec<_> = fs::read_dir(&root.0).unwrap().map(|e| e.unwrap().file_name()).collect();
    assert_eq!(names, vec![std::ffi::OsString::from("ws")], "no probe leftovers");

    let gone = root.0.join("gone");
    assert_eq!(probe(&gone), DirUse::Missing(gone.clone()));
}

#[test]
fn a_directory_that_is_a_current_directory_cannot_be_renamed_or_removed() {
    let root = Scratch::new("cwd");
    let d = root.0.join("ws");
    fs::create_dir(&d).unwrap();
    let occupant = occupant(&d, None);

    let probed = probe(&d);
    let removed = fs::remove_dir(&d);
    eprintln!("V3 cwd=D: probe -> {probed:?}; remove_dir -> {removed:?}");
    assert!(probed.in_use(), "an occupied directory is in use");
    assert_eq!(probed, DirUse::InUse { pids: vec![] }, "Windows cannot name the holder");
    assert!(removed.is_err(), "remove_dir of an occupied directory must fail");
    assert!(d.is_dir());

    finish(occupant);
    assert!(wait_free(&d), "after the occupant is gone the probe succeeds");
}

#[test]
fn a_current_directory_below_the_workspace_also_blocks_renaming_the_workspace() {
    let root = Scratch::new("sub");
    let d = root.0.join("ws");
    let sub = d.join("a").join("b");
    fs::create_dir_all(&sub).unwrap();
    fs::write(d.join("f.txt"), "x").unwrap();
    let occupant = occupant(&sub, None);

    let probed = probe(&d);
    eprintln!("V3 cwd=D\\a\\b: probe D -> {probed:?}");
    assert!(probed.in_use(), "a directory with an occupied descendant is in use");

    // What a blind remove_dir_all does to such a tree: it fails; report what it took first.
    let removed = fs::remove_dir_all(&d);
    eprintln!("V3 cwd=D\\a\\b: remove_dir_all D -> {removed:?}; f.txt survived: {}; D survived: {}", d.join("f.txt").exists(), d.exists());
    assert!(removed.is_err(), "remove_dir_all cannot remove the occupied directory");

    finish(occupant);
    assert!(wait_free(&d), "after the occupant is gone the probe succeeds");
}

/// An open file inside the workspace blocks the probe when it was opened without
/// `FILE_SHARE_DELETE`. The other two cases (opened with `FILE_SHARE_DELETE`, a cmd `>` writer)
/// are printed as observations only: they are not what the design relies on.
#[test]
fn an_open_file_without_share_delete_blocks_renaming_the_workspace() {
    use std::os::windows::fs::OpenOptionsExt;
    const FILE_SHARE_READ: u32 = 1;
    const FILE_SHARE_WRITE: u32 = 2;
    const FILE_SHARE_DELETE: u32 = 4;

    let root = Scratch::new("file");
    let d = root.0.join("ws");
    fs::create_dir(&d).unwrap();

    let held = fs::OpenOptions::new()
        .create(true)
        .truncate(true)
        .write(true)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .open(d.join("no-share-delete.log"))
        .unwrap();
    let probed = probe(&d);
    eprintln!("V3 file open without FILE_SHARE_DELETE: probe D -> {probed:?}");
    assert!(probed.in_use(), "a file opened without FILE_SHARE_DELETE blocks the rename");
    drop(held);
    assert!(wait_free(&d));

    let shared = fs::OpenOptions::new()
        .create(true)
        .truncate(true)
        .write(true)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
        .open(d.join("share-delete.log"))
        .unwrap();
    let probed = probe(&d);
    eprintln!("V3 file open with FILE_SHARE_DELETE (observation only): probe D -> {probed:?}");
    drop(shared);
    assert!(wait_free(&d));

    // A real writer: cmd redirecting ping's output into D, its current directory elsewhere.
    let occupant = occupant(&root.0, Some(&d.join("out.log")));
    let probed = probe(&d);
    eprintln!("V3 cmd `>` redirect into D (observation only): probe D -> {probed:?}; writer pids: {:?}", occupant.1.process_ids().unwrap());
    finish(occupant);
    assert!(wait_free(&d), "after the occupant is gone the probe succeeds");
}
