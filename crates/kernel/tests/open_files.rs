//! The limit on open files of the finished kernel, started as macOS starts a program from the desktop:
//! with a soft limit of 256. Its CLI scan runs a stand-in, which tells what a child gets.

#![cfg(unix)]
#![forbid(unsafe_code)]

use std::io::{Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

/// Only against a hanging test; says nothing about how fast the kernel is.
const HANG_GUARD: Duration = Duration::from_secs(60);

struct TempRoot(PathBuf);

impl Drop for TempRoot {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The kernel this test started; ended with it.
struct Kernel(Child);

impl Drop for Kernel {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// How many files the process has open.
fn open_files_of(pid: u32) -> usize {
    if cfg!(target_os = "linux") {
        return std::fs::read_dir(format!("/proc/{pid}/fd")).unwrap().count();
    }
    let out = Command::new("/usr/sbin/lsof").args(["-n", "-P", "-F", "f", "-p", &pid.to_string()]).output().unwrap();
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    text.lines().filter(|l| l.strip_prefix('f').is_some_and(|n| n.parse::<u32>().is_ok())).count()
}

/// A folder for one kernel, with the stand-in on its PATH.
struct Place {
    root: TempRoot,
    home: PathBuf,
}

impl Place {
    fn new(name: &str) -> Place {
        let root = TempRoot(std::env::temp_dir().join(format!("af-open-files-{name}-{}", std::process::id())));
        let _ = std::fs::remove_dir_all(&root.0);
        for dir in ["home", "workspace", "tmp", "bin"] {
            std::fs::create_dir_all(root.0.join(dir)).unwrap();
        }
        let stand_in = root.0.join("bin").join("claude");
        std::fs::write(&stand_in, "#!/bin/sh\nulimit -Sn > \"$HOME/child-limit\"\necho 1.0.0\n").unwrap();
        std::fs::set_permissions(&stand_in, std::fs::Permissions::from_mode(0o755)).unwrap();
        Place { home: root.0.join("home"), root }
    }

    fn kernel(&self, args: &[&std::ffi::OsStr]) -> Kernel {
        let child = Command::new("/bin/sh")
            .args(["-c", "ulimit -Sn 256 && ulimit -Hn 4096 && exec \"$0\" \"$@\"", env!("CARGO_BIN_EXE_agentflagship-kernel")])
            .args(args)
            .env_clear()
            .env("PATH", self.root.0.join("bin"))
            .env("HOME", &self.home)
            .env("PORT", "0")
            .env("AGENT_OFFICE_WORKSPACE", self.root.0.join("workspace"))
            .env("TMPDIR", self.root.0.join("tmp"))
            .current_dir(&self.root.0)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        Kernel(child)
    }

    /// What the log says the limit was raised to, and what a child got.
    fn check_raised(&self) {
        let lines = std::fs::read_to_string(self.home.join(".agenthub").join("logs").join("kernel.log")).unwrap();
        let line = lines.lines().find(|l| l.contains("打开文件数的上限")).unwrap_or_else(|| panic!("no word of the limit: {lines}"));
        let line: serde_json::Value = serde_json::from_str(line).unwrap();
        assert_eq!((&line["fields"]["before"], &line["fields"]["after"]), (&256.into(), &1024.into()), "{line}");
        assert_eq!(&line["fields"]["hard"], &4096, "{line}");
        let child_limit = std::fs::read_to_string(self.home.join("child-limit")).expect("the scan runs the stand-in");
        assert_eq!(child_limit.trim(), "1024", "what a child of the kernel gets");
    }
}

impl Kernel {
    fn until(&mut self, what: &str, done: impl Fn() -> bool) {
        let start = Instant::now();
        while !done() {
            if let Some(status) = self.0.try_wait().unwrap() {
                let mut stderr = String::new();
                let _ = self.0.stderr.take().unwrap().read_to_string(&mut stderr);
                panic!("the kernel ended ({status}): {stderr}");
            }
            assert!(start.elapsed() < HANG_GUARD, "the kernel does not {what}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn ends_with_its_input(mut self) {
        drop(self.0.stdin.take());
        let start = Instant::now();
        while self.0.try_wait().unwrap().is_none() {
            assert!(start.elapsed() < HANG_GUARD, "the kernel does not end");
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

#[test]
fn the_kernel_starts_with_256_and_raises_it_for_itself_and_its_children() {
    let place = Place::new("http");
    let ready = place.root.0.join("ready.json");
    let mut kernel = place.kernel(&["--ready-file".as_ref(), ready.as_os_str(), "--exit-when-stdin-closes".as_ref()]);
    kernel.until("get ready", || ready.exists());

    let idle = open_files_of(kernel.0.id());
    // Past the capture of the test harness: the figure belongs into the log although the test passes.
    let mut log = std::io::stderr().lock();
    let _ = writeln!(log, "open files: the kernel alone, just started: {idle}");
    drop(log);
    assert!((3..=64).contains(&idle), "the kernel alone has {idle} files open");
    place.check_raised();
    kernel.ends_with_its_input();
}

/// `dispatch_worker` starts members in this process, the same way as its scan starts the stand-in.
#[test]
fn the_mcp_process_raises_it_too() {
    let place = Place::new("mcp");
    let mut kernel = place.kernel(&["--mcp-stdio".as_ref()]);
    let limit = place.home.join("child-limit");
    kernel.until("scan", || std::fs::read_to_string(&limit).is_ok_and(|text| text.ends_with('\n')));
    place.check_raised();
    kernel.ends_with_its_input();
}
