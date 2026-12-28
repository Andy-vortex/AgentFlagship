//! macOS: libproc process table, `waitid` through libc (nix 0.28 has none for Apple targets), the
//! environment of another process through `KERN_PROCARGS2`, and the current directory through
//! `PROC_PIDVNODEPATHINFO`. Owned by K1a (design `stage1-process-containment.md` 2.3, 8.2; K1v V6,
//! V9, V10). [`Lineage`] keeps track of who descends from a containment's root (CT1); [`TreeGuard`]
//! ends an executor terminal's tree when the kernel dies (PK2).

pub mod guard;
pub mod lineage;

pub use guard::TreeGuard;
pub use lineage::Lineage;

use std::ffi::CStr;
use std::io;
use std::mem::{size_of, zeroed};
use std::os::unix::ffi::OsStrExt;
use std::path::PathBuf;

use crate::common::closing::Row;
use crate::common::lineage::answered;
use crate::common::{Pid, StartTime, Token};
use crate::posix::{ExitInfo, ProcEntry};

fn raw_pid(pid: Pid) -> io::Result<libc::pid_t> {
    libc::pid_t::try_from(pid).map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))
}

fn gone(e: &io::Error) -> bool {
    e.raw_os_error() == Some(libc::ESRCH)
}

/// Every pid (`proc_listallpids`).
fn all_pids() -> io::Result<Vec<libc::pid_t>> {
    // SAFETY: a null buffer with size 0 only asks for the current number of processes.
    let n = unsafe { libc::proc_listallpids(std::ptr::null_mut(), 0) };
    if n <= 0 {
        return Err(io::Error::last_os_error());
    }
    // Room for processes started between the two calls; a list that fills all of it may have been cut off.
    let mut pids = vec![0 as libc::pid_t; n as usize + 256];
    loop {
        let bytes = libc::c_int::try_from(pids.len() * size_of::<libc::pid_t>()).map_err(io::Error::other)?;
        // SAFETY: `pids` is writable for `bytes` bytes and outlives the call.
        let got = unsafe { libc::proc_listallpids(pids.as_mut_ptr().cast(), bytes) };
        if got <= 0 {
            return Err(io::Error::last_os_error());
        }
        if (got as usize) < pids.len() {
            pids.truncate(got as usize);
            pids.retain(|&p| p > 0);
            return Ok(pids);
        }
        pids.resize(pids.len() * 2, 0);
    }
}

/// Every pid, for the process table. The system makes the list in one go; it names those that nobody has reaped too.
pub(crate) fn listed() -> io::Result<Vec<Pid>> {
    Ok(all_pids()?.into_iter().map(|pid| pid as Pid).collect())
}

/// `proc_pidinfo` into a structure of integers and byte arrays ([`answered`]).
///
/// # Safety
/// All-zero bytes, and whatever the system writes for `flavor`, must be valid values of `T`.
unsafe fn pid_info<T>(pid: libc::pid_t, flavor: libc::c_int, arg: u64) -> io::Result<T> {
    // SAFETY: the caller vouches for all-zero bytes.
    let mut info: T = unsafe { zeroed() };
    let size = size_of::<T>() as libc::c_int;
    // SAFETY: the buffer is `info`, writable for exactly `size` bytes, and outlives the call.
    let call = || unsafe { libc::proc_pidinfo(pid, flavor, arg, (&raw mut info).cast(), size) };
    answered(size, nix::errno::Errno::clear, call, nix::errno::Errno::last_raw)?;
    Ok(info)
}

/// `proc_pidinfo(PROC_PIDTBSDINFO)`: same-user processes only (`EPERM` otherwise, K1v V10).
fn bsdinfo(pid: libc::pid_t) -> io::Result<libc::proc_bsdinfo> {
    // SAFETY: `proc_bsdinfo` is integers and byte arrays.
    unsafe { pid_info(pid, libc::PROC_PIDTBSDINFO, 0) }
}

/// `proc_pidinfo(PROC_PIDT_SHORTBSDINFO)`: ppid, pgid, uid and status without the start time;
/// used for processes `bsdinfo` refuses (another user's), which are reported but never signalled.
fn shortinfo(pid: libc::pid_t) -> io::Result<libc::proc_bsdshortinfo> {
    // SAFETY: `proc_bsdshortinfo` is integers and byte arrays.
    unsafe { pid_info(pid, libc::PROC_PIDT_SHORTBSDINFO, 0) }
}

fn start_of(info: &libc::proc_bsdinfo) -> StartTime {
    StartTime(info.pbi_start_tvsec.saturating_mul(1_000_000).saturating_add(info.pbi_start_tvusec))
}

fn sid_of(pid: libc::pid_t) -> Option<Pid> {
    nix::unistd::getsid(Some(nix::unistd::Pid::from_raw(pid))).ok().map(|p| p.as_raw() as Pid)
}

pub(crate) fn start_time(pid: Pid) -> io::Result<Option<StartTime>> {
    match bsdinfo(raw_pid(pid)?) {
        Ok(info) => Ok(Some(start_of(&info))),
        Err(e) if gone(&e) => Ok(None),
        Err(e) => Err(e),
    }
}

/// The row of `pid` in the process table. One that has exited has none, whether it is reaped or not.
pub(crate) fn row(pid: Pid) -> Row<ProcEntry> {
    let Ok(raw) = raw_pid(pid) else { return Row::Unreadable };
    match bsdinfo(raw) {
        Ok(info) => Row::Runs(ProcEntry {
            pid,
            ppid: info.pbi_ppid,
            pgid: info.pbi_pgid,
            sid: sid_of(raw),
            uid: info.pbi_uid,
            start: start_of(&info),
            zombie: info.pbi_status == libc::SZOMB,
            stopped: info.pbi_status == libc::SSTOP,
        }),
        Err(e) if gone(&e) => Row::Exited,
        Err(_) => match shortinfo(raw) {
            Ok(info) => Row::Runs(ProcEntry {
                pid,
                ppid: info.pbsi_ppid,
                pgid: info.pbsi_pgid,
                sid: sid_of(raw),
                uid: info.pbsi_uid,
                start: StartTime(0),
                zombie: info.pbsi_status == libc::SZOMB,
                stopped: info.pbsi_status == libc::SSTOP,
            }),
            Err(e) if gone(&e) => Row::Exited,
            Err(_) => Row::Unreadable,
        },
    }
}

fn argmax() -> io::Result<usize> {
    let mut mib = [libc::CTL_KERN, libc::KERN_ARGMAX];
    let mut value: libc::c_int = 0;
    let mut len = size_of::<libc::c_int>();
    // SAFETY: `mib` names a read-only integer; `value` is writable for `len` bytes; no new value.
    let r = unsafe { libc::sysctl(mib.as_mut_ptr(), 2, (&raw mut value).cast(), &mut len, std::ptr::null_mut(), 0) };
    if r != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(value.max(4096) as usize)
}

/// The token in the environment of `pid` from `KERN_PROCARGS2` (K1v V9). With System Integrity
/// Protection on, the call succeeds for the system's own programs but leaves the environment out;
/// that is an error here ([`crate::common::procargs::token_in`]).
pub(crate) fn token(pid: Pid) -> io::Result<Option<Token>> {
    let mut mib = [libc::CTL_KERN, libc::KERN_PROCARGS2, raw_pid(pid)?];
    let mut buf = vec![0u8; argmax()?];
    let mut len = buf.len();
    // SAFETY: `buf` is writable for `len` bytes and `len` receives the number written; no new value.
    let r = unsafe { libc::sysctl(mib.as_mut_ptr(), 3, buf.as_mut_ptr().cast(), &mut len, std::ptr::null_mut(), 0) };
    if r != 0 {
        return Err(io::Error::last_os_error());
    }
    buf.truncate(len);
    crate::common::procargs::token_in(&buf)
}

/// `pvi_cdir` of `proc_pidinfo(PROC_PIDVNODEPATHINFO)`: the real path (symbolic links resolved,
/// for example `/private/var/…`; K1v V10).
pub(crate) fn cwd(pid: Pid) -> io::Result<PathBuf> {
    // SAFETY: an all-zero `proc_vnodepathinfo` is a valid value.
    let mut info: libc::proc_vnodepathinfo = unsafe { zeroed() };
    let size = size_of::<libc::proc_vnodepathinfo>() as libc::c_int;
    // SAFETY: the buffer is `info`, writable for exactly `size` bytes, and outlives the call.
    let got = unsafe { libc::proc_pidinfo(raw_pid(pid)?, libc::PROC_PIDVNODEPATHINFO, 0, (&raw mut info).cast(), size) };
    if got != size {
        return Err(io::Error::last_os_error());
    }
    // The libc crate splits `vip_path` (MAXPATHLEN chars) into 32 x 32.
    let flat: Vec<u8> = info.pvi_cdir.vip_path.iter().flatten().map(|&c| c as u8).collect();
    let path = CStr::from_bytes_until_nul(&flat).map_err(io::Error::other)?;
    if path.is_empty() {
        return Err(io::Error::new(io::ErrorKind::NotFound, "no current directory"));
    }
    Ok(PathBuf::from(std::ffi::OsStr::from_bytes(path.to_bytes())))
}

/// `waitid(P_PID, pid, WEXITED | WNOWAIT [| WNOHANG])` through libc (K1v V6): the exit without
/// reaping.
pub(crate) fn peek_exit(pid: Pid, block: bool) -> io::Result<Option<ExitInfo>> {
    let id = libc::id_t::try_from(pid).map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))?;
    let flags = libc::WEXITED | libc::WNOWAIT | if block { 0 } else { libc::WNOHANG };
    loop {
        // SAFETY: an all-zero `siginfo_t` is valid output storage.
        let mut info: libc::siginfo_t = unsafe { zeroed() };
        // SAFETY: `info` is writable and outlives the call; P_PID with a pid is a documented use.
        let r = unsafe { libc::waitid(libc::P_PID, id, &mut info, flags) };
        if r == -1 {
            let err = io::Error::last_os_error();
            if err.raw_os_error() == Some(libc::EINTR) {
                continue;
            }
            return Err(err);
        }
        // SAFETY: after a successful waitid the pid and status members are the ones the kernel
        // filled in (or zero when WNOHANG found nothing).
        let (si_pid, si_status) = unsafe { (info.si_pid(), info.si_status()) };
        if si_pid == 0 {
            return Ok(None);
        }
        match info.si_code {
            libc::CLD_EXITED => return Ok(Some(ExitInfo::exited(si_status))),
            libc::CLD_KILLED | libc::CLD_DUMPED => return Ok(Some(ExitInfo::signalled(si_status))),
            // Darwin's waitid also reports a stopped (or continued) child although only WEXITED
            // was asked for (seen with SIGSTOP on macos-15-intel); with WNOWAIT the report stays.
            // It is not an exit: say "still running", and when blocking, look again shortly.
            _ if !block => return Ok(None),
            _ => std::thread::sleep(std::time::Duration::from_millis(50)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::posix::process_table;

    #[test]
    fn own_row_is_in_the_table() {
        let me = std::process::id();
        let table = process_table().unwrap();
        let row = table.entries.iter().find(|e| e.pid == me).expect("own row");
        assert_eq!(Some(row.start), start_time(me).unwrap());
        assert!(row.start != StartTime(0));
        assert_eq!(row.uid, nix::unistd::geteuid().as_raw());
    }

    #[test]
    fn an_answer_of_another_length_is_no_missing_process() {
        nix::errno::Errno::set_raw(libc::ESRCH);
        // Room for more than the system has to say about a process.
        // SAFETY: any bytes are valid.
        let long = unsafe { pid_info::<[u8; 1024]>(std::process::id() as libc::pid_t, libc::PROC_PIDTBSDINFO, 0) };
        assert!(!gone(&long.unwrap_err()));
    }

    #[test]
    fn a_stopped_child_is_not_an_exit() {
        use nix::sys::signal::{Signal, kill};
        let mut child = std::process::Command::new("/bin/sleep").arg("30").spawn().unwrap();
        let pid = child.id();
        let target = nix::unistd::Pid::from_raw(pid as i32);
        kill(target, Signal::SIGSTOP).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(300));
        assert_eq!(peek_exit(pid, false).unwrap(), None, "stopped, not exited");
        kill(target, Signal::SIGCONT).unwrap();
        kill(target, Signal::SIGKILL).unwrap();
        assert_eq!(peek_exit(pid, true).unwrap(), Some(ExitInfo::signalled(libc::SIGKILL)));
        use std::os::unix::process::ExitStatusExt;
        assert_eq!(child.wait().unwrap().signal(), Some(libc::SIGKILL), "reaped only now");
    }
}
