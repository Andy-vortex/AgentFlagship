//! The Job half of `contain::windows` (design `stage1-process-containment.md` 2.1, 7.3), Windows
//! only. Started as the K1v V1 probe; now runs against the product API.
//!
//! - The process handle a ConPTY spawn returns (created exactly like portable-pty 0.9.0) goes
//!   straight into a kill-on-close Job through `Process::from_raw_pinned`, and so do the two
//!   fallback handles of V1.
//! - A child started with `CREATE_SUSPENDED` is in the Job before it runs (`adopt_suspended`);
//!   once resumed, its grandchildren (detached ones included) are in the Job too, and
//!   `terminate` / dropping the last Job handle ends all of them.
//! - The member list, the process id list past its first buffer, the degraded tree kill.
//!
//! No window is ever shown: children get `CREATE_NO_WINDOW` or a pseudoconsole; the one case
//! that needs a real new console (`start`) runs only when `CI` is set.
#![cfg(windows)]
#![deny(clippy::undocumented_unsafe_blocks)]

mod support;

use std::fs;
use std::io::Write;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use contain::common::{HowFound, Pid};
use contain::windows::{CREATE_NO_WINDOW, CREATE_SUSPENDED, Job, Process, Suspended, degraded, toolhelp};
use support::win::{self, ConPty};
use windows_sys::Win32::Foundation::{ERROR_IO_PENDING, GENERIC_READ, INVALID_HANDLE_VALUE, WAIT_OBJECT_0};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAG_OVERLAPPED, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
};
use windows_sys::Win32::System::IO::{DeviceIoControl, OVERLAPPED};
use windows_sys::Win32::System::Threading::{CreateEventW, PROCESS_SET_QUOTA, PROCESS_TERMINATE, WaitForSingleObject};

const LONG_PING: &str = "ping -n 60 127.0.0.1 >nul";
const LIMIT: Duration = Duration::from_secs(30);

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

/// Image names of the Job's members (diagnostics and "is ping running in it yet").
fn member_names(job: &Job) -> Vec<(Pid, String)> {
    let table = toolhelp::processes().unwrap();
    job.process_ids()
        .unwrap()
        .into_iter()
        .map(|pid| (pid, table.iter().find(|e| e.pid == pid).map_or_else(|| "?".to_string(), |e| e.exe.clone())))
        .collect()
}

fn count(job: &Job, exe: &str) -> usize {
    member_names(job).iter().filter(|(_, n)| n.eq_ignore_ascii_case(exe)).count()
}

fn spawn_cmd(script: &str, flags: u32) -> Child {
    Command::new("cmd.exe")
        // raw_arg: cmd does not understand the \" escaping Rust would apply to quotes.
        .raw_arg(format!("/d /c {script}"))
        .creation_flags(flags | CREATE_NO_WINDOW)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn cmd.exe")
}

fn pinned(child: &Child) -> Process {
    Process::from_raw_pinned(child.as_raw_handle(), child.id()).expect("pin the child")
}

struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Scratch {
        let dir = std::env::temp_dir().join(format!("contain-job-{name}-{}", std::process::id()));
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

#[test]
fn a_pseudoconsole_child_handle_goes_straight_into_a_kill_on_close_job() {
    let mut pty = ConPty::new(80, 25).expect("CreatePseudoConsole");
    let reader = win::drain_answering_dsr(&mut pty);
    // `pause` holds cmd until we press a key, so ping starts only after the assignment (the shim
    // of 2.1 plays the same role by waiting until it is alone in its Job).
    let child = pty.spawn(&format!("cmd.exe /d /c pause >nul & {LONG_PING}"), None, None).expect("spawn on the pseudoconsole");
    let job = Job::new().expect("job");
    let process = Process::from_raw_pinned(child.process.as_raw_handle(), child.pid).expect("wrap the CreateProcessW handle");
    assert_eq!(process.pid(), child.pid);

    job.assign(&process).expect("AssignProcessToJobObject with the CreateProcessW handle");
    assert!(job.contains(&process).unwrap(), "IsProcessInJob(child, J)");

    let input = pty.input.as_mut().unwrap();
    // Keep pressing Enter until pause has returned and ping is running inside the job.
    let joined = until(LIMIT, || {
        let _ = input.write_all(b"\r").and_then(|()| input.flush());
        count(&job, "PING.EXE") == 1
    });
    assert!(joined, "ping joins the job: {:?}", member_names(&job));
    let members = job.members().unwrap();
    assert!(members.iter().all(|m| m.how_found == HowFound::Job));
    assert!(members.iter().any(|m| m.id == process.identity()), "the child is listed with its identity: {members:?}");

    job.terminate(1).expect("TerminateJobObject");
    assert!(process.wait(LIMIT), "the child ends with the job");
    assert_eq!(process.exit_code().unwrap(), Some(1));
    assert!(job.wait_empty(LIMIT).unwrap(), "ActiveProcesses == 0");
    assert!(job.members().unwrap().is_empty());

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

    // Fallback 1: DuplicateHandle down to exactly PROCESS_SET_QUOTA | PROCESS_TERMINATE. This is a
    // property of the system (such a handle cannot even read the creation time, so it is not a
    // `Process`); checked with the probe helper.
    let narrow = win::duplicate_with(a.process.as_raw_handle(), PROCESS_SET_QUOTA | PROCESS_TERMINATE).expect("duplicate");
    let job_a = win::Job::kill_on_close().unwrap();
    job_a.assign(narrow.as_raw_handle()).expect("assign through the narrowed duplicate");
    assert!(job_a.contains(a.process.as_raw_handle()).unwrap());

    // Fallback 2: `Process::open` by pid while our creator handle pins the pid.
    let opened = Process::open(b.pid).expect("OpenProcess");
    let job_b = Job::new().unwrap();
    job_b.assign(&opened).expect("assign through OpenProcess");
    assert!(job_b.contains(&opened).unwrap());

    drop(job_a);
    drop(job_b);
    assert!(win::wait(a.process.as_raw_handle(), 20_000), "a ends when its job is closed");
    assert!(opened.wait(LIMIT), "b ends when its job is closed");
    pty.close();
    drop(pty);
    reader.join().unwrap();
}

#[test]
fn a_raw_handle_for_another_pid_is_refused() {
    let mut child = spawn_cmd(LONG_PING, CREATE_SUSPENDED);
    let err = Process::from_raw_pinned(child.as_raw_handle(), child.id() + 4).unwrap_err();
    assert!(err.to_string().contains("expected"), "{err}");
    let process = pinned(&child);
    assert!(process.is_running());
    assert_eq!(process.exit_code().unwrap(), None);
    process.terminate(3).unwrap();
    assert_eq!(child.wait().unwrap().code(), Some(3));
    assert_eq!(process.exit_code().unwrap(), Some(3));
}

#[test]
fn a_suspended_child_is_in_the_job_before_it_runs_and_its_grandchildren_die_with_the_job() {
    let job = Job::new().unwrap();
    // Grandchildren through a pipeline (cmd starts each side itself); no `start`, no window.
    let mut child = spawn_cmd(&format!("ping -n 60 127.0.0.1 | ping -n 60 127.0.0.1 | {LONG_PING}"), CREATE_SUSPENDED);
    let process = pinned(&child);
    job.assign(&process).expect("assign the suspended child");
    assert_eq!(job.process_ids().unwrap(), vec![child.id()], "only the suspended child is in the job");
    assert_eq!(toolhelp::threads_of(child.id()).unwrap().len(), 1, "exactly one (suspended) thread");

    // `adopt_suspended` = assign (again: a no-op for a member) + resume.
    job.adopt_suspended(&process).expect("resume via Toolhelp");
    let all = until(LIMIT, || count(&job, "PING.EXE") >= 3);
    eprintln!("suspended child: job members {:?}", member_names(&job));
    assert!(all, "three pings in the job");

    job.terminate(1).expect("TerminateJobObject");
    assert_eq!(child.wait().unwrap().code(), Some(1));
    assert!(job.wait_empty(LIMIT).unwrap(), "ActiveProcesses == 0");
}

#[test]
fn a_detached_grandchild_of_an_exited_child_is_still_in_the_job_and_dies_with_it() {
    let scratch = Scratch::new("detached");
    let pid_file = scratch.0.join("grandchild.pid");
    // The child starts a detached node (DETACHED_PROCESS, no console, no window), records its pid
    // and exits: the grandchild is an orphan whose parent is gone.
    let script = "const {spawn}=require('child_process');const fs=require('fs');\
                  const g=spawn(process.execPath,['-e','setInterval(()=>{},1000)'],{detached:true,stdio:'ignore',windowsHide:true});\
                  fs.writeFileSync(process.argv[1],String(g.pid));g.unref();";
    let mut child = Command::new("node")
        .args(["-e", script])
        .arg(&pid_file)
        .creation_flags(CREATE_SUSPENDED | CREATE_NO_WINDOW)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn node suspended");
    let job = Job::new().unwrap();
    job.adopt_suspended(&pinned(&child)).expect("adopt");
    assert_eq!(child.wait().unwrap().code(), Some(0), "the child exits on its own");
    assert!(until(LIMIT, || fs::read_to_string(&pid_file).is_ok_and(|s| !s.is_empty())), "the grandchild pid was written");
    let gpid: Pid = fs::read_to_string(&pid_file).unwrap().trim().parse().unwrap();

    // The grandchild is pinned through the job's member list (it is in the job, so it is ours).
    assert!(job.process_ids().unwrap().contains(&gpid), "detached grandchild is in the job: {:?}", member_names(&job));
    let grandchild = Process::open(gpid).expect("open the grandchild");
    assert!(job.contains(&grandchild).unwrap());
    assert!(grandchild.is_running());

    job.terminate(1).unwrap();
    assert!(grandchild.wait(LIMIT), "the detached grandchild ends with the job");
    assert!(job.wait_empty(LIMIT).unwrap());
}

#[test]
fn closing_the_last_job_handle_kills_every_member() {
    let job = Job::new().unwrap();
    let mut child = spawn_cmd(&format!("ping -n 60 127.0.0.1 | {LONG_PING}"), CREATE_SUSPENDED);
    job.adopt_suspended(&pinned(&child)).unwrap();
    assert!(until(LIMIT, || count(&job, "PING.EXE") >= 2), "members: {:?}", member_names(&job));

    let members: Vec<Process> = job.process_ids().unwrap().into_iter().filter_map(|pid| Process::open(pid).ok()).collect();
    assert!(members.len() >= 3);
    drop(job);
    for member in &members {
        assert!(member.wait(LIMIT), "member {} ends on close", member.pid());
    }
    child.wait().unwrap();
}

fn grown(file: &std::path::Path) -> u64 {
    fs::metadata(file).map_or(0, |m| m.len())
}

/// One member writes; another keeps starting processes that write, so that the members change while they
/// are being stopped. Both stand still while a process outside the Job goes on.
#[test]
fn a_suspended_job_stands_still_with_what_it_was_just_starting_until_resumed_and_ends_when_closed() {
    let scratch = Scratch::new("suspend");
    let [writes, starts, outside] = ["writes", "starts", "outside"].map(|name| scratch.0.join(name));
    let write = |file: &std::path::Path| format!("for /l %i in (1,0,2) do @(echo.>>\"{}\" & ping -n 1 127.0.0.1 >nul)", file.display());
    let start = |file: &std::path::Path| format!("for /l %i in (1,0,2) do @cmd /d /c echo.^>^>\"{}\"", file.display());
    let job = Job::new().unwrap();
    let mut inside = [spawn_cmd(&write(&writes), CREATE_SUSPENDED), spawn_cmd(&start(&starts), CREATE_SUSPENDED)];
    for child in &inside {
        job.adopt_suspended(&pinned(child)).unwrap();
    }
    // A Job of its own only ends it with the test.
    let other_job = Job::new().unwrap();
    let mut other = spawn_cmd(&write(&outside), CREATE_SUSPENDED);
    other_job.adopt_suspended(&pinned(&other)).unwrap();
    let goes_on = |n: u64| {
        let from = grown(&outside);
        assert!(until(LIMIT, || grown(&outside) >= from + n), "the process outside stands still");
    };
    assert!(until(LIMIT, || grown(&writes) > 0 && grown(&starts) > 0), "both write");

    for _ in 0..10 {
        let mut held = Suspended::default();
        job.suspend_all(&mut held).expect("suspend every member");
        assert!(held.pids().len() >= 2, "{:?}", member_names(&job));
        goes_on(2);
        let at = (grown(&writes), grown(&starts));
        goes_on(20);
        assert_eq!((grown(&writes), grown(&starts)), at, "{:?}", member_names(&job));
        held.resume().expect("resume every member");
        assert!(held.pids().is_empty());
        assert!(until(LIMIT, || grown(&writes) > at.0 && grown(&starts) > at.1), "both go on");
    }

    // What a kernel that is killed leaves behind: its Job closes while the members are suspended.
    let mut held = Suspended::default();
    job.suspend_all(&mut held).unwrap();
    let members: Vec<Process> = held.pids().into_iter().filter_map(|pid| Process::open(pid).ok()).collect();
    assert!(members.len() >= 2);
    drop(job);
    for member in &members {
        assert!(member.wait(LIMIT), "suspended member {} ends on close", member.pid());
    }
    for child in &mut inside {
        child.wait().unwrap();
    }
    other_job.terminate(1).unwrap();
    other.wait().unwrap();
}

/// Another program has the file, as scanners and backups do (a batch oplock): who opens it to write waits inside that very
/// call until it lets go.
struct Holder(OwnedHandle, Box<OVERLAPPED>, OwnedHandle);

impl Holder {
    fn of(file: &std::path::Path) -> Holder {
        const FSCTL_REQUEST_BATCH_OPLOCK: u32 = 0x0009_0008;
        let name: Vec<u16> = file.as_os_str().encode_wide().chain([0]).collect();
        let share = FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE;
        // SAFETY: `name` ends with a zero; the handles are checked below and owned from then on.
        let (raw, event) = unsafe {
            let raw = CreateFileW(
                name.as_ptr(),
                GENERIC_READ,
                share,
                std::ptr::null(),
                OPEN_EXISTING,
                FILE_FLAG_OVERLAPPED,
                std::ptr::null_mut(),
            );
            (raw, CreateEventW(std::ptr::null(), 1, 0, std::ptr::null()))
        };
        assert!(raw != INVALID_HANDLE_VALUE && !event.is_null(), "{}", std::io::Error::last_os_error());
        // SAFETY: both are open, and nobody else has them.
        let (handle, told) = unsafe { (OwnedHandle::from_raw_handle(raw), OwnedHandle::from_raw_handle(event)) };
        let mut overlapped = Box::new(OVERLAPPED { hEvent: event, ..Default::default() });
        // SAFETY: `overlapped` is boxed and lives until the handle is closed, which ends the request.
        let done = unsafe {
            DeviceIoControl(
                raw,
                FSCTL_REQUEST_BATCH_OPLOCK,
                std::ptr::null(),
                0,
                std::ptr::null_mut(),
                0,
                std::ptr::null_mut(),
                &mut *overlapped,
            )
        };
        let error = std::io::Error::last_os_error();
        assert!(done == 0 && error.raw_os_error() == Some(ERROR_IO_PENDING as i32), "the file is not held: {error}");
        Holder(handle, overlapped, told)
    }

    /// Returns once somebody is inside the call that opens it.
    fn somebody_waits(&self) {
        // SAFETY: the event is open.
        let told = unsafe { WaitForSingleObject(self.2.as_raw_handle(), LIMIT.as_millis() as u32) };
        assert_eq!(told, WAIT_OBJECT_0, "nobody opens it");
    }

    fn lets_go(self) {
        let Holder(file, overlapped, told) = self;
        drop(file);
        // SAFETY: the event is open; closing the file ended the request, which sets it.
        unsafe { WaitForSingleObject(told.as_raw_handle(), LIMIT.as_millis() as u32) };
        drop(overlapped);
    }
}

/// What may be said of members that are suspended (platforms.md 16): they start nothing new. Not that no file changes any
/// more: a call that the system had from them before ends when it can, here once another program lets go of the file.
#[test]
fn a_suspended_member_starts_nothing_new_but_what_the_system_had_from_it_may_still_end() {
    let scratch = Scratch::new("suspend-inside");
    let [kept, next] = ["kept", "next"].map(|name| scratch.0.join(name));
    fs::write(&kept, "the text of the user").unwrap();
    let holder = Holder::of(&kept);
    let job = Job::new().unwrap();
    // Empties the file and writes it anew, then writes another one.
    let mut member = spawn_cmd(&format!("echo new>\"{}\"& echo.>\"{}\"", kept.display(), next.display()), CREATE_SUSPENDED);
    job.adopt_suspended(&pinned(&member)).unwrap();
    holder.somebody_waits();
    let mut held = Suspended::default();
    job.suspend_all(&mut held).expect("it stands, inside its call");
    assert_eq!(fs::metadata(&kept).unwrap().len(), 20, "nothing has come of it yet");
    holder.lets_go();
    assert!(until(LIMIT, || grown(&kept) == 0), "the call that it was in did not end: {} bytes", grown(&kept));
    // As much of the same work as it has left, done by somebody who is not suspended.
    let other = scratch.0.join("other");
    assert!(spawn_cmd(&format!("echo new>\"{0}\"& echo.>\"{0}2\"", other.display()), 0).wait().unwrap().success());
    assert!(grown(&other) > 0);
    assert_eq!((grown(&kept), next.exists()), (0, false), "it went on");
    held.resume().unwrap();
    assert!(until(LIMIT, || next.exists()) && member.wait().unwrap().success());
    assert_eq!(fs::read_to_string(&kept).unwrap().trim(), "new");
}

/// More members than the first buffer of the process id list holds (64).
#[test]
fn the_process_id_list_grows_past_its_first_buffer() {
    let job = Job::new().unwrap();
    let mut children: Vec<Child> = (0..70)
        .map(|_| {
            Command::new("ping.exe")
                .args(["-n", "60", "127.0.0.1"])
                .creation_flags(CREATE_SUSPENDED | CREATE_NO_WINDOW)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .expect("spawn ping suspended")
        })
        .collect();
    for child in &children {
        job.assign(&pinned(child)).unwrap();
    }
    let mut ids = job.process_ids().unwrap();
    ids.sort_unstable();
    let mut expected: Vec<Pid> = children.iter().map(Child::id).collect();
    expected.sort_unstable();
    assert_eq!(ids, expected);
    assert_eq!(job.active_processes().unwrap(), 70);

    job.terminate(1).unwrap();
    for child in &mut children {
        assert_eq!(child.wait().unwrap().code(), Some(1));
    }
    assert!(job.wait_empty(LIMIT).unwrap());
}

/// `cmd /c start` opens a new console window, so this runs on CI only (design 2.1: processes with
/// `CREATE_NEW_CONSOLE` stay in the Job).
#[test]
fn a_new_console_process_stays_in_the_job_ci_only() {
    if std::env::var_os("CI").is_none() {
        eprintln!("skipped: needs a real new console window; runs only when CI is set");
        return;
    }
    let job = Job::new().unwrap();
    let mut child = spawn_cmd("start \"\" /min ping -n 60 127.0.0.1", CREATE_SUSPENDED);
    job.adopt_suspended(&pinned(&child)).unwrap();
    child.wait().unwrap();
    assert!(until(LIMIT, || count(&job, "PING.EXE") == 1), "the new-console ping is in the job: {:?}", member_names(&job));
    job.terminate(1).unwrap();
    assert!(job.wait_empty(LIMIT).unwrap());
}

/// The degraded mode of 2.1: no Job; the tree is found by parent ids and creation times and ended
/// process by process. An unrelated process started at the same time is left alone.
#[test]
fn the_degraded_tree_kill_ends_the_tree_and_nothing_else() {
    let mut root = spawn_cmd(&format!("ping -n 60 127.0.0.1 | {LONG_PING}"), 0);
    let mut bystander = spawn_cmd(LONG_PING, 0);
    let root_process = pinned(&root);
    let bystander_process = pinned(&bystander);

    let pings_under_root = || {
        let table = toolhelp::processes().unwrap();
        let mut seen = vec![root.id()];
        let mut i = 0;
        while i < seen.len() {
            let parent = seen[i];
            seen.extend(table.iter().filter(|e| e.parent_pid == parent && e.pid != parent).map(|e| e.pid));
            i += 1;
        }
        table.iter().filter(|e| seen.contains(&e.pid) && e.exe.eq_ignore_ascii_case("PING.EXE")).map(|e| e.pid).collect::<Vec<_>>()
    };
    assert!(until(LIMIT, || pings_under_root().len() >= 2), "two pings under the root");
    let pings: Vec<Process> = pings_under_root().into_iter().map(|pid| Process::open(pid).unwrap()).collect();

    let report = degraded::kill_tree(&root_process).expect("kill_tree");
    eprintln!("degraded kill: {:?}", report.iter().map(|k| (k.pid, k.exe.as_str(), k.result.is_ok())).collect::<Vec<_>>());
    assert_eq!(report[0].pid, root.id(), "root first");
    for ping in &pings {
        assert!(report.iter().any(|k| k.pid == ping.pid() && k.result.is_ok()), "ping {} was ended", ping.pid());
        assert!(ping.wait(LIMIT), "ping {} is gone", ping.pid());
    }
    assert_eq!(root.wait().unwrap().code(), Some(contain::windows::TERMINATED_EXIT_CODE as i32));
    assert!(!report.iter().any(|k| k.pid == bystander.id()));
    assert!(bystander_process.is_running(), "the bystander is not part of the tree");

    // Clean up the bystander and its ping through the same function.
    degraded::kill_tree(&bystander_process).unwrap();
    bystander.wait().unwrap();
}
