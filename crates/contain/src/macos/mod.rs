//! macOS: libproc process table, `waitid` through libc (nix 0.28 has none for Apple targets), the
//! environment of another process through `KERN_PROCARGS2`, and the current directory through
//! `PROC_PIDVNODEPATHINFO`. Owned by K1a (design `stage1-process-containment.md` 2.3, 8.2; K1v V6,
//! V9, V10).

use std::ffi::CStr;
use std::io;
use std::mem::{size_of, zeroed};
use std::os::unix::ffi::OsStrExt;
use std::path::PathBuf;

use crate::common::{Pid, StartTime};
use crate::posix::{ExitInfo, ProcEntry, ProcTable};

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
    // Room for processes started between the two calls.
    let mut pids = vec![0 as libc::pid_t; n as usize + 256];
    let bytes = libc::c_int::try_from(pids.len() * size_of::<libc::pid_t>()).map_err(io::Error::other)?;
    // SAFETY: `pids` is writable for `bytes` bytes and outlives the call.
    let got = unsafe { libc::proc_listallpids(pids.as_mut_ptr().cast(), bytes) };
    if got <= 0 {
        return Err(io::Error::last_os_error());
    }
    pids.truncate(got as usize);
    pids.retain(|&p| p > 0);
    Ok(pids)
}

/// `proc_pidinfo(PROC_PIDTBSDINFO)`: same-user processes only (`EPERM` otherwise, K1v V10).
fn bsdinfo(pid: libc::pid_t) -> io::Result<libc::proc_bsdinfo> {
    // SAFETY: an all-zero `proc_bsdinfo` (integers and byte arrays) is a valid value.
    let mut info: libc::proc_bsdinfo = unsafe { zeroed() };
    let size = size_of::<libc::proc_bsdinfo>() as libc::c_int;
    // SAFETY: the buffer is `info`, writable for exactly `size` bytes, and outlives the call.
    let got = unsafe { libc::proc_pidinfo(pid, libc::PROC_PIDTBSDINFO, 0, (&raw mut info).cast(), size) };
    if got != size {
        return Err(io::Error::last_os_error());
    }
    Ok(info)
}

/// `proc_pidinfo(PROC_PIDT_SHORTBSDINFO)`: ppid, pgid, uid and status without the start time;
/// used for processes `bsdinfo` refuses (another user's), which are reported but never signalled.
fn shortinfo(pid: libc::pid_t) -> io::Result<libc::proc_bsdshortinfo> {
    // SAFETY: an all-zero `proc_bsdshortinfo` is a valid value.
    let mut info: libc::proc_bsdshortinfo = unsafe { zeroed() };
    let size = size_of::<libc::proc_bsdshortinfo>() as libc::c_int;
    // SAFETY: the buffer is `info`, writable for exactly `size` bytes, and outlives the call.
    let got = unsafe { libc::proc_pidinfo(pid, libc::PROC_PIDT_SHORTBSDINFO, 0, (&raw mut info).cast(), size) };
    if got != size {
        return Err(io::Error::last_os_error());
    }
    Ok(info)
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

pub(crate) fn process_table() -> io::Result<ProcTable> {
    let mut table = ProcTable::default();
    for pid in all_pids()? {
        let entry = match bsdinfo(pid) {
            Ok(info) => ProcEntry {
                pid: pid as Pid,
                ppid: info.pbi_ppid,
                pgid: info.pbi_pgid,
                sid: sid_of(pid),
                uid: info.pbi_uid,
                start: start_of(&info),
                zombie: info.pbi_status == libc::SZOMB,
            },
            Err(e) if gone(&e) => continue,
            Err(_) => match shortinfo(pid) {
                Ok(info) => ProcEntry {
                    pid: pid as Pid,
                    ppid: info.pbsi_ppid,
                    pgid: info.pbsi_pgid,
                    sid: sid_of(pid),
                    uid: info.pbsi_uid,
                    start: StartTime(0),
                    zombie: info.pbsi_status == libc::SZOMB,
                },
                Err(e) if gone(&e) => continue,
                Err(_) => {
                    table.unreadable += 1;
                    continue;
                }
            },
        };
        table.entries.push(entry);
    }
    Ok(table)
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

/// The environment of `pid` from `KERN_PROCARGS2` (K1v V9): `argc`, the exec path, padding,
/// `argc` arguments, then the environment up to an empty string.
pub(crate) fn environ(pid: Pid) -> io::Result<Vec<Vec<u8>>> {
    let mut mib = [libc::CTL_KERN, libc::KERN_PROCARGS2, raw_pid(pid)?];
    let mut buf = vec![0u8; argmax()?];
    let mut len = buf.len();
    // SAFETY: `buf` is writable for `len` bytes and `len` receives the number written; no new value.
    let r = unsafe { libc::sysctl(mib.as_mut_ptr(), 3, buf.as_mut_ptr().cast(), &mut len, std::ptr::null_mut(), 0) };
    if r != 0 {
        return Err(io::Error::last_os_error());
    }
    buf.truncate(len);
    Ok(parse_procargs(&buf).unwrap_or_default())
}

/// Splits a `KERN_PROCARGS2` buffer; `None` when it is too short to hold `argc`.
fn parse_procargs(buf: &[u8]) -> Option<Vec<Vec<u8>>> {
    let argc = i32::from_ne_bytes(buf.get(..4)?.try_into().ok()?).max(0) as usize;
    let mut fields = buf[4..].split(|&b| b == 0);
    fields.next()?; // exec path
    let mut rest = fields.skip_while(|f| f.is_empty());
    rest.by_ref().take(argc).for_each(drop);
    Some(rest.take_while(|f| !f.is_empty()).map(<[u8]>::to_vec).collect())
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

    #[test]
    fn procargs_buffers_are_split_into_the_environment() {
        let mut buf = 2i32.to_ne_bytes().to_vec();
        buf.extend_from_slice(b"/bin/sleep\0\0\0\0/bin/sleep\x0030\0A=1\0B=2\0\0junk\0");
        assert_eq!(parse_procargs(&buf).unwrap(), [b"A=1".to_vec(), b"B=2".to_vec()]);
        assert_eq!(parse_procargs(&[1, 0]), None);
    }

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
