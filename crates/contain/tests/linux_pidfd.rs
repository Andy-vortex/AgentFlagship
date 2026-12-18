//! K1v V8 (design `stage1-process-containment.md` 9.1): `pidfd_open` and `pidfd_send_signal` work
//! on the CI kernel, a pidfd keeps naming an exited-but-unreaped child, and after reaping the old
//! pidfd reports `ESRCH` instead of reaching whoever reuses the pid. Also the `/proc/<pid>/stat`
//! starttime (field 22) used to check identity before a signal (2.2).
#![cfg(target_os = "linux")]
#![deny(clippy::undocumented_unsafe_blocks)]

use std::fs;
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::process::{Command, Stdio};
use std::ptr;

fn pidfd_open(pid: libc::pid_t) -> io::Result<OwnedFd> {
    // SAFETY: raw syscall with the documented arguments (pid, flags = 0).
    let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, pid, 0) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the syscall returned a new file descriptor that nothing else owns.
    Ok(unsafe { OwnedFd::from_raw_fd(fd as i32) })
}

fn pidfd_send_signal(fd: &OwnedFd, sig: i32) -> io::Result<()> {
    // SAFETY: raw syscall with a valid pidfd, a null siginfo and flags = 0, as documented.
    let r = unsafe { libc::syscall(libc::SYS_pidfd_send_signal, fd.as_raw_fd(), sig, ptr::null::<libc::siginfo_t>(), 0) };
    if r < 0 { Err(io::Error::last_os_error()) } else { Ok(()) }
}

fn reap(pid: libc::pid_t) -> i32 {
    let mut status = 0;
    // SAFETY: `status` outlives the call; `pid` is our child.
    assert_eq!(unsafe { libc::waitpid(pid, &mut status, 0) }, pid);
    status
}

/// Field 22 of `/proc/<pid>/stat` (starttime, clock ticks since boot). The command name (field 2)
/// may contain spaces and parentheses, so fields are counted after the last `)`.
fn starttime(stat: &str) -> Option<u64> {
    let rest = &stat[stat.rfind(')')? + 1..];
    // After ")": field 3 (state) is the first token, so field 22 is token index 19.
    rest.split_whitespace().nth(19)?.parse().ok()
}

fn kernel_release() -> String {
    fs::read_to_string("/proc/sys/kernel/osrelease").unwrap_or_default().trim().to_string()
}

#[test]
fn pidfd_send_signal_kills_a_running_child() {
    eprintln!("V8 kernel {}", kernel_release());
    let child = Command::new("sleep").arg("60").stdin(Stdio::null()).spawn().unwrap();
    let pid = child.id() as libc::pid_t;
    let fd = pidfd_open(pid).expect("pidfd_open");
    pidfd_send_signal(&fd, 0).expect("pidfd_send_signal(0) on a live child");
    pidfd_send_signal(&fd, libc::SIGKILL).expect("pidfd_send_signal(SIGKILL)");
    let status = reap(pid);
    assert!(libc::WIFSIGNALED(status) && libc::WTERMSIG(status) == libc::SIGKILL, "raw status {status:#x}");
    drop(child);
}

#[test]
fn a_pidfd_names_the_zombie_and_reports_esrch_after_reaping() {
    let child = Command::new("/bin/sh").args(["-c", "exit 0"]).stdin(Stdio::null()).spawn().unwrap();
    let pid = child.id() as libc::pid_t;
    // Wait for the exit without reaping.
    // SAFETY: an all-zero siginfo_t is valid output storage.
    let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
    // SAFETY: `info` outlives the call.
    assert_eq!(unsafe { libc::waitid(libc::P_PID, pid as libc::id_t, &mut info, libc::WEXITED | libc::WNOWAIT) }, 0);

    let fd = pidfd_open(pid).expect("pidfd_open on an unreaped zombie succeeds (man pidfd_open)");
    pidfd_send_signal(&fd, libc::SIGKILL).expect("signalling a zombie through its pidfd is accepted");
    let stat = fs::read_to_string(format!("/proc/{pid}/stat")).unwrap();
    assert!(stat[stat.rfind(')').unwrap() + 1..].trim_start().starts_with('Z'), "zombie: {stat}");

    reap(pid);
    let err = pidfd_send_signal(&fd, 0).unwrap_err();
    eprintln!("V8 after reaping: pidfd_send_signal -> {err}");
    assert_eq!(err.raw_os_error(), Some(libc::ESRCH));
    drop(child);
}

#[test]
fn starttime_is_read_past_a_command_name_with_spaces_and_parentheses() {
    let stat = "1234 (a b) (c)) S 1 1234 1234 0 -1 4194560 100 0 0 0 1 2 0 0 20 0 1 0 987654 1000 10";
    assert_eq!(starttime(stat), Some(987_654));

    let me = fs::read_to_string("/proc/self/stat").unwrap();
    let mine = starttime(&me).expect("own starttime");
    let child = Command::new("sleep").arg("5").spawn().unwrap();
    let theirs = starttime(&fs::read_to_string(format!("/proc/{}/stat", child.id())).unwrap()).unwrap();
    assert!(theirs >= mine, "a child starts no earlier than its parent");
    let pid = child.id() as libc::pid_t;
    let fd = pidfd_open(pid).unwrap();
    pidfd_send_signal(&fd, libc::SIGKILL).unwrap();
    reap(pid);
    drop(child);
}
