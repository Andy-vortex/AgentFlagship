//! [`Process`]: a process handle this crate owns, with the process id and creation time read
//! from it once. Holding the handle pins the process id (Windows does not reuse the id of a
//! process while any handle to it is open), so everything done through a `Process` reaches the
//! process it was made from, never a later process that got the same id (design 1.3, 5).

use std::io;
use std::os::windows::io::{AsHandle, AsRawHandle, BorrowedHandle, OwnedHandle, RawHandle};
use std::ptr;
use std::time::Duration;

use windows_sys::Win32::Foundation::{DUPLICATE_SAME_ACCESS, DuplicateHandle, FILETIME, HANDLE, WAIT_OBJECT_0, WAIT_TIMEOUT};
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, GetExitCodeProcess, GetProcessId, GetProcessTimes, INFINITE, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    PROCESS_SET_QUOTA, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE, TerminateProcess, WaitForSingleObject,
};

use super::sys::{check, owned, ticks};
use crate::common::{Identity, Pid, StartTime};

/// The rights [`Process::open`] asks for: wait, read times and exit code, assign to a Job,
/// terminate.
const OPEN_RIGHTS: u32 = PROCESS_SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SET_QUOTA | PROCESS_TERMINATE;

/// A process handle owned by this crate (closed on drop), with its id and creation time.
#[derive(Debug)]
pub struct Process {
    handle: OwnedHandle,
    id: Identity,
}

impl Process {
    /// A new handle to the process `handle` refers to, with the same access rights (for a
    /// creator's handle: all of them). The caller keeps its own handle.
    pub fn duplicate(handle: BorrowedHandle<'_>) -> io::Result<Process> {
        Process::from_duplicated(duplicate_same_access(handle.as_raw_handle())?)
    }

    /// Like [`Process::duplicate`], for callers that only have a raw handle value: the kernel gets
    /// one from tokio (`Child::raw_handle`) and from portable-pty (`Child::as_raw_handle`), and it
    /// cannot borrow it without `unsafe`. The value is only ever passed to `DuplicateHandle`,
    /// which fails on a value that is not an open handle; the copy must then be a process handle
    /// whose id is `expected_pid`, otherwise this fails too. So a stale value can at worst fail,
    /// and cannot hand back some other process. The caller keeps ownership of `raw`.
    pub fn from_raw_pinned(raw: RawHandle, expected_pid: Pid) -> io::Result<Process> {
        let process = Process::from_duplicated(duplicate_same_access(raw)?)?;
        if process.id.pid != expected_pid {
            return Err(io::Error::other(format!("handle is for process {}, expected {expected_pid}", process.id.pid)));
        }
        Ok(process)
    }

    /// Opens a process by id. Only sound when the caller already pins `pid` with a handle of its
    /// own (for example the creator handle a tokio or portable-pty `Child` keeps); otherwise the
    /// id may already belong to another process. Prefer [`Process::from_raw_pinned`].
    pub fn open(pid: Pid) -> io::Result<Process> {
        // SAFETY: plain call with no pointers; the result is checked by `owned`.
        let handle = owned(unsafe { OpenProcess(OPEN_RIGHTS, 0, pid) })?;
        Process::from_duplicated(handle)
    }

    /// Opens `pid` with only the rights to read its creation time and wait for it; used to look at
    /// Job members, which may belong to another user or be protected.
    pub(crate) fn open_limited(pid: Pid, extra: u32) -> io::Result<Process> {
        // SAFETY: plain call with no pointers; the result is checked by `owned`.
        let handle = owned(unsafe { OpenProcess(PROCESS_SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION | extra, 0, pid) })?;
        Process::from_duplicated(handle)
    }

    fn from_duplicated(handle: OwnedHandle) -> io::Result<Process> {
        // SAFETY: the handle is open for the duration of the call; 0 means "not a process handle".
        let pid = unsafe { GetProcessId(handle.as_raw_handle()) };
        if pid == 0 {
            return Err(io::Error::last_os_error());
        }
        let start = StartTime(creation_time(handle.as_raw_handle())?);
        Ok(Process { handle, id: Identity::new(pid, start) })
    }

    /// The process id; stays valid (not reused) while this value lives.
    pub fn pid(&self) -> Pid {
        self.id.pid
    }

    /// The creation time (`GetProcessTimes`, 100 ns ticks since 1601-01-01 UTC), the Windows
    /// start time of [`Identity`].
    pub fn start(&self) -> StartTime {
        self.id.start
    }

    /// Pid and start time; the pid stays this process's while this value lives.
    pub fn identity(&self) -> Identity {
        self.id
    }

    /// How long its threads have run code of their own so far (`GetProcessTimes`, in 100 ns); also after it exited.
    pub fn user_time(&self) -> io::Result<u64> {
        const NEVER: FILETIME = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
        let (mut created, mut exited, mut kernel, mut user) = (NEVER, NEVER, NEVER, NEVER);
        // SAFETY: the handle is open with query rights; the four values outlive the call.
        check(unsafe { GetProcessTimes(self.raw(), &mut created, &mut exited, &mut kernel, &mut user) })?;
        Ok(ticks(user))
    }

    /// Whether the process has not exited yet.
    pub fn is_running(&self) -> bool {
        // SAFETY: the handle is open and has SYNCHRONIZE; a zero timeout only polls.
        unsafe { WaitForSingleObject(self.raw(), 0) == WAIT_TIMEOUT }
    }

    /// Whether the process has definitely exited (`WAIT_OBJECT_0`). A handle without `SYNCHRONIZE`
    /// (`WAIT_FAILED`) returns `false`: unreadable state is not treated as exited.
    pub(crate) fn has_exited(&self) -> bool {
        self.wait(Duration::ZERO)
    }

    /// Waits up to `limit` for the process to exit; `true` once it has.
    pub fn wait(&self, limit: Duration) -> bool {
        let ms = u32::try_from(limit.as_millis()).unwrap_or(INFINITE - 1).min(INFINITE - 1);
        // SAFETY: the handle is open and has SYNCHRONIZE.
        unsafe { WaitForSingleObject(self.raw(), ms) == WAIT_OBJECT_0 }
    }

    /// The exit code once the process has exited, `None` while it runs. (Checks the wait state
    /// first, so a process that exits with 259 `STILL_ACTIVE` is not mistaken for a running one.)
    pub fn exit_code(&self) -> io::Result<Option<u32>> {
        if self.is_running() {
            return Ok(None);
        }
        let mut code = 0;
        // SAFETY: the handle is open with query rights; `code` outlives the call.
        check(unsafe { GetExitCodeProcess(self.raw(), &mut code) })?;
        Ok(Some(code))
    }

    /// Ends this one process (`TerminateProcess` on the pinned handle). The normal way to end a
    /// member tree is [`super::Job::terminate`]; this is for the degraded mode of 2.1.
    pub fn terminate(&self, exit_code: u32) -> io::Result<()> {
        // SAFETY: the handle is open; TerminateProcess needs PROCESS_TERMINATE, which every handle
        // this type makes for the purpose has (otherwise the call fails and reports it).
        check(unsafe { TerminateProcess(self.raw(), exit_code) })
    }

    /// Resumes a process started with `CREATE_SUSPENDED` (design 2.1, process layer), through its
    /// handle: `NtResumeProcess` resumes every thread of the process at once, without a Toolhelp
    /// thread snapshot. That snapshot lists every thread on the machine and took 60–90 ms per child
    /// on a busy machine (K3 measurement), for every git call the kernel makes. `NtResumeProcess`
    /// is exported by `ntdll` on every Windows NT release but not documented; if it reports a
    /// failure the snapshot way ([`super::toolhelp::resume_threads_of`]) is used instead.
    pub fn resume_suspended(&self) -> io::Result<()> {
        // SAFETY: the handle is open and owned by `self`; a creator's handle and its duplicates
        // carry PROCESS_SUSPEND_RESUME (all access). Without that right the call only fails and
        // returns an error status; it has no other memory effects.
        let status = unsafe { NtResumeProcess(self.raw()) };
        if status >= 0 {
            return Ok(());
        }
        super::toolhelp::resume_threads_of(self.pid()).map(drop)
    }

    /// Stops every thread of the process (`NtSuspendProcess`, exported by `ntdll` like
    /// `NtResumeProcess`). `false`: it has exited or is exiting. Needs `PROCESS_SUSPEND_RESUME`.
    pub(crate) fn suspend_once(&self) -> io::Result<bool> {
        // SAFETY: the handle is open and owned by `self`. Without the right, or for a process that is
        // exiting, the call only returns an error status; it has no other memory effects.
        self.suspend_result("NtSuspendProcess", unsafe { NtSuspendProcess(self.raw()) })
    }

    /// Takes back one [`Process::suspend_once`]. A process that has exited meanwhile is no error.
    pub(crate) fn resume_once(&self) -> io::Result<()> {
        // SAFETY: as in `suspend_once`.
        self.suspend_result("NtResumeProcess", unsafe { NtResumeProcess(self.raw()) }).map(drop)
    }

    fn suspend_result(&self, call: &str, status: i32) -> io::Result<bool> {
        if status >= 0 {
            return Ok(true);
        }
        if status == STATUS_PROCESS_IS_TERMINATING || !self.is_running() {
            return Ok(false);
        }
        Err(io::Error::other(format!("{call} failed for process {}: 0x{status:08X}", self.pid())))
    }

    pub(crate) fn raw(&self) -> HANDLE {
        self.handle.as_raw_handle()
    }
}

const STATUS_PROCESS_IS_TERMINATING: i32 = 0xC000_010A_u32 as i32;

#[link(name = "ntdll")]
unsafe extern "system" {
    /// `NTSTATUS NtResumeProcess(HANDLE ProcessHandle)`; a status `>= 0` is success.
    fn NtResumeProcess(process: HANDLE) -> i32;
    /// `NTSTATUS NtSuspendProcess(HANDLE ProcessHandle)`; a status `>= 0` is success.
    fn NtSuspendProcess(process: HANDLE) -> i32;
}

impl AsHandle for Process {
    fn as_handle(&self) -> BorrowedHandle<'_> {
        self.handle.as_handle()
    }
}

fn duplicate_same_access(source: RawHandle) -> io::Result<OwnedHandle> {
    let mut out: HANDLE = ptr::null_mut();
    // SAFETY: `GetCurrentProcess` returns a pseudo handle that is always valid and needs no
    // closing. `source` is only interpreted by the system, which fails the call if it is not an
    // open handle of this process; `out` outlives the call. The copy is not inheritable.
    check(unsafe { DuplicateHandle(GetCurrentProcess(), source, GetCurrentProcess(), &mut out, 0, 0, DUPLICATE_SAME_ACCESS) })?;
    owned(out)
}

pub(crate) fn creation_time(process: HANDLE) -> io::Result<u64> {
    let mut times = [FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 }; 4];
    let [created, exited, kernel, user] = &mut times;
    // SAFETY: the handle is open with query rights; the four out-pointers are distinct locals that
    // outlive the call.
    check(unsafe { GetProcessTimes(process, created, exited, kernel, user) })?;
    Ok(ticks(times[0]))
}
