//! `contain::windows::tie_children`: whatever a process starts ends with it, from the moment the
//! child exists. Windows only.
//!
//! The process that calls it is never the test process but this test binary started again with
//! [`ROLE`] set (`role_entry`). It stops where the test wants it and is killed, or exits, there. A
//! child is pinned with a handle while its parent still runs and ended by the test in any case, so
//! a failure leaves no suspended process behind.
#![cfg(windows)]
#![deny(clippy::undocumented_unsafe_blocks)]

mod support;

use std::ffi::c_void;
use std::io::{BufRead, BufReader, Lines, Write};
use std::mem::size_of;
use std::os::windows::io::AsRawHandle;
use std::os::windows::process::CommandExt;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::time::Duration;

use contain::windows::{CREATE_NO_WINDOW, CREATE_SUSPENDED, Job, Process, tie_children, toolhelp};
use support::win;
use windows_sys::Win32::System::JobObjects::{
    JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JOB_OBJECT_LIMIT_SILENT_BREAKAWAY_OK, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
    JobObjectExtendedLimitInformation, SetInformationJobObject,
};

const ROLE: &str = "CONTAIN_TEST_LIFETIME_ROLE";
const LIMIT: Duration = Duration::from_secs(30);

fn ping(flags: u32) -> Child {
    Command::new("ping.exe")
        .args(["-n", "120", "127.0.0.1"])
        .creation_flags(flags | CREATE_NO_WINDOW)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn ping")
}

fn pinned(child: &Child) -> Process {
    Process::from_raw_pinned(child.as_raw_handle(), child.id()).expect("pin the child")
}

fn say(line: impl std::fmt::Display) {
    // On a line of its own, whatever the test harness wrote before.
    println!("\n@{line}");
    std::io::stdout().flush().unwrap();
}

/// Waits until the test writes a line or closes the pipe.
fn wait_for_the_test() {
    let _ = std::io::stdin().read_line(&mut String::new());
}

/// Not a test of its own: the body of the process under test. Does nothing in a normal run.
#[test]
fn role_entry() {
    let Some(role) = std::env::var_os(ROLE) else { return };
    tie_children().expect("tie");
    tie_children().expect("a second call changes nothing");
    match role.to_str().unwrap() {
        // Creates a child and does nothing more with it: not in a Job of its own, never resumed.
        "suspended" => {
            say(ping(CREATE_SUSPENDED).id());
            wait_for_the_test();
        }
        // Exits by itself with a code of its own while a child runs.
        "exits" => {
            say(ping(0).id());
            wait_for_the_test();
            std::process::exit(7);
        }
        // Two children, one of them in a Job of its own; ends that one.
        "nested" => {
            let (one, other) = (ping(CREATE_SUSPENDED), ping(0));
            let job = Job::new().unwrap();
            job.adopt_suspended(&pinned(&one)).expect("a Job of its own inside the Job of this process");
            assert_eq!(job.process_ids().unwrap(), vec![one.id()], "only the child is in it");
            say(one.id());
            say(other.id());
            wait_for_the_test();
            job.terminate(5).unwrap();
            assert!(job.wait_empty(LIMIT).unwrap());
            // The Job counts a process out a moment before its handle is signalled.
            let one = pinned(&one);
            assert!(one.wait(LIMIT));
            assert_eq!(one.exit_code().unwrap(), Some(5));
            say(if pinned(&other).is_running() { "other runs" } else { "other ended" });
            wait_for_the_test();
        }
        other => panic!("unknown role {other}"),
    }
}

/// The process under test; ended on drop.
struct Subject {
    child: Child,
    input: Option<ChildStdin>,
    output: Lines<BufReader<ChildStdout>>,
}

impl Subject {
    /// `outer`: a Job to start it in.
    fn start(role: &str, outer: Option<&win::Job>) -> Subject {
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args(["role_entry", "--exact", "--nocapture", "--test-threads=1"])
            .env(ROLE, role)
            .creation_flags(CREATE_SUSPENDED | CREATE_NO_WINDOW)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .unwrap();
        let input = child.stdin.take();
        let output = BufReader::new(child.stdout.take().unwrap()).lines();
        let subject = Subject { child, input, output };
        if let Some(outer) = outer {
            outer.assign(subject.child.as_raw_handle()).expect("start it in the outer Job");
        }
        pinned(&subject.child).resume_suspended().unwrap();
        subject
    }

    /// The next line written with `say`.
    fn said(&mut self) -> String {
        self.output
            .by_ref()
            .map_while(Result::ok)
            .find_map(|line| line.strip_prefix('@').map(str::to_string))
            .expect("the process under test ended early")
    }

    fn said_child(&mut self) -> Pinned {
        let pid = self.said().parse().unwrap();
        // Its parent holds a handle to it, so the id is still its own.
        let child = Pinned(Process::open(pid).expect("the child exists"));
        assert!(child.0.is_running());
        child
    }

    fn go_on(&mut self) {
        self.input.as_mut().unwrap().write_all(b"\n").unwrap();
    }

    fn kill(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Drop for Subject {
    fn drop(&mut self) {
        self.kill();
    }
}

/// A child of the process under test; ended on drop.
struct Pinned(Process);

impl Drop for Pinned {
    fn drop(&mut self) {
        if self.0.is_running() {
            let _ = self.0.terminate(1);
        }
    }
}

#[test]
fn a_child_that_was_only_just_created_ends_with_its_killed_parent() {
    let mut subject = Subject::start("suspended", None);
    let child = subject.said_child();
    assert_eq!(toolhelp::threads_of(child.0.pid()).unwrap().len(), 1, "only the main thread, which never ran");
    subject.kill();
    assert!(child.0.wait(LIMIT), "the suspended child is still there");
}

/// The process ends itself with its last handle; that must not replace its own exit code.
#[test]
fn a_normal_exit_ends_the_children_and_keeps_its_exit_code() {
    let mut subject = Subject::start("exits", None);
    let child = subject.said_child();
    subject.go_on();
    assert_eq!(subject.child.wait().unwrap().code(), Some(7));
    assert!(child.0.wait(LIMIT), "the child outlived its parent");
}

/// Node and Electron start their children in a Job that those children's own children leave silently
/// (libuv `uv_spawn`): the kernel of the desktop app runs in one.
#[test]
fn an_outer_job_with_silent_breakaway_does_not_let_the_children_out() {
    let outer = win::Job::kill_on_close().unwrap();
    let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
    info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE | JOB_OBJECT_LIMIT_SILENT_BREAKAWAY_OK;
    // SAFETY: the Job handle is open; the pointer and length describe `info`, which outlives the call.
    let set = unsafe {
        SetInformationJobObject(
            outer.raw(),
            JobObjectExtendedLimitInformation,
            (&raw const info).cast::<c_void>(),
            size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
        )
    };
    assert_ne!(set, 0, "{}", std::io::Error::last_os_error());
    let mut subject = Subject::start("suspended", Some(&outer));
    let child = subject.said_child();
    subject.kill();
    assert!(child.0.wait(LIMIT), "the suspended child left the Job of its parent");
    drop(outer);
}

#[test]
fn a_child_in_its_own_job_is_still_ended_alone() {
    let mut subject = Subject::start("nested", None);
    let (one, other) = (subject.said_child(), subject.said_child());
    subject.go_on();
    assert!(one.0.wait(LIMIT), "ended through its own Job");
    assert_eq!(subject.said(), "other runs");
    assert!(other.0.is_running());
    subject.kill();
    assert!(other.0.wait(LIMIT), "the other child ends with its parent");
}
