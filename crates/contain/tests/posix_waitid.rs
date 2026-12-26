//! K1v V6 (design `stage1-process-containment.md` 9.1) and the "pinned leader" item of 7.3, on
//! Linux and macOS, through `libc::waitid` (nix 0.28 has no `waitid` on Apple targets).
//!
//! `waitid(P_PID, pid, WEXITED | WNOWAIT)` reports an exited child without reaping it; until it is
//! reaped the pid stays a zombie (`kill(pid, 0)` succeeds) and, for a group leader, `killpg` still
//! reaches the rest of its group. After `waitpid` reaps it, both report `ESRCH`.
#![cfg(any(target_os = "linux", target_os = "macos"))]
#![deny(clippy::undocumented_unsafe_blocks)]

use std::io::{self, BufRead, BufReader};
use std::mem::zeroed;
use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

mod support;
use support::unix::Ends;

/// `(si_pid, si_code, si_status)` of an exited child, without reaping it; `None` if not exited yet.
fn peek_exit(pid: libc::pid_t, block: bool) -> io::Result<Option<(libc::pid_t, i32, i32)>> {
    // SAFETY: an all-zero siginfo_t is valid output storage.
    let mut info: libc::siginfo_t = unsafe { zeroed() };
    let flags = libc::WEXITED | libc::WNOWAIT | if block { 0 } else { libc::WNOHANG };
    // SAFETY: `info` outlives the call; P_PID with a child pid is a documented use.
    if unsafe { libc::waitid(libc::P_PID, pid as libc::id_t, &mut info, flags) } == -1 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: after a successful waitid the pid/status members are the ones the kernel filled in.
    let (si_pid, si_status) = unsafe { (info.si_pid(), info.si_status()) };
    if si_pid == 0 {
        return Ok(None);
    }
    Ok(Some((si_pid, info.si_code, si_status)))
}

fn alive(pid: libc::pid_t) -> io::Result<()> {
    // SAFETY: signal 0 only checks existence and permission.
    if unsafe { libc::kill(pid, 0) } == -1 { Err(io::Error::last_os_error()) } else { Ok(()) }
}

fn group_alive(pgid: libc::pid_t) -> io::Result<()> {
    // SAFETY: signal 0 only checks existence and permission.
    if unsafe { libc::killpg(pgid, 0) } == -1 { Err(io::Error::last_os_error()) } else { Ok(()) }
}

fn reap(pid: libc::pid_t) -> io::Result<i32> {
    let mut status = 0;
    // SAFETY: `status` outlives the call; `pid` is our child.
    if unsafe { libc::waitpid(pid, &mut status, 0) } == -1 {
        return Err(io::Error::last_os_error());
    }
    Ok(status)
}

fn until(limit: Duration, mut done: impl FnMut() -> bool) -> bool {
    let start = Instant::now();
    while start.elapsed() < limit {
        if done() {
            return true;
        }
        thread::sleep(Duration::from_millis(20));
    }
    done()
}

#[test]
fn waitid_wnowait_observes_an_exit_and_leaves_a_zombie_until_reaped() {
    let child = Command::new("/bin/sh").args(["-c", "exit 3"]).stdin(Stdio::null()).spawn().unwrap();
    let pid = child.id() as libc::pid_t;

    let seen = peek_exit(pid, true).expect("waitid WEXITED|WNOWAIT").expect("an exit");
    eprintln!("V6 waitid WNOWAIT: si_pid={} si_code={} si_status={}", seen.0, seen.1, seen.2);
    assert_eq!(seen.0, pid);
    assert_eq!(seen.1, libc::CLD_EXITED);
    assert_eq!(seen.2, 3);

    // Not reaped: a second peek reports the same exit, and the pid still exists (zombie).
    assert_eq!(peek_exit(pid, false).unwrap().map(|s| s.0), Some(pid), "WNOWAIT left the exit status in place");
    alive(pid).expect("kill(pid, 0) on the unreaped zombie succeeds");

    let status = reap(pid).expect("waitpid reaps");
    assert!(libc::WIFEXITED(status) && libc::WEXITSTATUS(status) == 3, "raw status {status:#x}");
    let gone = alive(pid).unwrap_err();
    assert_eq!(gone.raw_os_error(), Some(libc::ESRCH), "after reaping the pid is gone: {gone}");
    drop(child);
}

#[test]
fn a_pinned_leader_keeps_killpg_reaching_its_group_until_it_is_reaped() {
    // Leader of a new group; its background sleep stays in that group after the leader exits.
    let mut child = Command::new("/bin/sh")
        .args(["-c", "sleep 60 & echo $!; exit 5"])
        .process_group(0)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let leader = child.id() as libc::pid_t;
    let mut line = String::new();
    BufReader::new(child.stdout.take().unwrap()).read_line(&mut line).unwrap();
    let sleeper: libc::pid_t = line.trim().parse().unwrap();
    let _ends = Ends::of(sleeper as u32);

    let seen = peek_exit(leader, true).unwrap().unwrap();
    assert_eq!((seen.0, seen.2), (leader, 5));
    alive(leader).expect("leader pinned as a zombie");
    alive(sleeper).expect("the group member is still running");
    group_alive(leader).expect("the group (pgid = leader pid) still exists");

    // SAFETY: the pgid is pinned by the unreaped leader, so it cannot name another group.
    assert_eq!(unsafe { libc::killpg(leader, libc::SIGKILL) }, 0, "killpg through the pinned pgid");
    // The sleeper was re-parented (init or a subreaper reaps it); wait until it is gone.
    assert!(until(Duration::from_secs(10), || { alive(sleeper).is_err() || zombie_or_gone(sleeper) }), "the group member died");

    let status = reap(leader).unwrap();
    assert!(libc::WIFEXITED(status) && libc::WEXITSTATUS(status) == 5);
    assert!(until(Duration::from_secs(10), || group_alive(leader).is_err()), "the group is gone after reaping");
    // We reaped the leader ourselves, so std has nothing left to wait for.
    let late = child.wait().unwrap_err();
    assert_eq!(late.raw_os_error(), Some(libc::ECHILD), "std wait after our own reap: {late}");
}

/// Linux: `/proc/<pid>/stat` state `Z`; macOS: `ps -o stat=`. Either counts as dead.
fn zombie_or_gone(pid: libc::pid_t) -> bool {
    let out = Command::new("ps").args(["-o", "stat=", "-p", &pid.to_string()]).output();
    match out {
        Ok(out) => {
            let stat = String::from_utf8_lossy(&out.stdout);
            stat.trim().is_empty() || stat.trim_start().starts_with('Z')
        }
        Err(_) => false,
    }
}
