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

#[test]
fn the_kernel_starts_with_256_and_raises_it_for_itself_and_its_children() {
    let root = TempRoot(std::env::temp_dir().join(format!("af-open-files-{}", std::process::id())));
    let _ = std::fs::remove_dir_all(&root.0);
    let [home, workspace, tmp, bin] = ["home", "workspace", "tmp", "bin"].map(|name| root.0.join(name));
    for dir in [&home, &workspace, &tmp, &bin] {
        std::fs::create_dir_all(dir).unwrap();
    }
    let stand_in = bin.join("claude");
    std::fs::write(&stand_in, "#!/bin/sh\nulimit -Sn > \"$HOME/child-limit\"\necho 1.0.0\n").unwrap();
    std::fs::set_permissions(&stand_in, std::fs::Permissions::from_mode(0o755)).unwrap();
    let ready = root.0.join("ready.json");

    let child = Command::new("/bin/sh")
        .args(["-c", "ulimit -Sn 256 && ulimit -Hn 4096 && exec \"$0\" \"$@\"", env!("CARGO_BIN_EXE_agentflagship-kernel")])
        .arg("--ready-file")
        .arg(&ready)
        .arg("--exit-when-stdin-closes")
        .env_clear()
        .env("PATH", &bin)
        .env("HOME", &home)
        .env("PORT", "0")
        .env("AGENT_OFFICE_WORKSPACE", &workspace)
        .env("TMPDIR", &tmp)
        .current_dir(&root.0)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut kernel = Kernel(child);
    let start = Instant::now();
    while !ready.exists() {
        if let Some(status) = kernel.0.try_wait().unwrap() {
            let mut stderr = String::new();
            let _ = kernel.0.stderr.take().unwrap().read_to_string(&mut stderr);
            panic!("the kernel ended ({status}): {stderr}");
        }
        assert!(start.elapsed() < HANG_GUARD, "the kernel does not get ready");
        std::thread::sleep(Duration::from_millis(20));
    }

    let idle = open_files_of(kernel.0.id());
    // Past the capture of the test harness: the figure belongs into the log although the test passes.
    let mut log = std::io::stderr().lock();
    let _ = writeln!(log, "open files: the kernel alone, just started: {idle}");
    drop(log);
    assert!((3..=64).contains(&idle), "the kernel alone has {idle} files open");

    let lines = std::fs::read_to_string(home.join(".agenthub").join("logs").join("kernel.log")).unwrap();
    let line = lines.lines().find(|l| l.contains("打开文件数的上限")).unwrap_or_else(|| panic!("no word of the limit: {lines}"));
    let line: serde_json::Value = serde_json::from_str(line).unwrap();
    assert_eq!((&line["fields"]["before"], &line["fields"]["after"]), (&256.into(), &1024.into()), "{line}");
    let child_limit = std::fs::read_to_string(home.join("child-limit")).expect("the scan runs the stand-in");
    assert_eq!(child_limit.trim(), "1024", "what a child of the kernel gets");

    drop(kernel.0.stdin.take());
    let start = Instant::now();
    while kernel.0.try_wait().unwrap().is_none() {
        assert!(start.elapsed() < HANG_GUARD, "the kernel does not end");
        std::thread::sleep(Duration::from_millis(20));
    }
}
