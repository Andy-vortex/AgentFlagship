//! What the macOS tests need to hold with System Integrity Protection on and off (CT1).
#![allow(dead_code)]

use std::io;
use std::process::{Command, Stdio};

use contain::common::{Pid, StartTime, TOKEN_ENV, Token};
use contain::posix;

/// Whether this Mac gives the environment of its own programs: decided by reading one, not by
/// asking whether System Integrity Protection is on. There is no third answer, in particular never
/// "read, and there is no token".
pub fn system_environments_are_given() -> bool {
    let token = Token::generate().unwrap();
    // `spawn` returns after the exec, so this reads /bin/sleep and not this test.
    let mut child = Command::new("/bin/sleep").arg("60").env(TOKEN_ENV, token.to_hex()).stdin(Stdio::null()).spawn().unwrap();
    let read = posix::read_token(child.id());
    child.kill().unwrap();
    child.wait().unwrap();
    let given = match &read {
        Ok(found) => {
            assert_eq!(*found, Some(token), "an environment without the token that was put there");
            true
        }
        Err(e) => {
            assert_eq!(e.kind(), io::ErrorKind::PermissionDenied, "{e}");
            false
        }
    };
    eprintln!("CT1 probe: the environment of /bin/sleep is {}", if given { "given" } else { "withheld" });
    given
}

/// `(pbi_status, start time)` of a live process of this user; `None` when it is gone or a zombie.
fn status(pid: Pid) -> Option<(u32, StartTime)> {
    // SAFETY: an all-zero proc_bsdinfo is valid output storage.
    let mut info: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
    let size = size_of::<libc::proc_bsdinfo>() as libc::c_int;
    // SAFETY: the buffer is `info`, writable for `size` bytes.
    let got = unsafe { libc::proc_pidinfo(pid as libc::c_int, libc::PROC_PIDTBSDINFO, 0, (&raw mut info).cast(), size) };
    let start = StartTime(info.pbi_start_tvsec * 1_000_000 + info.pbi_start_tvusec);
    (got == size && info.pbi_status != libc::SZOMB).then_some((info.pbi_status, start))
}

/// The process still runs and is not stopped. `/bin/sleep` catches nothing, so any signal
/// containment sends would show: the stop signal in the state, the others by ending it.
pub fn untouched(id: &contain::common::Identity) -> bool {
    status(id.pid).is_some_and(|(status, start)| status != libc::SSTOP && start == id.start)
}
