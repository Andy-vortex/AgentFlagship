//! The POSIX containment API on Linux and macOS (design `stage1-process-containment.md` 2.2, 2.3,
//! 5, 6, 7.3): pinned leaders, identity-checked signals, the process table, tokens, current
//! directories and member attribution.
#![cfg(any(target_os = "linux", target_os = "macos"))]
#![deny(clippy::undocumented_unsafe_blocks)]

use std::fs;
use std::io::{self, BufRead, BufReader};
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use contain::common::{DirUse, HowFound, Identity, IdentityStrength, StartTime, TOKEN_ENV, Token};
use contain::posix::{self, Claim, ExitInfo, Pinned, Signal, Verified};

mod support;
use support::unix::Ends;

/// Whether the environment of `/bin/sleep` can be read at all (macOS withholds it with System
/// Integrity Protection on).
fn system_environments_are_given() -> bool {
    #[cfg(target_os = "macos")]
    return support::macos::system_environments_are_given();
    #[cfg(not(target_os = "macos"))]
    true
}

fn assert_withheld(pid: u32) {
    assert_eq!(posix::read_token(pid).unwrap_err().kind(), io::ErrorKind::PermissionDenied, "withheld is not \"no token\"");
}

const LIMIT: Duration = Duration::from_secs(10);

fn until(limit: Duration, mut done: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + limit;
    while Instant::now() < deadline {
        if done() {
            return true;
        }
        thread::sleep(Duration::from_millis(20));
    }
    done()
}

/// Gone, or a zombie (exited and waiting for its parent).
fn dead(pid: u32) -> bool {
    match posix::process_table().unwrap().entries.iter().find(|e| e.pid == pid) {
        None => true,
        Some(e) => e.zombie,
    }
}

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("contain-posix-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn finish(mut child: Child) {
    let _ = child.kill();
    let _ = child.wait();
}

/// A group leader that starts a background sleep in its group, prints its pid and exits with 4.
fn leader_with_member() -> (Child, u32, Ends) {
    let mut child = Command::new("/bin/sh")
        .args(["-c", "sleep 60 & echo $!; exit 4"])
        .process_group(0)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut line = String::new();
    BufReader::new(child.stdout.take().unwrap()).read_line(&mut line).unwrap();
    let member = line.trim().parse().unwrap();
    (child, member, Ends::of(member))
}

#[test]
fn a_pinned_leader_reports_its_exit_without_reaping_and_keeps_its_group_reachable() {
    let (child, member, _ends) = leader_with_member();
    let pinned = Pinned::group_leader(child.id()).expect("our unreaped child, started with process_group(0)");
    assert!(pinned.leads_group());
    assert_eq!(pinned.wait_exit().unwrap(), ExitInfo::exited(4));
    assert_eq!(pinned.try_exit().unwrap(), Some(ExitInfo::exited(4)), "still not reaped");
    assert!(!pinned.is_reaped());
    assert!(!dead(member));

    // 7.3 "钉住": after the leader's exit and before reaping, the group is still reachable ...
    assert!(pinned.signal_group(Signal::Kill).unwrap(), "killpg through the pinned pgid");
    assert!(until(LIMIT, || dead(member)), "the group member died");
    // ... and on Linux a pidfd still opens for the zombie.
    #[cfg(target_os = "linux")]
    contain::linux::Pidfd::open(pinned.pid()).expect("pidfd_open on the pinned zombie");

    assert_eq!(pinned.reap().unwrap(), ExitInfo::exited(4));
    assert_eq!(pinned.reap().unwrap(), ExitInfo::exited(4), "reap is idempotent");
    assert!(pinned.is_reaped());
    assert!(!pinned.signal(Signal::Kill).unwrap(), "no signal after reaping");
    assert!(!pinned.signal_group(Signal::Kill).unwrap(), "no group signal after reaping");
    drop(child);
}

#[test]
fn one_thread_can_wait_while_another_signals_and_reaps() {
    let child = Command::new("/bin/sleep").arg("60").process_group(0).stdin(Stdio::null()).spawn().unwrap();
    let _ends = Ends::of(child.id());
    let pinned = Arc::new(Pinned::new(child.id()).unwrap());
    let waiter = {
        let pinned = pinned.clone();
        thread::spawn(move || pinned.wait_exit())
    };
    thread::sleep(Duration::from_millis(100));
    assert_eq!(pinned.try_exit().unwrap(), None, "still running");
    assert!(pinned.signal(Signal::Term).unwrap());
    let exit = waiter.join().unwrap().unwrap();
    assert_eq!(exit, ExitInfo::signalled(libc::SIGTERM));
    assert_eq!(exit.conventional_code(), 128 + libc::SIGTERM);
    assert_eq!(pinned.reap().unwrap(), exit);
    drop(child);
}

#[test]
fn only_our_own_children_can_be_pinned() {
    let plain = Command::new("/bin/sleep").arg("60").stdin(Stdio::null()).spawn().unwrap();
    let _ends = Ends::of(plain.id());
    assert_eq!(Pinned::group_leader(plain.id()).unwrap_err().kind(), io::ErrorKind::InvalidInput, "a child in our own group leads none");
    assert!(!Pinned::new(plain.id()).unwrap().leads_group());
    finish(plain);
    let err = Pinned::new(std::os::unix::process::parent_id()).unwrap_err();
    assert_eq!(err.raw_os_error(), Some(libc::ECHILD), "our parent is not our child: {err}");
    assert!(Pinned::new(1).is_err(), "init is never pinned");
    assert!(Pinned::new(0).is_err());
}

#[test]
fn a_verified_process_is_signalled_and_a_changed_identity_is_refused() {
    let child = Command::new("/bin/sleep").arg("60").stdin(Stdio::null()).spawn().unwrap();
    let _ends = Ends::of(child.id());
    let pid = child.id();
    let id = posix::identity_of(pid).unwrap().expect("running");
    assert_eq!(id.pid, pid);

    let forged = Identity::new(pid, StartTime(id.start.0 + 1));
    assert!(Verified::open(&forged).unwrap().is_none(), "a start time that does not match is refused");

    let verified = Verified::open(&id).unwrap().expect("same process");
    let expected = if cfg!(target_os = "linux") { IdentityStrength::Pidfd } else { IdentityStrength::StartTime };
    assert_eq!(verified.strength(), expected);
    assert!(verified.signal(Signal::Kill).unwrap());
    let pinned = Pinned::new(pid).unwrap();
    assert_eq!(pinned.reap().unwrap(), ExitInfo::signalled(libc::SIGKILL));
    assert!(!verified.signal(Signal::Kill).unwrap(), "after reaping the old identity reaches nobody");
    assert!(Verified::open(&id).unwrap().is_none());
    drop(child);
}

fn sleeper_with(token: Option<&Token>, dir: &std::path::Path, new_session: bool) -> Child {
    let mut cmd = Command::new("/bin/sleep");
    cmd.arg("60").current_dir(dir).stdin(Stdio::null()).env_remove(TOKEN_ENV);
    if let Some(token) = token {
        cmd.env(TOKEN_ENV, token.to_hex());
    }
    if new_session {
        // SAFETY: `setsid` is async-signal-safe and the closure touches nothing else.
        unsafe {
            cmd.pre_exec(|| if libc::setsid() == -1 { Err(io::Error::last_os_error()) } else { Ok(()) });
        }
    }
    cmd.spawn().unwrap()
}

/// Waits until `pid` has exec'd (its token is readable) or the limit passes.
fn token_of(pid: u32) -> Option<Token> {
    let mut found = None;
    until(LIMIT, || {
        found = posix::read_token(pid).ok().flatten();
        found.is_some()
    });
    found
}

#[test]
fn table_token_and_current_directory_of_a_child() {
    let given = system_environments_are_given();
    let dir = scratch("table");
    let token = Token::generate().unwrap();
    let child = sleeper_with(Some(&token), &dir, true);
    let _child_ends = Ends::of(child.id());
    let pid = child.id();
    if given {
        assert_eq!(token_of(pid), Some(token), "token read from another process's environment");
    } else {
        assert_withheld(pid);
    }

    let table = posix::process_table().unwrap();
    let row = *table.entries.iter().find(|e| e.pid == pid).expect("child listed");
    assert_eq!(row.ppid, std::process::id());
    assert_eq!(row.sid, Some(pid), "setsid made it a session leader");
    assert_eq!(row.pgid, pid);
    assert_eq!(row.uid, posix::own_uid());
    assert!(!row.zombie);
    assert_eq!(Some(row.start), posix::start_time(pid).unwrap());

    let real = fs::canonicalize(&dir).unwrap();
    assert_eq!(posix::cwd_of(pid).unwrap(), real);
    let inside = posix::processes_inside(&dir).unwrap();
    assert!(inside.iter().any(|i| i.pid == pid), "{inside:?}");
    assert_eq!(posix::dir_use(&dir).unwrap(), DirUse::InUse { pids: inside.iter().map(|i| i.pid).collect() });

    let none = sleeper_with(None, &std::env::temp_dir(), false);
    let _none_ends = Ends::of(none.id());
    if given {
        assert!(until(LIMIT, || posix::read_token(none.id()).is_ok()));
        assert_eq!(posix::read_token(none.id()).unwrap(), None);
    } else {
        assert_withheld(none.id());
    }

    finish(child);
    finish(none);
    assert!(until(LIMIT, || posix::dir_use(&dir).unwrap() == DirUse::Idle));
    fs::remove_dir_all(&dir).unwrap();
    assert!(matches!(posix::dir_use(&dir).unwrap(), DirUse::Missing(_)));
    // What cannot be looked at is not missing.
    let shut = dir.with_file_name("shut");
    std::fs::create_dir_all(shut.join("inside")).unwrap();
    let mode = |bits| std::fs::set_permissions(&shut, std::os::unix::fs::PermissionsExt::from_mode(bits)).unwrap();
    mode(0o000);
    let found = std::fs::metadata(shut.join("inside")).is_err().then(|| posix::dir_use(&shut.join("inside")));
    mode(0o700);
    // `None`: root may look anywhere.
    assert!(found.is_none_or(|found| found.is_err()));
    assert_eq!(posix::start_time(i32::MAX as u32 - 7).unwrap(), None);
}

#[test]
fn members_are_found_by_group_session_and_token_and_strangers_are_left_alone() {
    let given = system_environments_are_given();
    let dir = scratch("members");
    let token = Token::generate().unwrap();
    let (leader, group_member, _member_ends) = leader_with_member();
    let pinned = Pinned::new(leader.id()).unwrap();
    pinned.wait_exit().unwrap();
    let detached = sleeper_with(Some(&token), &dir, true); // setsid, carries the token
    let stranger = sleeper_with(None, &dir, true); // setsid, no token: an outsider
    let _others_end = [Ends::of(detached.id()), Ends::of(stranger.id())];
    if given {
        assert_eq!(token_of(detached.id()), Some(token));
    } else {
        assert_withheld(detached.id());
    }
    let leader_start = posix::process_table().unwrap().entries.iter().find(|e| e.pid == leader.id()).map(|e| e.start);

    let claim = Claim {
        group: Some(pinned.pid()),
        tokens: vec![token],
        not_before: leader_start,
        uid: Some(posix::own_uid()),
        skip: vec![std::process::id()],
        ..Claim::default()
    };
    // Nobody is followed, so nothing is known about descent.
    #[cfg(target_os = "macos")]
    let (found, complete) = posix::members_with(&claim, &contain::macos::Lineage::before_start()).unwrap();
    #[cfg(not(target_os = "macos"))]
    let (found, complete) = posix::members(&claim).unwrap();
    let how = |pid: u32| found.iter().find(|m| m.id.pid == pid).map(|m| m.how_found);
    assert_eq!(how(group_member), Some(HowFound::ProcessGroup));
    if given {
        assert_eq!(how(detached.id()), Some(HowFound::Token));
    } else {
        // Nothing but the token was asked for here (descent: tests/macos_lineage.rs), so nobody
        // knows whose it is: not a member, and the list is not complete.
        assert_eq!(how(detached.id()), None);
        assert!(!complete);
    }
    assert_eq!(how(stranger.id()), None, "no token, own session: not ours");
    assert_eq!(how(leader.id()), None, "the pinned leader is a zombie, not a live member");

    let ids: Vec<Identity> = found.iter().map(|m| m.id).collect();
    let (signalled, failed) = posix::signal_all(&ids, Signal::Kill);
    assert_eq!((signalled as usize, failed), (ids.len(), 0));
    assert!(until(LIMIT, || dead(group_member) && (dead(detached.id()) || !given)));
    assert_eq!(dead(detached.id()), given, "a process that cannot be attributed is not signalled");
    assert!(!dead(stranger.id()), "the outsider was not touched");
    let outsiders = posix::processes_inside(&dir).unwrap();
    assert!(outsiders.iter().any(|i| i.pid == stranger.id()), "but it is reported as being inside");

    pinned.reap().unwrap();
    finish(detached);
    finish(stranger);
    drop(leader);
    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn the_token_is_found_when_argv0_is_empty() {
    let token = Token::generate().unwrap();
    let child = Command::new("/bin/sleep")
        .arg0("")
        .arg("60")
        // The token is the first environment entry (std sorts the variables by name).
        .env_clear()
        .env(TOKEN_ENV, token.to_hex())
        .env("ZZ_AFTER_THE_TOKEN", "1")
        .stdin(Stdio::null())
        .spawn()
        .unwrap();
    let _ends = Ends::of(child.id());
    assert_eq!(token_of(child.id()), Some(token), "an empty argv[0] does not hide the first environment entry");
    finish(child);
}
