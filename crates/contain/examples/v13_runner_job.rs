//! K1v V13 (design `stage1-process-containment.md` 9.1, 7.2): which Job, if any, the current
//! process runs in (on the windows-2025 runner: the job step's Job), with its limit flags and
//! accounting, and whether a fresh kill-on-close Job can still be nested under it. Observation
//! only; prints and exits 0. Not applicable off Windows.
#![deny(clippy::undocumented_unsafe_blocks)]

#[cfg(windows)]
#[path = "../tests/support/win.rs"]
mod win;

#[cfg(windows)]
fn main() {
    use std::os::windows::io::AsRawHandle;
    use std::os::windows::process::CommandExt;
    use std::process::{Command, Stdio};
    use windows_sys::Win32::System::JobObjects::*;
    use windows_sys::Win32::System::Threading::{CREATE_NO_WINDOW, CREATE_SUSPENDED};

    let me = win::current_process();
    println!("V13 IsProcessInJob(self, NULL) = {:?}", win::is_in_job(me, std::ptr::null_mut()));
    match win::extended_limits(std::ptr::null_mut()) {
        Ok(info) => {
            let flags = info.BasicLimitInformation.LimitFlags;
            let named = [
                (JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, "KILL_ON_JOB_CLOSE"),
                (JOB_OBJECT_LIMIT_BREAKAWAY_OK, "BREAKAWAY_OK"),
                (JOB_OBJECT_LIMIT_SILENT_BREAKAWAY_OK, "SILENT_BREAKAWAY_OK"),
                (JOB_OBJECT_LIMIT_DIE_ON_UNHANDLED_EXCEPTION, "DIE_ON_UNHANDLED_EXCEPTION"),
                (JOB_OBJECT_LIMIT_ACTIVE_PROCESS, "ACTIVE_PROCESS"),
                (JOB_OBJECT_LIMIT_JOB_MEMORY, "JOB_MEMORY"),
                (JOB_OBJECT_LIMIT_PROCESS_MEMORY, "PROCESS_MEMORY"),
                (JOB_OBJECT_LIMIT_JOB_TIME, "JOB_TIME"),
            ];
            let set: Vec<&str> = named.iter().filter(|(bit, _)| flags & bit != 0).map(|(_, n)| *n).collect();
            println!(
                "V13 own job: LimitFlags = {flags:#x} {set:?}, ActiveProcessLimit = {}",
                info.BasicLimitInformation.ActiveProcessLimit
            );
        }
        Err(e) => println!("V13 QueryInformationJobObject(NULL, ExtendedLimit) -> {e}"),
    }
    match win::accounting(std::ptr::null_mut()) {
        Ok(a) => println!("V13 own job: ActiveProcesses = {}, TotalProcesses = {}", a.ActiveProcesses, a.TotalProcesses),
        Err(e) => println!("V13 QueryInformationJobObject(NULL, Accounting) -> {e}"),
    }
    match win::process_ids(std::ptr::null_mut()) {
        Ok(pids) => println!("V13 own job members (first 256): {:?}", win::names(&pids)),
        Err(e) => println!("V13 QueryInformationJobObject(NULL, ProcessIdList) -> {e}"),
    }

    // Nesting: a child of this (possibly jobbed) process goes into a new kill-on-close Job.
    let job = win::Job::kill_on_close().unwrap();
    let mut child = Command::new("cmd.exe")
        .raw_arg("/d /c ping -n 30 127.0.0.1 >nul")
        .creation_flags(CREATE_SUSPENDED | CREATE_NO_WINDOW)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    let assigned = job.assign(child.as_raw_handle());
    println!(
        "V13 nested kill-on-close job: assign -> {assigned:?}; child in J = {:?}; child in any job = {:?}",
        job.contains(child.as_raw_handle()),
        win::is_in_job(child.as_raw_handle(), std::ptr::null_mut())
    );
    win::resume_only_thread(child.id()).unwrap();
    job.terminate(1).unwrap();
    println!("V13 child after TerminateJobObject: {:?}", child.wait().map(|s| s.code()));
}

#[cfg(not(windows))]
fn main() {
    println!("V13 not applicable on this platform (Windows only)");
}
