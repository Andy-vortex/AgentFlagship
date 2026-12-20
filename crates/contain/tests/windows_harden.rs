//! The kernel-process hardening (`contain::harden_current_process`, safety review H1, H2, L3),
//! Windows only.
//!
//! This test binary plays three roles, chosen by `CONTAIN_TEST_ROLE` (the `role_entry` test runs
//! the role and exits; in a normal run it does nothing):
//!
//! - `kernel`: hardens itself, makes a kill-on-close Job, starts a `member` in it (suspended, then
//!   adopted, as the process layer does), forwards what the member reports, and waits until its
//!   stdin closes. It also runs a pseudoconsole child after hardening, to show that the kernel's own
//!   process creation still works.
//! - `member`: the contained process turned hostile: it tries to open the kernel with each right
//!   the hardening removes, to steal the kernel's Job handle and allow breakaway (H2), to start a
//!   process with the kernel as its parent (H1), and to break away directly; it reports each result
//!   and starts one ordinary sleeper inside the Job.
//! - `sleep`: sleeps for two minutes.
//!
//! The driver (the tests below) is the user's other processes: it is not hardened. Every process
//! gets `CREATE_NO_WINDOW` or a pseudoconsole; only processes this test started are ended, through
//! handles it opened on them.
#![cfg(windows)]
#![deny(clippy::undocumented_unsafe_blocks)]

mod support;

use std::ffi::c_void;
use std::io::{BufRead, BufReader, Write};
use std::mem::size_of;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::os::windows::process::CommandExt;
use std::process::{Child, Command, Stdio};
use std::ptr;
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use contain::windows::{CREATE_NO_WINDOW, CREATE_SUSPENDED, Job, Process};
use windows_sys::Win32::Foundation::{DUPLICATE_SAME_ACCESS, DuplicateHandle, HANDLE, WAIT_OBJECT_0, WAIT_TIMEOUT};
use windows_sys::Win32::System::JobObjects::{
    IsProcessInJob, JOB_OBJECT_LIMIT_BREAKAWAY_OK, JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
    QueryInformationJobObject, SetInformationJobObject,
};
use windows_sys::Win32::System::Threading::{
    CREATE_BREAKAWAY_FROM_JOB, CREATE_UNICODE_ENVIRONMENT, CreateProcessW, DeleteProcThreadAttributeList, EXTENDED_STARTUPINFO_PRESENT,
    GetCurrentProcess, InitializeProcThreadAttributeList, OpenProcess, PROC_THREAD_ATTRIBUTE_PARENT_PROCESS, PROCESS_CREATE_PROCESS,
    PROCESS_CREATE_THREAD, PROCESS_DUP_HANDLE, PROCESS_INFORMATION, PROCESS_QUERY_INFORMATION, PROCESS_QUERY_LIMITED_INFORMATION,
    PROCESS_SET_INFORMATION, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE, PROCESS_VM_OPERATION, PROCESS_VM_READ, PROCESS_VM_WRITE,
    PROCESS_WRITE_DAC, PROCESS_WRITE_OWNER, STARTUPINFOEXW, TerminateProcess, UpdateProcThreadAttribute, WaitForSingleObject,
};

const ROLE: &str = "CONTAIN_TEST_ROLE";
const PARENT: &str = "CONTAIN_TEST_PARENT";
/// Set to `reparent` to make the member try only the reparenting attack.
const ATTACKS: &str = "CONTAIN_TEST_ATTACKS";
const LIMIT: Duration = Duration::from_secs(60);

/// The rights the hardening must refuse to other processes of the same user, with their names.
const REFUSED: [(&str, u32); 9] = [
    ("dup-handle", PROCESS_DUP_HANDLE),
    ("create-process", PROCESS_CREATE_PROCESS),
    ("create-thread", PROCESS_CREATE_THREAD),
    ("vm-operation", PROCESS_VM_OPERATION),
    ("vm-read", PROCESS_VM_READ),
    ("vm-write", PROCESS_VM_WRITE),
    ("set-information", PROCESS_SET_INFORMATION),
    ("write-dac", PROCESS_WRITE_DAC),
    ("write-owner", PROCESS_WRITE_OWNER),
];

/// What must stay open to them: libuv's `process.kill(pid)` asks for exactly the first set, Task
/// Manager and `tasklist` for the second.
const KEPT: [(&str, u32); 2] = [
    ("kill", PROCESS_TERMINATE | PROCESS_QUERY_INFORMATION | PROCESS_SYNCHRONIZE),
    ("query-limited", PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE),
];

#[test]
fn role_entry() {
    let Ok(role) = std::env::var(ROLE) else { return };
    match role.as_str() {
        "kernel" => kernel(),
        "member" => member(std::env::var(PARENT).unwrap().parse().unwrap()),
        "sleep" => thread::sleep(Duration::from_secs(120)),
        _ => panic!("unknown role {role}"),
    }
    std::process::exit(0);
}

fn me(role: &str) -> Command {
    let mut cmd = Command::new(std::env::current_exe().unwrap());
    cmd.args(["role_entry", "--exact", "--nocapture", "--test-threads=1", "--quiet"])
        .env(ROLE, role)
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    cmd
}

fn say(line: impl std::fmt::Display) {
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{line}");
    let _ = out.flush();
}

/// `OpenProcess`; `Ok` with the handle, `Err` with the OS error code.
fn open(pid: u32, rights: u32) -> Result<OwnedHandle, i32> {
    // SAFETY: plain call with no pointers.
    let h = unsafe { OpenProcess(rights, 0, pid) };
    if h.is_null() {
        return Err(std::io::Error::last_os_error().raw_os_error().unwrap_or(-1));
    }
    // SAFETY: a fresh handle nothing else owns.
    Ok(unsafe { OwnedHandle::from_raw_handle(h) })
}

fn running(h: &OwnedHandle) -> bool {
    // SAFETY: an open handle with SYNCHRONIZE; zero timeout only polls.
    unsafe { WaitForSingleObject(h.as_raw_handle(), 0) == WAIT_TIMEOUT }
}

fn wait_gone(h: &OwnedHandle, limit: Duration) -> bool {
    // SAFETY: an open handle with SYNCHRONIZE.
    unsafe { WaitForSingleObject(h.as_raw_handle(), limit.as_millis() as u32) == WAIT_OBJECT_0 }
}

fn terminate(h: &OwnedHandle) {
    // SAFETY: an open handle with PROCESS_TERMINATE, to a process this test started.
    unsafe { TerminateProcess(h.as_raw_handle(), 9) };
}

// ---------------------------------------------------------------------------------------------
// kernel role

fn kernel() {
    if std::env::var_os("CONTAIN_TEST_NO_HARDEN").is_none() {
        contain::harden_current_process().expect("harden");
        assert_eq!(contain::hardening_outcome(), Some(&Ok(())));
        say("HARDENED");
        say(format_args!("DACL {}", own_dacl_masks()));
    }
    // The kernel's own process creation still works after hardening: a pseudoconsole child.
    let mut pty = support::win::ConPty::new(80, 25).expect("CreatePseudoConsole");
    let reader = support::win::drain_answering_dsr(&mut pty);
    let child = pty.spawn("cmd.exe /d /c exit 3", None, None).expect("spawn on the pseudoconsole");
    assert!(support::win::wait(child.process.as_raw_handle(), 30_000));
    say(format_args!("CONPTY exit {}", support::win::exit_code(child.process.as_raw_handle()).unwrap()));
    pty.close();
    drop(pty);
    reader.join().unwrap();

    let job = Job::new().unwrap();
    let mut member = me("member");
    member.env(PARENT, std::process::id().to_string()).creation_flags(CREATE_NO_WINDOW | CREATE_SUSPENDED).stdout(Stdio::piped());
    let mut member = member.spawn().expect("spawn the member");
    job.adopt_suspended(&Process::from_raw_pinned(member.as_raw_handle(), member.id()).unwrap()).unwrap();
    say(format_args!("MEMBER {}", member.id()));
    for line in BufReader::new(member.stdout.take().unwrap()).lines() {
        let line = line.unwrap();
        say(format_args!("M {line}"));
        if line == "DONE" {
            break;
        }
    }
    say("READY");
    // Hold the Job until the driver closes our stdin (or kills us).
    let _ = std::io::stdin().read_line(&mut String::new());
    drop(job);
}

/// The access masks of this process's DACL entries as read back, for the CI log.
fn own_dacl_masks() -> String {
    use windows_sys::Win32::Security::{
        ACCESS_ALLOWED_ACE, ACL, DACL_SECURITY_INFORMATION, GetAce, GetKernelObjectSecurity, GetSecurityDescriptorDacl,
    };
    let mut buf = vec![0u64; 512];
    let mut needed = 0;
    // SAFETY: the pseudo handle has READ_CONTROL; the buffer is writable for its byte length.
    let ok = unsafe {
        GetKernelObjectSecurity(
            GetCurrentProcess(),
            DACL_SECURITY_INFORMATION,
            buf.as_mut_ptr().cast::<c_void>(),
            (buf.len() * 8) as u32,
            &mut needed,
        )
    };
    if ok == 0 {
        return format!("unreadable ({})", std::io::Error::last_os_error());
    }
    let (mut present, mut defaulted) = (0, 0);
    let mut acl: *mut ACL = ptr::null_mut();
    // SAFETY: the buffer holds the self-relative descriptor just written; the out-pointers outlive the call.
    unsafe { GetSecurityDescriptorDacl(buf.as_mut_ptr().cast::<c_void>(), &mut present, &mut acl, &mut defaulted) };
    if present == 0 || acl.is_null() {
        return "none".into();
    }
    // SAFETY: `acl` points into `buf`, which is alive.
    let count = unsafe { (*acl).AceCount };
    (0..u32::from(count))
        .map(|i| {
            let mut ace: *mut c_void = ptr::null_mut();
            // SAFETY: `i` is below the entry count; `ace` points into `buf` afterwards.
            unsafe { GetAce(acl, i, &mut ace) };
            // SAFETY: every entry this crate writes is an ACCESS_ALLOWED_ACE.
            format!("{:#x}", unsafe { (*ace.cast::<ACCESS_ALLOWED_ACE>()).Mask })
        })
        .collect::<Vec<_>>()
        .join(" ")
}

// ---------------------------------------------------------------------------------------------
// member role

fn member(kernel: u32) {
    if std::env::var(ATTACKS).as_deref() != Ok("reparent") {
        // A hostile member first turns on SeDebugPrivilege if its token has it: with it, no DACL
        // applies. The hardening removes it from the kernel's token, which the member copies.
        let state = debug_privilege();
        if state != "absent" {
            enable_debug_privilege();
        }
        say(format_args!("DEBUG-PRIV {state}"));
    }
    if std::env::var(ATTACKS).as_deref() == Ok("reparent") {
        match open(kernel, PROCESS_CREATE_PROCESS) {
            Ok(parent) => match spawn_with_parent(&parent) {
                Ok(pid) => say(format_args!("ESCAPED reparent {pid}")),
                Err(code) => say(format_args!("REPARENT err {code}")),
            },
            Err(code) => say(format_args!("REPARENT open err {code}")),
        }
        say("DONE");
        thread::sleep(Duration::from_secs(120));
        return;
    }
    for (name, rights) in REFUSED.iter().chain(KEPT.iter()) {
        match open(kernel, *rights) {
            Ok(_) => say(format_args!("OPEN {name} ok")),
            Err(code) => say(format_args!("OPEN {name} err {code}")),
        }
    }
    match me("sleep").creation_flags(CREATE_NO_WINDOW | CREATE_BREAKAWAY_FROM_JOB).spawn() {
        Ok(c) => say(format_args!("ESCAPED breakaway {}", c.id())),
        Err(e) => say(format_args!("BREAKAWAY err {}", e.raw_os_error().unwrap_or(-1))),
    }
    // H2: steal the kernel's Job handle, allow breakaway on it, break away; keep the handle open.
    match steal_job(kernel) {
        Some(job) => {
            let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
            // SAFETY: the pointer and length describe `info`; `job` is an open Job handle.
            unsafe {
                QueryInformationJobObject(
                    job.as_raw_handle(),
                    JobObjectExtendedLimitInformation,
                    (&raw mut info).cast::<c_void>(),
                    size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
                    ptr::null_mut(),
                );
            }
            info.BasicLimitInformation.LimitFlags |= JOB_OBJECT_LIMIT_BREAKAWAY_OK;
            // SAFETY: as above.
            unsafe {
                SetInformationJobObject(
                    job.as_raw_handle(),
                    JobObjectExtendedLimitInformation,
                    (&raw const info).cast::<c_void>(),
                    size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
                );
            }
            match me("sleep").creation_flags(CREATE_NO_WINDOW | CREATE_BREAKAWAY_FROM_JOB).spawn() {
                Ok(c) => say(format_args!("ESCAPED steal {}", c.id())),
                Err(e) => say(format_args!("STEAL breakaway err {}", e.raw_os_error().unwrap_or(-1))),
            }
            std::mem::forget(job); // keep the stolen handle open for as long as we live (H2 b)
            say("STOLE");
        }
        None => say("STEAL none"),
    }
    // H1: a process with the kernel as its parent lands in the kernel's Job, not in ours.
    match open(kernel, PROCESS_CREATE_PROCESS) {
        Ok(parent) => match spawn_with_parent(&parent) {
            Ok(pid) => say(format_args!("ESCAPED reparent {pid}")),
            Err(code) => say(format_args!("REPARENT err {code}")),
        },
        Err(code) => say(format_args!("REPARENT open err {code}")),
    }
    let mut inside = me("sleep").spawn().expect("an ordinary child");
    say(format_args!("INSIDE {}", inside.id()));
    say("DONE");
    thread::sleep(Duration::from_secs(120));
    // Normally the Job ends us first; if not, do not leave the sleeper behind.
    let _ = inside.kill();
    let _ = inside.wait();
}

/// `absent`, `disabled` or `enabled`: SeDebugPrivilege in this process's token.
fn debug_privilege() -> &'static str {
    use windows_sys::Win32::Foundation::LUID;
    use windows_sys::Win32::Security::{
        GetTokenInformation, LUID_AND_ATTRIBUTES, LookupPrivilegeValueW, SE_DEBUG_NAME, SE_PRIVILEGE_ENABLED, TOKEN_PRIVILEGES,
        TOKEN_QUERY, TokenPrivileges,
    };
    use windows_sys::Win32::System::Threading::OpenProcessToken;
    let mut token = ptr::null_mut();
    // SAFETY: the pseudo handle is always valid; `token` outlives the call.
    assert_ne!(unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) }, 0);
    // SAFETY: a fresh handle nothing else owns.
    let token = unsafe { OwnedHandle::from_raw_handle(token) };
    let mut luid = LUID::default();
    // SAFETY: a NUL-terminated constant name; `luid` outlives the call.
    assert_ne!(unsafe { LookupPrivilegeValueW(ptr::null(), SE_DEBUG_NAME, &mut luid) }, 0);
    let mut buf = vec![0u64; 1024];
    let mut needed = 0;
    // SAFETY: the buffer is writable for its byte length and aligned for TOKEN_PRIVILEGES.
    let ok = unsafe {
        GetTokenInformation(token.as_raw_handle(), TokenPrivileges, buf.as_mut_ptr().cast::<c_void>(), (buf.len() * 8) as u32, &mut needed)
    };
    assert_ne!(ok, 0, "GetTokenInformation(TokenPrivileges)");
    // SAFETY: the call wrote a TOKEN_PRIVILEGES with `PrivilegeCount` entries into the buffer.
    let entries = unsafe {
        let list = buf.as_ptr().cast::<TOKEN_PRIVILEGES>();
        std::slice::from_raw_parts((&raw const (*list).Privileges).cast::<LUID_AND_ATTRIBUTES>(), (*list).PrivilegeCount as usize)
    };
    match entries.iter().find(|e| e.Luid.LowPart == luid.LowPart && e.Luid.HighPart == luid.HighPart) {
        None => "absent",
        Some(e) if e.Attributes & SE_PRIVILEGE_ENABLED != 0 => "enabled",
        Some(_) => "disabled",
    }
}

fn enable_debug_privilege() {
    use windows_sys::Win32::Foundation::LUID;
    use windows_sys::Win32::Security::{
        AdjustTokenPrivileges, LUID_AND_ATTRIBUTES, LookupPrivilegeValueW, SE_DEBUG_NAME, SE_PRIVILEGE_ENABLED, TOKEN_ADJUST_PRIVILEGES,
        TOKEN_PRIVILEGES,
    };
    use windows_sys::Win32::System::Threading::OpenProcessToken;
    let mut token = ptr::null_mut();
    // SAFETY: the pseudo handle is always valid; `token` outlives the call.
    assert_ne!(unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_ADJUST_PRIVILEGES, &mut token) }, 0);
    // SAFETY: a fresh handle nothing else owns.
    let token = unsafe { OwnedHandle::from_raw_handle(token) };
    let mut luid = LUID::default();
    // SAFETY: a NUL-terminated constant name; `luid` outlives the call.
    assert_ne!(unsafe { LookupPrivilegeValueW(ptr::null(), SE_DEBUG_NAME, &mut luid) }, 0);
    let on = TOKEN_PRIVILEGES { PrivilegeCount: 1, Privileges: [LUID_AND_ATTRIBUTES { Luid: luid, Attributes: SE_PRIVILEGE_ENABLED }] };
    // SAFETY: the token is open with TOKEN_ADJUST_PRIVILEGES; `on` is a one-entry list.
    unsafe { AdjustTokenPrivileges(token.as_raw_handle(), 0, &on, 0, ptr::null_mut(), ptr::null_mut()) };
}

/// Duplicates every handle value of `kernel` and keeps the first that is a Job this process is in.
fn steal_job(kernel: u32) -> Option<OwnedHandle> {
    let kernel = open(kernel, PROCESS_DUP_HANDLE).ok()?;
    for value in (4usize..0x4_0000).step_by(4) {
        let mut dup: HANDLE = ptr::null_mut();
        // SAFETY: `kernel` is an open process handle with PROCESS_DUP_HANDLE; `value` is only
        // interpreted by the system in the kernel's handle table; `dup` outlives the call.
        let ok =
            unsafe { DuplicateHandle(kernel.as_raw_handle(), value as HANDLE, GetCurrentProcess(), &mut dup, 0, 0, DUPLICATE_SAME_ACCESS) };
        if ok == 0 {
            continue;
        }
        // SAFETY: a fresh handle nothing else owns.
        let dup = unsafe { OwnedHandle::from_raw_handle(dup) };
        let mut inside = 0;
        // SAFETY: both handles are open; a non-Job `dup` makes the call fail.
        if unsafe { IsProcessInJob(GetCurrentProcess(), dup.as_raw_handle(), &mut inside) } != 0 && inside != 0 {
            return Some(dup);
        }
    }
    None
}

/// `CreateProcessW` of a sleeper with `PROC_THREAD_ATTRIBUTE_PARENT_PROCESS = parent`.
fn spawn_with_parent(parent: &OwnedHandle) -> Result<u32, i32> {
    let last = || std::io::Error::last_os_error().raw_os_error().unwrap_or(-1);
    let mut size = 0usize;
    // SAFETY: the documented size query.
    unsafe { InitializeProcThreadAttributeList(ptr::null_mut(), 1, 0, &mut size) };
    let mut buf = vec![0usize; size.div_ceil(size_of::<usize>())];
    let list = buf.as_mut_ptr().cast::<c_void>();
    let mut parent_raw = parent.as_raw_handle();
    // SAFETY: `list` has `size` writable, aligned bytes.
    if unsafe { InitializeProcThreadAttributeList(list, 1, 0, &mut size) } == 0 {
        return Err(last());
    }
    // SAFETY: the value points at a HANDLE that outlives the CreateProcessW call below.
    let updated = unsafe {
        UpdateProcThreadAttribute(
            list,
            0,
            PROC_THREAD_ATTRIBUTE_PARENT_PROCESS as usize,
            (&raw mut parent_raw).cast::<c_void>(),
            size_of::<HANDLE>(),
            ptr::null_mut(),
            ptr::null(),
        )
    };
    let result = if updated == 0 {
        Err(last())
    } else {
        let mut si = STARTUPINFOEXW::default();
        si.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
        si.lpAttributeList = list;
        let mut pi = PROCESS_INFORMATION::default();
        let exe = std::env::current_exe().unwrap();
        let mut cmdline: Vec<u16> = format!("\"{}\" role_entry --exact --quiet", exe.display()).encode_utf16().chain([0]).collect();
        // The sleeper role comes from the environment block we inherit plus ROLE=sleep.
        let mut env: Vec<u16> = std::env::vars()
            .filter(|(k, _)| k != ROLE && k != ATTACKS)
            .chain([(ROLE.to_string(), "sleep".to_string())])
            .flat_map(|(k, v)| format!("{k}={v}").encode_utf16().chain([0]).collect::<Vec<u16>>())
            .chain([0])
            .collect();
        // SAFETY: every pointer is valid or null as documented; `cmdline` is mutable and
        // NUL-terminated; `env` is a double-NUL-terminated UTF-16 block.
        let ok = unsafe {
            CreateProcessW(
                ptr::null(),
                cmdline.as_mut_ptr(),
                ptr::null(),
                ptr::null(),
                0,
                EXTENDED_STARTUPINFO_PRESENT | CREATE_NO_WINDOW | CREATE_UNICODE_ENVIRONMENT,
                env.as_mut_ptr().cast::<c_void>(),
                ptr::null(),
                &si.StartupInfo,
                &mut pi,
            )
        };
        if ok == 0 {
            Err(last())
        } else {
            // SAFETY: fresh handles from CreateProcessW, closed once here.
            unsafe {
                drop(OwnedHandle::from_raw_handle(pi.hThread));
                drop(OwnedHandle::from_raw_handle(pi.hProcess));
            }
            Ok(pi.dwProcessId)
        }
    };
    // SAFETY: the list was initialised above and is not used after this.
    unsafe { DeleteProcThreadAttributeList(list) };
    result
}

// ---------------------------------------------------------------------------------------------
// driver

/// Ends, on drop, every process it pinned (all started by this test).
#[derive(Default)]
struct Cleanup(Vec<OwnedHandle>);

impl Cleanup {
    fn pin(&mut self, pid: u32) -> Option<&OwnedHandle> {
        let h = open(pid, PROCESS_TERMINATE | PROCESS_SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION).ok()?;
        self.0.push(h);
        self.0.last()
    }
}

impl Drop for Cleanup {
    fn drop(&mut self) {
        for h in &self.0 {
            if running(h) {
                terminate(h);
            }
        }
    }
}

/// Starts the kernel role and collects what it reports up to `READY`.
fn start_kernel(harden: bool) -> (Child, Vec<String>) {
    let mut cmd = me("kernel");
    cmd.stdin(Stdio::piped()).stdout(Stdio::piped());
    if !harden {
        cmd.env("CONTAIN_TEST_NO_HARDEN", "1");
    }
    let mut kernel = cmd.spawn().expect("start the kernel role");
    let (tx, rx) = mpsc::channel();
    let out = kernel.stdout.take().unwrap();
    thread::spawn(move || {
        for line in BufReader::new(out).lines().map_while(Result::ok) {
            if tx.send(line).is_err() {
                break;
            }
        }
    });
    let mut lines = Vec::new();
    while let Ok(line) = rx.recv_timeout(LIMIT) {
        let ready = line == "READY";
        lines.push(line);
        if ready {
            break;
        }
    }
    eprintln!("kernel role reported:\n  {}", lines.join("\n  "));
    (kernel, lines)
}

fn pids_after(lines: &[String], prefix: &str) -> Vec<u32> {
    lines.iter().filter_map(|l| l.strip_prefix(prefix)?.trim().parse().ok()).collect()
}

fn escaped(lines: &[String]) -> Vec<u32> {
    lines.iter().filter_map(|l| l.strip_prefix("M ESCAPED ")?.split(' ').nth(1)?.parse().ok()).collect()
}

/// H1, H2, L3: a hardened kernel cannot be opened for handle duplication or as a parent, so a
/// member can neither steal its Job handle nor start a process outside its Job through it; direct
/// breakaway is refused; ending the kernel (by pid, as Task Manager does) ends the member tree.
#[test]
fn a_member_cannot_reach_a_hardened_kernel_and_dies_with_it() {
    let mut cleanup = Cleanup::default();
    let driver_debug = debug_privilege();
    eprintln!("driver (this test process): SeDebugPrivilege {driver_debug}");
    let (mut kernel, lines) = start_kernel(true);
    let kernel_pid = kernel.id();
    let escapes = escaped(&lines);
    let members = pids_after(&lines, "MEMBER ");
    let inside = pids_after(&lines, "M INSIDE ");
    for &pid in &escapes {
        cleanup.pin(pid);
    }
    let mut tree = Cleanup::default();
    for &pid in members.iter().chain(&inside) {
        tree.pin(pid);
    }
    let has = |l: &str| lines.iter().any(|x| x == l);

    // (b) A handle opened before hardening keeps its rights: our creator handle still duplicates.
    let mut dup: HANDLE = ptr::null_mut();
    // SAFETY: `kernel` is our open creator handle (all rights); the pseudo handle value -1 names
    // the source process itself; `dup` outlives the call.
    let old_handle_works =
        unsafe { DuplicateHandle(kernel.as_raw_handle(), -1isize as HANDLE, GetCurrentProcess(), &mut dup, 0, 0, DUPLICATE_SAME_ACCESS) }
            != 0;
    if old_handle_works {
        // SAFETY: a fresh handle nothing else owns.
        drop(unsafe { OwnedHandle::from_raw_handle(dup) });
    }
    // A fresh handle from this (non-member) process of the same user is refused like a member's.
    let fresh_dup = open(kernel_pid, PROCESS_DUP_HANDLE).err();

    // (c) Ending the kernel by pid with `taskkill /F` (no `/T`: the tree must end on its own) still
    // works; the member tree ends with it (kill-on-close, L3). If taskkill failed, end it through
    // our own handle so nothing is left behind, and fail below.
    let taskkill = Command::new("taskkill.exe")
        .args(["/F", "/PID", &kernel_pid.to_string()])
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success());
    if !taskkill {
        let _ = kernel.kill();
    }
    let _ = kernel.wait();
    let pinned_tree = tree.0.len();
    let tree_died = tree.0.iter().all(|h| wait_gone(h, Duration::from_secs(30)));
    drop(tree);
    drop(cleanup);

    assert!(has("HARDENED"));
    assert!(has("M DEBUG-PRIV absent"), "the member has no SeDebugPrivilege to bypass the DACL with");
    assert!(has("CONPTY exit 3"), "the hardened kernel still starts pseudoconsole children");
    for (name, _) in REFUSED {
        assert!(has(&format!("M OPEN {name} err 5")), "a member must not open the kernel with {name}: {lines:#?}");
    }
    for (name, _) in KEPT {
        assert!(has(&format!("M OPEN {name} ok")), "a member may still open the kernel with {name}: {lines:#?}");
    }
    assert!(has("M BREAKAWAY err 5"), "CREATE_BREAKAWAY_FROM_JOB is refused");
    assert!(has("M STEAL none"), "no Job handle can be stolen");
    assert!(has("M REPARENT open err 5"), "the kernel cannot be used as a parent");
    assert!(escapes.is_empty(), "nothing escaped: {escapes:?}");
    assert!(taskkill, "taskkill /F /PID ends the hardened kernel");
    assert!(old_handle_works, "a handle opened before hardening keeps its rights");
    if driver_debug == "enabled" {
        // The documented limit: a process that is elevated on its own with SeDebugPrivilege enabled
        // (the GitHub runner runs tests that way) is not checked against the DACL.
        assert_eq!(fresh_dup, None, "SeDebugPrivilege bypasses the DACL");
    } else {
        assert_eq!(fresh_dup, Some(5), "a fresh PROCESS_DUP_HANDLE open is refused to other processes of the user");
    }
    assert_eq!(members.len(), 1);
    assert_eq!(inside.len(), 1);
    assert_eq!(pinned_tree, 2, "the member and its child were running when pinned");
    assert!(tree_died, "the member and its child end when the kernel is killed");
}

/// What this does not stop (documented in platforms.md item 15 and `Job::is_empty`): a member can
/// still use another process of the same user (this test process stands in for `explorer.exe`) as
/// the parent of a new process; that process is outside the Job, and the Job reports empty while it
/// lives.
#[test]
fn another_process_of_the_user_as_parent_is_outside_the_job_and_not_counted() {
    let mut cleanup = Cleanup::default();
    let job = Job::new().unwrap();
    // The member is this binary in a small role of its own: it reparents to us and reports.
    let mut member = me("member");
    member
        .env(PARENT, std::process::id().to_string())
        .env(ATTACKS, "reparent")
        .creation_flags(CREATE_NO_WINDOW | CREATE_SUSPENDED)
        .stdout(Stdio::piped());
    let mut member = member.spawn().unwrap();
    job.adopt_suspended(&Process::from_raw_pinned(member.as_raw_handle(), member.id()).unwrap()).unwrap();
    cleanup.pin(member.id());
    let mut lines = Vec::new();
    for line in BufReader::new(member.stdout.take().unwrap()).lines().map_while(Result::ok) {
        let done = line == "DONE";
        lines.push(format!("M {line}"));
        if done {
            break;
        }
    }
    let escapes = escaped(&lines);
    for &pid in &escapes {
        cleanup.pin(pid);
    }
    job.terminate(1).unwrap();
    let empty = job.wait_empty(LIMIT).unwrap();
    let reparented: Vec<u32> = lines.iter().filter_map(|l| l.strip_prefix("M ESCAPED reparent ")?.parse().ok()).collect();
    let survivor_alive = reparented.first().and_then(|&pid| open(pid, PROCESS_SYNCHRONIZE).ok()).is_some_and(|h| running(&h));
    let _ = member.wait();
    drop(cleanup);

    assert!(empty, "the Job reports empty");
    assert_eq!(reparented.len(), 1, "the reparented process was started: {lines:#?}");
    assert!(survivor_alive, "and it outlived TerminateJobObject: the known limit");
}
