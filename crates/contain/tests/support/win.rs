//! Windows helpers shared by the K1v probes (design `stage1-process-containment.md` 9.1): a Job
//! Object wrapper, process handle helpers and a minimal ConPTY host that starts its child the
//! same way portable-pty 0.9.0 does (`win/psuedocon.rs`: the same pseudoconsole flags,
//! `STARTF_USESTDHANDLES` with invalid standard handles, `EXTENDED_STARTUPINFO_PRESENT |
//! CREATE_UNICODE_ENVIRONMENT`, no handle inheritance), so the process handle it returns is the
//! same kind of handle `Child::as_raw_handle()` gives the kernel.
//!
//! Experiment code only; the product implementation is K1b's (`src/windows/**`).
#![allow(dead_code)]

use std::ffi::{OsStr, c_void};
use std::io::{self, PipeReader, PipeWriter};
use std::mem::{size_of, zeroed};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::Path;
use std::ptr;

use windows_sys::Win32::Foundation::{DUPLICATE_SAME_ACCESS, DuplicateHandle, HANDLE, INVALID_HANDLE_VALUE, WAIT_OBJECT_0};
use windows_sys::Win32::System::Console::{COORD, ClosePseudoConsole, CreatePseudoConsole, HPCON, ResizePseudoConsole};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, TH32CS_SNAPTHREAD, THREADENTRY32, Thread32First, Thread32Next,
};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, IsProcessInJob, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JOBOBJECT_BASIC_ACCOUNTING_INFORMATION,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectBasicAccountingInformation, JobObjectBasicProcessIdList,
    JobObjectExtendedLimitInformation, QueryInformationJobObject, SetInformationJobObject, TerminateJobObject,
};
use windows_sys::Win32::System::Threading::{
    CREATE_UNICODE_ENVIRONMENT, CreateProcessW, DeleteProcThreadAttributeList, EXTENDED_STARTUPINFO_PRESENT, GetCurrentProcess,
    GetExitCodeProcess, GetProcessId, InitializeProcThreadAttributeList, OpenProcess, OpenThread, PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE,
    PROCESS_ACCESS_RIGHTS, PROCESS_INFORMATION, ResumeThread, STARTF_USESTDHANDLES, STARTUPINFOEXW, THREAD_SUSPEND_RESUME,
    UpdateProcThreadAttribute, WaitForSingleObject,
};

/// portable-pty 0.9.0 `win/psuedocon.rs:27-29`.
pub const PSEUDOCONSOLE_INHERIT_CURSOR: u32 = 0x1;
pub const PSEUDOCONSOLE_RESIZE_QUIRK: u32 = 0x2;
pub const PSEUDOCONSOLE_WIN32_INPUT_MODE: u32 = 0x4;

fn check(ok: i32) -> io::Result<()> {
    if ok == 0 { Err(io::Error::last_os_error()) } else { Ok(()) }
}

fn owned(handle: HANDLE) -> io::Result<OwnedHandle> {
    if handle.is_null() || handle == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `handle` was just returned by a successful Win32 call, is valid and owned by nobody else.
    Ok(unsafe { OwnedHandle::from_raw_handle(handle) })
}

pub fn wide(s: &OsStr) -> Vec<u16> {
    s.encode_wide().chain(Some(0)).collect()
}

/// A Job Object handle owned by this process (never inheritable).
pub struct Job(OwnedHandle);

impl Job {
    /// A job with `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE` and no breakaway flags (design 2.1).
    pub fn kill_on_close() -> io::Result<Job> {
        // SAFETY: null security attributes and a null name are documented as allowed.
        let job = Job(owned(unsafe { CreateJobObjectW(ptr::null(), ptr::null()) })?);
        // SAFETY: an all-zero JOBOBJECT_EXTENDED_LIMIT_INFORMATION is a valid value (plain integers).
        let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { zeroed() };
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        // SAFETY: the pointer and length describe `info`, which outlives the call.
        check(unsafe {
            SetInformationJobObject(
                job.raw(),
                JobObjectExtendedLimitInformation,
                (&raw const info).cast::<c_void>(),
                size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            )
        })?;
        Ok(job)
    }

    pub fn raw(&self) -> HANDLE {
        self.0.as_raw_handle()
    }

    pub fn assign(&self, process: HANDLE) -> io::Result<()> {
        // SAFETY: both handles are valid for the duration of the call.
        check(unsafe { AssignProcessToJobObject(self.raw(), process) })
    }

    pub fn contains(&self, process: HANDLE) -> io::Result<bool> {
        is_in_job(process, self.raw())
    }

    pub fn accounting(&self) -> io::Result<JOBOBJECT_BASIC_ACCOUNTING_INFORMATION> {
        accounting(self.raw())
    }

    pub fn pids(&self) -> io::Result<Vec<usize>> {
        process_ids(self.raw())
    }

    pub fn terminate(&self, code: u32) -> io::Result<()> {
        // SAFETY: the job handle is valid.
        check(unsafe { TerminateJobObject(self.raw(), code) })
    }
}

/// `IsProcessInJob(process, job)`; a null `job` asks "is it in any job".
pub fn is_in_job(process: HANDLE, job: HANDLE) -> io::Result<bool> {
    let mut result = 0;
    // SAFETY: `process` is a valid handle, `job` is valid or null, `result` outlives the call.
    check(unsafe { IsProcessInJob(process, job, &mut result) })?;
    Ok(result != 0)
}

/// Basic accounting of `job`; a null `job` means the job of the calling process.
pub fn accounting(job: HANDLE) -> io::Result<JOBOBJECT_BASIC_ACCOUNTING_INFORMATION> {
    let mut info = JOBOBJECT_BASIC_ACCOUNTING_INFORMATION::default();
    // SAFETY: the pointer and length describe `info`.
    check(unsafe {
        QueryInformationJobObject(
            job,
            JobObjectBasicAccountingInformation,
            (&raw mut info).cast::<c_void>(),
            size_of::<JOBOBJECT_BASIC_ACCOUNTING_INFORMATION>() as u32,
            ptr::null_mut(),
        )
    })?;
    Ok(info)
}

/// Extended limits of `job`; a null `job` means the job of the calling process.
pub fn extended_limits(job: HANDLE) -> io::Result<JOBOBJECT_EXTENDED_LIMIT_INFORMATION> {
    // SAFETY: an all-zero value is valid for this plain-integer struct.
    let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { zeroed() };
    // SAFETY: the pointer and length describe `info`.
    check(unsafe {
        QueryInformationJobObject(
            job,
            JobObjectExtendedLimitInformation,
            (&raw mut info).cast::<c_void>(),
            size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            ptr::null_mut(),
        )
    })?;
    Ok(info)
}

/// Process ids in `job` (`JobObjectBasicProcessIdList`, room for 256).
pub fn process_ids(job: HANDLE) -> io::Result<Vec<usize>> {
    // Header (two u32) followed by the id array; usize-aligned buffer.
    let mut buf = vec![0usize; 2 + 256];
    // SAFETY: the buffer is writable for its whole byte length and suitably aligned for the struct.
    check(unsafe {
        QueryInformationJobObject(
            job,
            JobObjectBasicProcessIdList,
            buf.as_mut_ptr().cast::<c_void>(),
            (buf.len() * size_of::<usize>()) as u32,
            ptr::null_mut(),
        )
    })?;
    // SAFETY: the first 8 bytes are the two u32 counters written by the call.
    let in_list = unsafe { *buf.as_ptr().cast::<u32>().add(1) } as usize;
    Ok(buf[1..1 + in_list].to_vec())
}

pub fn current_process() -> HANDLE {
    // SAFETY: always succeeds; returns a pseudo handle that needs no closing.
    unsafe { GetCurrentProcess() }
}

pub fn open_process(pid: u32, access: PROCESS_ACCESS_RIGHTS) -> io::Result<OwnedHandle> {
    // SAFETY: plain call; the result is checked by `owned`.
    owned(unsafe { OpenProcess(access, 0, pid) })
}

/// Duplicates `handle` (of this process) with exactly `access`.
pub fn duplicate_with(handle: HANDLE, access: PROCESS_ACCESS_RIGHTS) -> io::Result<OwnedHandle> {
    let mut out: HANDLE = ptr::null_mut();
    // SAFETY: all handles are valid; `out` outlives the call.
    check(unsafe { DuplicateHandle(current_process(), handle, current_process(), &mut out, access, 0, 0) })?;
    owned(out)
}

pub fn duplicate_same(handle: HANDLE) -> io::Result<OwnedHandle> {
    let mut out: HANDLE = ptr::null_mut();
    // SAFETY: all handles are valid; `out` outlives the call.
    check(unsafe { DuplicateHandle(current_process(), handle, current_process(), &mut out, 0, 0, DUPLICATE_SAME_ACCESS) })?;
    owned(out)
}

/// Waits up to `ms`; `true` if the handle was signalled (process exited).
pub fn wait(handle: HANDLE, ms: u32) -> bool {
    // SAFETY: `handle` is a valid waitable handle.
    unsafe { WaitForSingleObject(handle, ms) == WAIT_OBJECT_0 }
}

pub fn exit_code(handle: HANDLE) -> io::Result<u32> {
    let mut code = 0;
    // SAFETY: valid process handle; `code` outlives the call.
    check(unsafe { GetExitCodeProcess(handle, &mut code) })?;
    Ok(code)
}

pub fn pid_of(handle: HANDLE) -> u32 {
    // SAFETY: valid process handle.
    unsafe { GetProcessId(handle) }
}

/// Image names of `pids` from a Toolhelp process snapshot (for diagnostics).
pub fn names(pids: &[usize]) -> Vec<(usize, String)> {
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS};
    let mut out: Vec<(usize, String)> = pids.iter().map(|&p| (p, "?".to_string())).collect();
    // SAFETY: plain call; the result is checked by `owned`.
    let Ok(snap) = owned(unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) }) else { return out };
    // SAFETY: an all-zero PROCESSENTRY32W is valid before `dwSize` is set.
    let mut entry: PROCESSENTRY32W = unsafe { zeroed() };
    entry.dwSize = size_of::<PROCESSENTRY32W>() as u32;
    // SAFETY: `dwSize` is set; the snapshot handle is valid.
    let mut more = unsafe { Process32FirstW(snap.as_raw_handle(), &mut entry) } != 0;
    while more {
        for slot in out.iter_mut().filter(|(p, _)| *p == entry.th32ProcessID as usize) {
            let len = entry.szExeFile.iter().position(|&c| c == 0).unwrap_or(entry.szExeFile.len());
            slot.1 = String::from_utf16_lossy(&entry.szExeFile[..len]);
        }
        // SAFETY: as above.
        more = unsafe { Process32NextW(snap.as_raw_handle(), &mut entry) } != 0;
    }
    out
}

/// Resumes the only thread of a process started with `CREATE_SUSPENDED`, found through a
/// Toolhelp thread snapshot (design 2.1, process layer).
pub fn resume_only_thread(pid: u32) -> io::Result<usize> {
    // SAFETY: plain call; the result is checked by `owned`.
    let snap = owned(unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0) })?;
    let mut entry = THREADENTRY32 { dwSize: size_of::<THREADENTRY32>() as u32, ..Default::default() };
    let mut threads = Vec::new();
    // SAFETY: `entry.dwSize` is set as the API requires; the snapshot handle is valid.
    let mut more = unsafe { Thread32First(snap.as_raw_handle(), &mut entry) } != 0;
    while more {
        if entry.th32OwnerProcessID == pid {
            threads.push(entry.th32ThreadID);
        }
        // SAFETY: as above.
        more = unsafe { Thread32Next(snap.as_raw_handle(), &mut entry) } != 0;
    }
    for &tid in &threads {
        // SAFETY: plain call; the result is checked by `owned`.
        let thread = owned(unsafe { OpenThread(THREAD_SUSPEND_RESUME, 0, tid) })?;
        // SAFETY: valid thread handle with THREAD_SUSPEND_RESUME.
        if unsafe { ResumeThread(thread.as_raw_handle()) } == u32::MAX {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(threads.len())
}

/// A pseudoconsole with the host ends of its two pipes.
pub struct ConPty {
    hpc: HPCON,
    pub input: Option<PipeWriter>,
    pub output: Option<PipeReader>,
}

// SAFETY: HPCON is an opaque kernel handle value usable from any thread.
unsafe impl Send for ConPty {}

pub struct PtyChild {
    pub process: OwnedHandle,
    pub pid: u32,
}

impl ConPty {
    /// Same flags as portable-pty 0.9.0 (`win/psuedocon.rs:84-91`).
    pub fn new(cols: i16, rows: i16) -> io::Result<ConPty> {
        Self::with_flags(cols, rows, PSEUDOCONSOLE_INHERIT_CURSOR | PSEUDOCONSOLE_RESIZE_QUIRK | PSEUDOCONSOLE_WIN32_INPUT_MODE)
    }

    pub fn with_flags(cols: i16, rows: i16, flags: u32) -> io::Result<ConPty> {
        let (in_read, in_write) = io::pipe()?;
        let (out_read, out_write) = io::pipe()?;
        let mut hpc: HPCON = 0;
        // SAFETY: both pipe handles are valid; `hpc` outlives the call.
        let hr =
            unsafe { CreatePseudoConsole(COORD { X: cols, Y: rows }, in_read.as_raw_handle(), out_write.as_raw_handle(), flags, &mut hpc) };
        if hr != 0 {
            return Err(io::Error::other(format!("CreatePseudoConsole HRESULT {hr:#x}")));
        }
        // The pseudoconsole duplicated its ends; ours are closed here.
        drop(in_read);
        drop(out_write);
        Ok(ConPty { hpc, input: Some(in_write), output: Some(out_read) })
    }

    pub fn resize(&self, cols: i16, rows: i16) -> io::Result<()> {
        // SAFETY: `hpc` is a live pseudoconsole.
        let hr = unsafe { ResizePseudoConsole(self.hpc, COORD { X: cols, Y: rows }) };
        if hr != 0 { Err(io::Error::other(format!("ResizePseudoConsole HRESULT {hr:#x}"))) } else { Ok(()) }
    }

    /// Starts `cmdline` attached to the pseudoconsole, like portable-pty `spawn_command`.
    /// `env` is a full environment (`None` inherits this process's environment).
    pub fn spawn(&self, cmdline: &str, cwd: Option<&Path>, env: Option<&[(String, String)]>) -> io::Result<PtyChild> {
        let mut size = 0usize;
        // SAFETY: the documented size query: null list, count 1, `size` receives the byte count.
        unsafe { InitializeProcThreadAttributeList(ptr::null_mut(), 1, 0, &mut size) };
        let mut attrs = vec![0usize; size.div_ceil(size_of::<usize>())];
        let list = attrs.as_mut_ptr().cast::<c_void>();
        // SAFETY: `list` points to at least `size` writable, aligned bytes.
        check(unsafe { InitializeProcThreadAttributeList(list, 1, 0, &mut size) })?;
        // SAFETY: the attribute value is the HPCON itself, passed by value as portable-pty does
        // (`procthreadattr.rs`); the list was initialised above.
        let set = check(unsafe {
            UpdateProcThreadAttribute(
                list,
                0,
                PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE as usize,
                self.hpc as *const c_void,
                size_of::<HPCON>(),
                ptr::null_mut(),
                ptr::null(),
            )
        });
        let result = set.and_then(|()| {
            // SAFETY: an all-zero STARTUPINFOEXW is valid before the fields below are set.
            let mut si: STARTUPINFOEXW = unsafe { zeroed() };
            si.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
            si.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
            si.StartupInfo.hStdInput = INVALID_HANDLE_VALUE;
            si.StartupInfo.hStdOutput = INVALID_HANDLE_VALUE;
            si.StartupInfo.hStdError = INVALID_HANDLE_VALUE;
            si.lpAttributeList = list;
            let mut cmd = wide(OsStr::new(cmdline));
            let cwd_w = cwd.map(|c| wide(c.as_os_str()));
            let mut env_block: Option<Vec<u16>> = env.map(|vars| {
                let mut block = Vec::new();
                for (k, v) in vars {
                    block.extend(OsStr::new(&format!("{k}={v}")).encode_wide());
                    block.push(0);
                }
                block.push(0);
                block
            });
            // SAFETY: an all-zero PROCESS_INFORMATION is valid output storage.
            let mut pi: PROCESS_INFORMATION = unsafe { zeroed() };
            // SAFETY: every pointer is valid or null as documented; `cmd` is a mutable,
            // NUL-terminated buffer; the environment block is double-NUL terminated UTF-16.
            check(unsafe {
                CreateProcessW(
                    ptr::null(),
                    cmd.as_mut_ptr(),
                    ptr::null(),
                    ptr::null(),
                    0,
                    EXTENDED_STARTUPINFO_PRESENT | CREATE_UNICODE_ENVIRONMENT,
                    env_block.as_mut().map_or(ptr::null(), |b| b.as_mut_ptr().cast::<c_void>().cast_const()),
                    cwd_w.as_ref().map_or(ptr::null(), |c| c.as_ptr()),
                    &si.StartupInfo,
                    &mut pi,
                )
            })?;
            drop(owned(pi.hThread)?);
            Ok(PtyChild { process: owned(pi.hProcess)?, pid: pi.dwProcessId })
        });
        // SAFETY: the list was initialised above and is no longer used.
        unsafe { DeleteProcThreadAttributeList(list) };
        result
    }

    /// Closes the pseudoconsole (conhost exits; the output pipe then reaches end of file).
    pub fn close(&mut self) {
        if self.hpc != 0 {
            // SAFETY: `hpc` is live and closed exactly once.
            unsafe { ClosePseudoConsole(self.hpc) };
            self.hpc = 0;
        }
    }
}

/// Reads the pseudoconsole output until end of file, answering conhost's first cursor-position
/// question (`ESC [6n`) with row 1, column 1 as the kernel does (`pty.rs` `FirstCursorQuery`);
/// conhost holds the child's console output until it is answered. Returns everything read.
pub fn drain_answering_dsr(pty: &mut ConPty) -> std::thread::JoinHandle<Vec<u8>> {
    use std::io::{Read, Write};
    let mut out = pty.output.take().expect("output pipe");
    let mut input = pty.input.as_ref().expect("input pipe").try_clone().expect("clone input");
    std::thread::spawn(move || {
        let mut all = Vec::new();
        let mut answered = false;
        let mut buf = [0u8; 4096];
        while let Ok(n) = out.read(&mut buf) {
            if n == 0 {
                break;
            }
            all.extend_from_slice(&buf[..n]);
            if !answered && all.windows(4).any(|w| w == b"\x1b[6n") {
                answered = true;
                let _ = input.write_all(b"\x1b[1;1R").and_then(|()| input.flush());
            }
        }
        all
    })
}

impl Drop for ConPty {
    fn drop(&mut self) {
        self.close();
    }
}
