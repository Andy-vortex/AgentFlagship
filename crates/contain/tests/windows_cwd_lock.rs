//! K1v V3 (design `stage1-process-containment.md` 9.1): on Windows a directory that is some
//! process's current directory (or contains one, or contains a file it holds open) cannot be
//! renamed or removed, so "rename away and back" detects an occupied workspace (2.1, 3.4).
#![cfg(windows)]
#![deny(clippy::undocumented_unsafe_blocks)]

mod support;

use std::fs;
use std::os::windows::io::AsRawHandle;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::Duration;

use support::win::{self, Job};
use windows_sys::Win32::System::Threading::{CREATE_NO_WINDOW, CREATE_SUSPENDED};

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
    let job = Job::kill_on_close().unwrap();
    job.assign(child.as_raw_handle()).unwrap();
    win::resume_only_thread(child.id()).unwrap();
    // Let cmd start ping (ping inherits the same current directory).
    for _ in 0..100 {
        if job.pids().unwrap().len() >= 2 {
            break;
        }
        thread::sleep(Duration::from_millis(50));
    }
    thread::sleep(Duration::from_millis(200));
    (child, job)
}

/// The probe of 2.1: rename to a sibling and straight back; `Err` means "occupied".
fn rename_probe(dir: &Path) -> std::io::Result<()> {
    let aside = dir.with_extension("probe");
    fs::rename(dir, &aside)?;
    fs::rename(&aside, dir)
}

/// Ends the occupant and everything it started (its Job), then reaps it.
fn finish((mut child, job): (Child, Job)) {
    job.terminate(1).unwrap();
    child.wait().unwrap();
    for _ in 0..100 {
        if job.accounting().unwrap().ActiveProcesses == 0 {
            break;
        }
        thread::sleep(Duration::from_millis(50));
    }
}

fn wait_free(dir: &Path) -> bool {
    for _ in 0..100 {
        if rename_probe(dir).is_ok() {
            return true;
        }
        thread::sleep(Duration::from_millis(100));
    }
    false
}

#[test]
fn a_directory_that_is_a_current_directory_cannot_be_renamed_or_removed() {
    let root = Scratch::new("cwd");
    let d = root.0.join("ws");
    fs::create_dir(&d).unwrap();
    let occupant = occupant(&d, None);

    let renamed = rename_probe(&d);
    let removed = fs::remove_dir(&d);
    eprintln!("V3 cwd=D: rename -> {renamed:?}; remove_dir -> {removed:?}");
    assert!(renamed.is_err(), "rename of an occupied directory must fail");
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

    let renamed = rename_probe(&d);
    eprintln!("V3 cwd=D\\a\\b: rename D -> {renamed:?}");
    assert!(renamed.is_err(), "rename of a directory with an occupied descendant must fail");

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
    let renamed = rename_probe(&d);
    eprintln!("V3 file open without FILE_SHARE_DELETE: rename D -> {renamed:?}");
    assert!(renamed.is_err(), "a file opened without FILE_SHARE_DELETE blocks the rename");
    drop(held);
    assert!(wait_free(&d));

    let shared = fs::OpenOptions::new()
        .create(true)
        .truncate(true)
        .write(true)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
        .open(d.join("share-delete.log"))
        .unwrap();
    let renamed = rename_probe(&d);
    eprintln!("V3 file open with FILE_SHARE_DELETE (observation only): rename D -> {renamed:?}");
    drop(shared);
    assert!(wait_free(&d));

    // A real writer: cmd redirecting ping's output into D, its current directory elsewhere.
    let occupant = occupant(&root.0, Some(&d.join("out.log")));
    let renamed = rename_probe(&d);
    eprintln!(
        "V3 cmd `>` redirect into D (observation only): rename D -> {renamed:?}; writer running: {:?}",
        win::names(&occupant.1.pids().unwrap())
    );
    finish(occupant);
    assert!(wait_free(&d), "after the occupant is gone the probe succeeds");
}
