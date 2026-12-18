//! Toolhelp snapshots (`CreateToolhelp32Snapshot`): the process table (id, parent id, image name)
//! and the threads of one process. Used to resume a child started with `CREATE_SUSPENDED`
//! (design 2.1, process layer) and by the degraded tree kill.
//!
//! A snapshot is a point-in-time copy: ids in it are not pinned. Anything acting on an entry must
//! first open it and check its identity (see [`super::degraded`]).

use std::io;
use std::mem::size_of;
use std::os::windows::io::{AsRawHandle, OwnedHandle};

use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS, TH32CS_SNAPTHREAD, THREADENTRY32,
    Thread32First, Thread32Next,
};
use windows_sys::Win32::System::Threading::{
    GetProcessIdOfThread, OpenThread, ResumeThread, THREAD_QUERY_LIMITED_INFORMATION, THREAD_SUSPEND_RESUME,
};

use super::sys::owned;

/// One row of the process table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessEntry {
    pub pid: u32,
    /// The id of the process that created it. May name a process that has exited since, or a
    /// later process that reused the id: compare creation times before trusting it.
    pub parent_pid: u32,
    /// The executable's file name, for example `node.exe`.
    pub exe: String,
}

fn snapshot(flags: u32) -> io::Result<OwnedHandle> {
    // SAFETY: plain call with no pointers; the result is checked by `owned`.
    owned(unsafe { CreateToolhelp32Snapshot(flags, 0) })
}

/// The process table at this moment.
pub fn processes() -> io::Result<Vec<ProcessEntry>> {
    let snap = snapshot(TH32CS_SNAPPROCESS)?;
    let mut entry = PROCESSENTRY32W { dwSize: size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
    let mut out = Vec::new();
    // SAFETY: `dwSize` is set as the API requires; the snapshot handle is open; `entry` outlives
    // the call.
    let mut more = unsafe { Process32FirstW(snap.as_raw_handle(), &mut entry) } != 0;
    while more {
        let len = entry.szExeFile.iter().position(|&c| c == 0).unwrap_or(entry.szExeFile.len());
        out.push(ProcessEntry {
            pid: entry.th32ProcessID,
            parent_pid: entry.th32ParentProcessID,
            exe: String::from_utf16_lossy(&entry.szExeFile[..len]),
        });
        // SAFETY: as above.
        more = unsafe { Process32NextW(snap.as_raw_handle(), &mut entry) } != 0;
    }
    Ok(out)
}

/// Ids of the threads that belong to process `pid` at this moment.
pub fn threads_of(pid: u32) -> io::Result<Vec<u32>> {
    let snap = snapshot(TH32CS_SNAPTHREAD)?;
    let mut entry = THREADENTRY32 { dwSize: size_of::<THREADENTRY32>() as u32, ..Default::default() };
    let mut out = Vec::new();
    // SAFETY: `dwSize` is set as the API requires; the snapshot handle is open; `entry` outlives
    // the call.
    let mut more = unsafe { Thread32First(snap.as_raw_handle(), &mut entry) } != 0;
    while more {
        if entry.th32OwnerProcessID == pid {
            out.push(entry.th32ThreadID);
        }
        // SAFETY: as above.
        more = unsafe { Thread32Next(snap.as_raw_handle(), &mut entry) } != 0;
    }
    Ok(out)
}

/// Resumes every thread of `pid` once (`ResumeThread`) and returns how many there were. Meant for
/// a process started with `CREATE_SUSPENDED`, whose only thread is the suspended main thread; a
/// thread that was not suspended is left as it is (its suspend count is already 0).
///
/// The caller must pin `pid` (hold a handle to the process) so the id cannot have been reused;
/// [`super::Job::adopt_suspended`] does.
pub(crate) fn resume_threads_of(pid: u32) -> io::Result<usize> {
    let threads = threads_of(pid)?;
    if threads.is_empty() {
        return Err(io::Error::other(format!("process {pid} has no thread to resume")));
    }
    let mut resumed = 0;
    for &tid in &threads {
        // SAFETY: plain call with no pointers; the result is checked by `owned`.
        let thread = owned(unsafe { OpenThread(THREAD_SUSPEND_RESUME | THREAD_QUERY_LIMITED_INFORMATION, 0, tid) })?;
        // A thread id from the snapshot may have been reused by now; only touch it if the open
        // thread still belongs to `pid`.
        // SAFETY: the thread handle is open with THREAD_QUERY_LIMITED_INFORMATION.
        if unsafe { GetProcessIdOfThread(thread.as_raw_handle()) } != pid {
            continue;
        }
        // SAFETY: the thread handle is open with THREAD_SUSPEND_RESUME.
        if unsafe { ResumeThread(thread.as_raw_handle()) } == u32::MAX {
            return Err(io::Error::last_os_error());
        }
        resumed += 1;
    }
    if resumed == 0 {
        return Err(io::Error::other(format!("process {pid} has no thread to resume")));
    }
    Ok(resumed)
}
