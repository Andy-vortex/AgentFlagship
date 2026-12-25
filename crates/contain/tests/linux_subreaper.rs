//! The kernel as fallback child subreaper (design `stage1-process-containment.md` 2.2): orphans are
//! re-parented to it, listed as adopted, killed after an identity check and reaped with a directed
//! `waitpid`. A separate test binary, because becoming a subreaper changes the whole process.
#![cfg(target_os = "linux")]

use std::collections::HashSet;
use std::io::{BufRead, BufReader};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use contain::linux::{adopted_children, is_child_subreaper, probe_cgroup, reap_adopted, set_child_subreaper};
use contain::posix::{Signal, Verified};

mod support;
use support::unix::Ends;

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

#[test]
fn orphans_are_adopted_listed_killed_and_reaped() {
    set_child_subreaper().unwrap();
    assert!(is_child_subreaper().unwrap());
    let mut parent =
        Command::new("/bin/sh").args(["-c", "sleep 300 & echo $!"]).stdin(Stdio::null()).stdout(Stdio::piped()).spawn().unwrap();
    let mut line = String::new();
    BufReader::new(parent.stdout.take().unwrap()).read_line(&mut line).unwrap();
    let orphan: u32 = line.trim().parse().unwrap();
    let _ends = Ends::of(orphan);
    parent.wait().unwrap();
    let known: HashSet<u32> = HashSet::from([parent.id()]);

    let mut adopted = Vec::new();
    assert!(
        until(Duration::from_secs(10), || {
            adopted = adopted_children(&known).unwrap();
            adopted.iter().any(|e| e.pid == orphan)
        }),
        "the orphan is re-parented to us"
    );
    let entry = *adopted.iter().find(|e| e.pid == orphan).unwrap();
    assert_eq!(entry.ppid, std::process::id());
    assert_eq!(reap_adopted(&entry).unwrap(), None, "a live process is not reaped");

    let verified = Verified::open(&entry.identity()).unwrap().expect("same process");
    assert!(verified.signal(Signal::Kill).unwrap());
    let mut reaped = None;
    assert!(until(Duration::from_secs(10), || {
        reaped = reap_adopted(&entry).unwrap();
        reaped.is_some()
    }));
    assert_eq!(reaped.unwrap().signal, Some(libc::SIGKILL));
    assert!(!adopted_children(&known).unwrap().iter().any(|e| e.pid == orphan), "gone after the directed reap");

    // Detection only (9.2 #6): report what is there.
    let cgroup = probe_cgroup();
    eprintln!("cgroup v2 probe: {cgroup:?}, usable={}", cgroup.usable());
}

#[test]
fn a_stopped_shim_is_resumed_through_its_pin() {
    let child = Command::new("/bin/sleep").arg("60").stdin(Stdio::null()).spawn().unwrap();
    let _ends = Ends::of(child.id());
    let pinned = contain::posix::Pinned::new(child.id()).unwrap();
    assert!(!contain::linux::resume_if_stopped(&pinned).unwrap(), "running: nothing to do");
    assert!(pinned.signal(Signal::Stop).unwrap());
    let state = || {
        let stat = std::fs::read_to_string(format!("/proc/{}/stat", child.id())).unwrap();
        stat[stat.rfind(')').unwrap() + 1..].trim_start().chars().next().unwrap()
    };
    assert!(until(Duration::from_secs(10), || state() == 'T'), "stopped");
    assert!(contain::linux::resume_if_stopped(&pinned).unwrap());
    assert!(until(Duration::from_secs(10), || state() != 'T'), "running again");
    assert!(pinned.signal(Signal::Kill).unwrap());
    pinned.reap().unwrap();
    drop(child);
}
