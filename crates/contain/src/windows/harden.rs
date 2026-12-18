//! Narrows who may open the kernel process, and with what rights (safety review H1, H2).
//!
//! A process Job keeps a member tree together only as long as the members cannot reach the kernel
//! itself: a member that opens the kernel with `PROCESS_DUP_HANDLE` can copy the kernel's Job
//! handle (and then allow breakaway, or keep the Job alive after the kernel dies), and one that
//! opens it with `PROCESS_CREATE_PROCESS` can start a process "as a child of the kernel", which
//! lands in the kernel's Job instead of its own. By default every process of the same user may
//! open the kernel with all rights.
//!
//! [`harden_current_process`] replaces the kernel process's DACL with:
//!
//! | who | rights |
//! |---|---|
//! | the user the kernel runs as | `SYNCHRONIZE`, `PROCESS_TERMINATE`, `PROCESS_QUERY_INFORMATION`, `PROCESS_QUERY_LIMITED_INFORMATION`, `READ_CONTROL` |
//! | `OWNER RIGHTS` (S-1-3-4) | `READ_CONTROL` |
//! | `SYSTEM` | all |
//!
//! So another process of the same user (a worker CLI included) can still wait for the kernel, read
//! its basic information and end it (the desktop app, Task Manager, `taskkill`, libuv's
//! `process.kill(pid)`, which asks for exactly terminate + query + synchronize), but can no longer
//! duplicate its handles, create processes with it as the parent, read or write its memory, start
//! threads in it, change its information, its DACL or its owner.
//!
//! The `OWNER RIGHTS` entry matters: without it the owner of an object (here: the user) is
//! implicitly granted `READ_CONTROL` and `WRITE_DAC`, and could simply write the old DACL back.
//! With it, the owner gets exactly what the entry says. Taking ownership instead needs
//! `WRITE_OWNER` (not granted) or `SeTakeOwnershipPrivilege` (administrators only, disabled by
//! default even then).
//!
//! A process with `SeDebugPrivilege` enabled is not checked against a DACL at all. An elevated
//! kernel holds that privilege, and so do its workers, which start with a copy of the kernel's
//! token (a worker can enable a privilege its token holds). So the hardening also removes
//! `SeDebugPrivilege`, `SeTakeOwnershipPrivilege` and `SeRelabelPrivilege` from the kernel's own
//! token (removed, not disabled: a disabled privilege can be enabled again). The kernel does not
//! use them. Another process of the user that is elevated on its own is not affected.
//!
//! Handles opened before the change keep the rights they were opened with: access is checked
//! when a handle is opened, not when it is used. The kernel's own pseudo handle
//! (`GetCurrentProcess`) is not checked either. The DACL of a process is not inherited by its
//! children.

use std::ffi::c_void;
use std::io;
use std::mem::size_of;
use std::os::windows::io::{AsRawHandle, OwnedHandle};
use std::ptr;
use std::sync::OnceLock;

use windows_sys::Win32::Foundation::{ERROR_NOT_ALL_ASSIGNED, GetLastError, LUID};
use windows_sys::Win32::Security::{
    ACCESS_ALLOWED_ACE, ACL, ACL_REVISION, AddAccessAllowedAce, AdjustTokenPrivileges, CreateWellKnownSid, DACL_SECURITY_INFORMATION,
    GetLengthSid, GetTokenInformation, InitializeAcl, InitializeSecurityDescriptor, LUID_AND_ATTRIBUTES, LookupPrivilegeValueW, PSID,
    SE_DEBUG_NAME, SE_PRIVILEGE_REMOVED, SE_RELABEL_NAME, SE_TAKE_OWNERSHIP_NAME, SECURITY_DESCRIPTOR, SECURITY_MAX_SID_SIZE,
    SetKernelObjectSecurity, SetSecurityDescriptorDacl, TOKEN_ADJUST_PRIVILEGES, TOKEN_PRIVILEGES, TOKEN_QUERY, TOKEN_USER, TokenUser,
    WELL_KNOWN_SID_TYPE, WinCreatorOwnerRightsSid, WinLocalSystemSid,
};
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, OpenProcessToken, PROCESS_ALL_ACCESS, PROCESS_QUERY_INFORMATION, PROCESS_QUERY_LIMITED_INFORMATION,
    PROCESS_READ_CONTROL, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE,
};

use super::sys::{check, owned};

/// What the user the kernel runs as (and so every worker) may still do to the kernel process.
pub const USER_RIGHTS: u32 =
    PROCESS_SYNCHRONIZE | PROCESS_TERMINATE | PROCESS_QUERY_INFORMATION | PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_READ_CONTROL;

/// `SECURITY_DESCRIPTOR_REVISION`.
const SD_REVISION: u32 = 1;

static OUTCOME: OnceLock<Result<(), String>> = OnceLock::new();

/// Replaces the current process's DACL as the module notes describe. Call it once, as early as
/// possible (before any worker exists). The first outcome is kept for
/// [`hardening_outcome`] so a caller without logging yet can report it later; calling again
/// applies the DACL again.
pub fn harden_current_process() -> io::Result<()> {
    let result = apply();
    let _ = OUTCOME.set(result.as_ref().map(|_| ()).map_err(ToString::to_string));
    result
}

/// The outcome of the first [`harden_current_process`] call, `None` before it was called.
pub fn hardening_outcome() -> Option<&'static Result<(), String>> {
    OUTCOME.get()
}

fn apply() -> io::Result<()> {
    remove_privileges()?;
    let user = current_user_sid()?;
    let system = well_known_sid(WinLocalSystemSid)?;
    let owner_rights = well_known_sid(WinCreatorOwnerRightsSid)?;
    let user_sid = user_sid_ptr(&user);
    let entries: [(PSID, u32); 3] = [
        (user_sid, USER_RIGHTS),
        (owner_rights.as_ptr().cast_mut().cast::<c_void>(), PROCESS_READ_CONTROL),
        (system.as_ptr().cast_mut().cast::<c_void>(), PROCESS_ALL_ACCESS),
    ];

    let mut size = size_of::<ACL>();
    for &(sid, _) in &entries {
        // SAFETY: every `sid` points to a valid SID that lives until the end of this function.
        size += size_of::<ACCESS_ALLOWED_ACE>() - size_of::<u32>() + unsafe { GetLengthSid(sid) } as usize;
    }
    // ACLs must be DWORD aligned; keep the buffer in u32 units.
    let mut acl = vec![0u32; size.div_ceil(size_of::<u32>())];
    let acl_ptr = acl.as_mut_ptr().cast::<ACL>();
    // SAFETY: the buffer is writable for `size` bytes (rounded up) and DWORD aligned.
    check(unsafe { InitializeAcl(acl_ptr, (acl.len() * size_of::<u32>()) as u32, ACL_REVISION) })?;
    for &(sid, rights) in &entries {
        // SAFETY: `acl_ptr` is an initialised ACL with room for this entry (sized above); `sid`
        // is a valid SID.
        check(unsafe { AddAccessAllowedAce(acl_ptr, ACL_REVISION, rights, sid) })?;
    }

    let mut sd = SECURITY_DESCRIPTOR::default();
    let sd_ptr = (&raw mut sd).cast::<c_void>();
    // SAFETY: `sd` is writable storage of the right size and alignment.
    check(unsafe { InitializeSecurityDescriptor(sd_ptr, SD_REVISION) })?;
    // SAFETY: `sd` was initialised above; the descriptor only refers to `acl`, which outlives its
    // use below.
    check(unsafe { SetSecurityDescriptorDacl(sd_ptr, 1, acl_ptr, 0) })?;
    // SAFETY: the pseudo handle of the current process carries every access right, WRITE_DAC
    // included; the descriptor is valid (absolute form, DACL only).
    check(unsafe { SetKernelObjectSecurity(GetCurrentProcess(), DACL_SECURITY_INFORMATION, sd_ptr) })
}

/// Privileges that let a process ignore an object's DACL (`SeDebugPrivilege`) or take it over
/// (`SeTakeOwnershipPrivilege`, `SeRelabelPrivilege`). They are removed (not just disabled: a
/// disabled privilege can be enabled again) from the kernel's own token, so the workers, which
/// start with a copy of it, cannot have them either. An elevated kernel holds them; an ordinary
/// one does not, and then nothing changes.
const REMOVED_PRIVILEGES: [*const u16; 3] = [SE_DEBUG_NAME, SE_TAKE_OWNERSHIP_NAME, SE_RELABEL_NAME];

fn remove_privileges() -> io::Result<()> {
    let mut token = ptr::null_mut();
    // SAFETY: the pseudo handle of the current process is always valid; `token` outlives the call.
    check(unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY | TOKEN_ADJUST_PRIVILEGES, &mut token) })?;
    let token: OwnedHandle = owned(token)?;
    for name in REMOVED_PRIVILEGES {
        let mut luid = LUID::default();
        // SAFETY: `name` is a NUL-terminated constant from windows-sys; `luid` outlives the call.
        check(unsafe { LookupPrivilegeValueW(ptr::null(), name, &mut luid) })?;
        let removal =
            TOKEN_PRIVILEGES { PrivilegeCount: 1, Privileges: [LUID_AND_ATTRIBUTES { Luid: luid, Attributes: SE_PRIVILEGE_REMOVED }] };
        // SAFETY: the token is open with TOKEN_ADJUST_PRIVILEGES; `removal` is a valid one-entry
        // TOKEN_PRIVILEGES; no previous state is requested.
        check(unsafe { AdjustTokenPrivileges(token.as_raw_handle(), 0, &removal, 0, ptr::null_mut(), ptr::null_mut()) })?;
        // Success with ERROR_NOT_ALL_ASSIGNED means the token did not hold it: nothing to remove.
        // SAFETY: plain call.
        let last = unsafe { GetLastError() };
        if last != 0 && last != ERROR_NOT_ALL_ASSIGNED {
            return Err(io::Error::from_raw_os_error(last as i32));
        }
    }
    Ok(())
}

/// The `TOKEN_USER` of the current process's token, in a buffer aligned for it.
fn current_user_sid() -> io::Result<Vec<u64>> {
    let mut token = ptr::null_mut();
    // SAFETY: the pseudo handle of the current process is always valid; `token` outlives the call.
    check(unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) })?;
    let token: OwnedHandle = owned(token)?;
    let mut needed = 0u32;
    // SAFETY: the documented size query: no buffer, `needed` receives the byte count. It fails
    // with ERROR_INSUFFICIENT_BUFFER by design.
    unsafe { GetTokenInformation(token.as_raw_handle(), TokenUser, ptr::null_mut(), 0, &mut needed) };
    if needed == 0 {
        return Err(io::Error::last_os_error());
    }
    let mut buf = vec![0u64; (needed as usize).div_ceil(size_of::<u64>())];
    // SAFETY: the buffer is writable for at least `needed` bytes and aligned for TOKEN_USER.
    check(unsafe {
        GetTokenInformation(token.as_raw_handle(), TokenUser, buf.as_mut_ptr().cast::<c_void>(), (buf.len() * 8) as u32, &mut needed)
    })?;
    Ok(buf)
}

/// The SID inside a buffer filled by [`current_user_sid`].
fn user_sid_ptr(buf: &[u64]) -> PSID {
    // SAFETY: the buffer starts with a TOKEN_USER written by GetTokenInformation; its `Sid` points
    // into the same buffer, which the caller keeps alive while the pointer is used.
    unsafe { (*buf.as_ptr().cast::<TOKEN_USER>()).User.Sid }
}

fn well_known_sid(kind: WELL_KNOWN_SID_TYPE) -> io::Result<Vec<u32>> {
    let mut sid = vec![0u32; (SECURITY_MAX_SID_SIZE as usize).div_ceil(4)];
    let mut len = SECURITY_MAX_SID_SIZE;
    // SAFETY: `sid` is writable for `len` bytes (the documented maximum SID size); no domain SID
    // is needed for these two well-known SIDs.
    check(unsafe { CreateWellKnownSid(kind, ptr::null_mut(), sid.as_mut_ptr().cast::<c_void>(), &mut len) })?;
    sid.truncate((len as usize).div_ceil(4));
    Ok(sid)
}
