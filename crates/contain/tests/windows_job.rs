//! K1v V1 (design `stage1-process-containment.md` 9.1) and the Job items of 7.3, Windows only.
//!
//! - The process handle a ConPTY spawn returns (created exactly like portable-pty 0.9.0) can be put
//!   straight into a kill-on-close Job, and so can the two fallback handles of V1.
//! - A child started with `CREATE_SUSPENDED` is in the Job before it runs; resumed through a
//!   Toolhelp thread snapshot it starts grandchildren that are in the Job too, and
//!   `TerminateJobObject` / closing the last Job handle ends all of them.
#![cfg(windows)]
#![deny(clippy::undocumented_unsafe_blocks)]

mod support;

use std::io::Write;
use std::os::windows::io::{AsRawHandle, OwnedHandle};
use std::os::windows::process::CommandExt;
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use support::win::{self, ConPty, Job};
use windows_sys::Win32::System::Threading::{
    CREATE_NO_WINDOW, CREATE_SUSPENDED, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SET_QUOTA, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE,
};

const LONG_PING: &str = "ping -n 60 127.0.0.1 >nul";

fn until(limit: Duration, mut done: impl FnMut() -> bool) -> bool {
    let start = Instant::now();
    while start.elapsed() < limit {
        if done() {
            return true;
        }
        thread::sleep(Duration::from_millis(50));
    }
    done()
}

fn spawn_suspended(script: &str) -> std::process::Child {
    Command::new("cmd.exe")
        // raw_arg: cmd does not understand the \" escaping Rust would apply to quotes.
        .raw_arg(format!("/d /c {script}"))
        .creation_flags(CREATE_SUSPENDED | CREATE_NO_WINDOW)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn cmd.exe suspended")
}

#[test]
fn a_pseudoconsole_child_handle_goes_straight_into_a_kill_on_close_job() {
    let mut pty = ConPty::new(80, 25).expect("CreatePseudoConsole");
    let reader = win::drain_answering_dsr(&mut pty);
    // `pause` holds cmd until we press a key, so ping starts only after the assignment (the shim
    // of 2.1 plays the same role by waiting for IsProcessInJob).
    let child = pty.spawn(&format!("cmd.exe /d /c pause >nul & {LONG_PING}"), None, None).expect("spawn on the pseudoconsole");
    let job = Job::kill_on_close().expect("job");

    job.assign(child.process.as_raw_handle()).expect("AssignProcessToJobObject with the CreateProcessW handle");
    assert!(job.contains(child.process.as_raw_handle()).unwrap(), "IsProcessInJob(child, J)");
    assert!(win::is_in_job(child.process.as_raw_handle(), std::ptr::null_mut()).unwrap());

    let input = pty.input.as_mut().unwrap();
    // Keep pressing Enter until pause has returned and ping is running inside the job.
    let joined = until(Duration::from_secs(30), || {
        let _ = input.write_all(b"\r").and_then(|()| input.flush());
        let pids = job.pids().unwrap();
        win::names(&pids).iter().any(|(_, name)| name.eq_ignore_ascii_case("PING.EXE"))
    });
    assert!(joined, "ping joins the job: {:?}", win::names(&job.pids().unwrap()));

    job.terminate(1).expect("TerminateJobObject");
    assert!(win::wait(child.process.as_raw_handle(), 20_000), "the child ends with the job");
    assert_eq!(win::exit_code(child.process.as_raw_handle()).unwrap(), 1);
    assert!(until(Duration::from_secs(20), || job.accounting().unwrap().ActiveProcesses == 0), "ActiveProcesses == 0");

    pty.close();
    drop(pty);
    reader.join().unwrap();
}

#[test]
fn the_v1_fallback_handles_have_enough_rights_too() {
    let mut pty = ConPty::new(80, 25).expect("CreatePseudoConsole");
    let reader = win::drain_answering_dsr(&mut pty);
    let a = pty.spawn(&format!("cmd.exe /d /c {LONG_PING}"), None, None).expect("spawn a");
    let b = pty.spawn(&format!("cmd.exe /d /c {LONG_PING}"), None, None).expect("spawn b");

    // Fallback 1: DuplicateHandle down to exactly PROCESS_SET_QUOTA | PROCESS_TERMINATE.
    let narrow = win::duplicate_with(a.process.as_raw_handle(), PROCESS_SET_QUOTA | PROCESS_TERMINATE).expect("duplicate");
    let job_a = Job::kill_on_close().unwrap();
    job_a.assign(narrow.as_raw_handle()).expect("assign through the narrowed duplicate");
    assert!(job_a.contains(a.process.as_raw_handle()).unwrap());

    // Fallback 2: OpenProcess by pid while our creator handle pins the pid.
    let opened = win::open_process(b.pid, PROCESS_SET_QUOTA | PROCESS_TERMINATE).expect("OpenProcess");
    let job_b = Job::kill_on_close().unwrap();
    job_b.assign(opened.as_raw_handle()).expect("assign through OpenProcess");
    assert!(job_b.contains(b.process.as_raw_handle()).unwrap());

    drop(job_a);
    drop(job_b);
    assert!(win::wait(a.process.as_raw_handle(), 20_000), "a ends when its job is closed");
    assert!(win::wait(b.process.as_raw_handle(), 20_000), "b ends when its job is closed");
    pty.close();
    drop(pty);
    reader.join().unwrap();
}

#[test]
fn a_suspended_child_is_in_the_job_before_it_runs_and_its_grandchildren_die_with_the_job() {
    let job = Job::kill_on_close().unwrap();
    // Grandchildren through a pipeline (cmd starts each side itself); no `start`, no window.
    let mut child = spawn_suspended(&format!("ping -n 60 127.0.0.1 | ping -n 60 127.0.0.1 | {LONG_PING}"));
    job.assign(child.as_raw_handle()).expect("assign the suspended child");
    assert_eq!(job.pids().unwrap(), vec![child.id() as usize], "only the suspended child is in the job");

    assert_eq!(win::resume_only_thread(child.id()).expect("resume via Toolhelp"), 1, "exactly one thread");
    let pings = || win::names(&job.pids().unwrap()).iter().filter(|(_, n)| n.eq_ignore_ascii_case("PING.EXE")).count();
    let all = until(Duration::from_secs(30), || pings() >= 3);
    eprintln!("V1 suspended child: job members {:?}", win::names(&job.pids().unwrap()));
    assert!(all, "three pings in the job");

    job.terminate(1).expect("TerminateJobObject");
    let status = child.wait().unwrap();
    assert_eq!(status.code(), Some(1));
    assert!(until(Duration::from_secs(20), || job.accounting().unwrap().ActiveProcesses == 0), "ActiveProcesses == 0");
}

#[test]
fn closing_the_last_job_handle_kills_every_member() {
    let job = Job::kill_on_close().unwrap();
    let mut child = spawn_suspended(&format!("ping -n 60 127.0.0.1 | {LONG_PING}"));
    job.assign(child.as_raw_handle()).unwrap();
    win::resume_only_thread(child.id()).unwrap();
    let pings = || win::names(&job.pids().unwrap()).iter().filter(|(_, n)| n.eq_ignore_ascii_case("PING.EXE")).count();
    assert!(until(Duration::from_secs(30), || pings() >= 2), "members: {:?}", win::names(&job.pids().unwrap()));

    let members: Vec<OwnedHandle> = job
        .pids()
        .unwrap()
        .into_iter()
        .filter_map(|pid| win::open_process(pid as u32, PROCESS_SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION).ok())
        .collect();
    assert!(members.len() >= 3);
    drop(job);
    for member in &members {
        assert!(win::wait(member.as_raw_handle(), 20_000), "member {} ends on close", win::pid_of(member.as_raw_handle()));
    }
    child.wait().unwrap();
}
