//! Small private helpers around raw Win32 results: turning a returned handle into an
//! [`OwnedHandle`] (so it is always closed) and a `BOOL` into an `io::Result`.

use std::io;
use std::os::windows::io::{FromRawHandle, OwnedHandle};

use windows_sys::Win32::Foundation::{FILETIME, HANDLE, INVALID_HANDLE_VALUE};

/// `Ok(())` for a non-zero `BOOL`, otherwise the thread's last error.
pub(crate) fn check(ok: i32) -> io::Result<()> {
    if ok == 0 { Err(io::Error::last_os_error()) } else { Ok(()) }
}

/// Takes ownership of a handle a Win32 call has just returned. Null and `INVALID_HANDLE_VALUE`
/// are the two failure values of the calls used in this crate; both become the last error.
pub(crate) fn owned(handle: HANDLE) -> io::Result<OwnedHandle> {
    if handle.is_null() || handle == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `handle` was just returned by a successful Win32 call that creates a new handle,
    // so it is open and nothing else owns it; the `OwnedHandle` closes it exactly once.
    Ok(unsafe { OwnedHandle::from_raw_handle(handle) })
}

/// A `FILETIME` as one number (100 ns ticks since 1601-01-01 UTC).
pub(crate) fn ticks(time: FILETIME) -> u64 {
    (u64::from(time.dwHighDateTime) << 32) | u64::from(time.dwLowDateTime)
}
