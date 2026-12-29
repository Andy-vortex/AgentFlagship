//! Linux: `/proc` scans, pidfd, child subreaper, directed reaping of adopted children, cgroup v2
//! detection, and the kernel side of the shim's control connection ([`control`]). Owned by K1a
//! (design `stage1-process-containment.md` 2.2, 2.2.1, 8.2).

pub use crate::posix::control;

use std::collections::HashSet;
use std::fs;
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use nix::errno::Errno;
use nix::sys::wait::{Id, WaitPidFlag, WaitStatus, waitid};
use nix::unistd::Pid as NixPid;

use crate::common::closing::Row;
use crate::common::{Pid, StartTime, Token};
use crate::posix::{ExitInfo, ProcEntry, process_table};

/// The fields of `/proc/<pid>/stat` containment uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stat {
    pub pid: Pid,
    /// Field 3, one letter (`R`, `S`, `Z`, …).
    pub state: char,
    pub ppid: Pid,
    pub pgid: Pid,
    pub sid: Pid,
    /// Field 22, clock ticks since boot.
    pub start: StartTime,
}

/// Parses `/proc/<pid>/stat`. The command name (field 2) may contain spaces and parentheses, so
/// fields are counted after the **last** `)` (K1v V8).
pub fn parse_stat(text: &str) -> Option<Stat> {
    let open = text.find('(')?;
    let close = text.rfind(')')?;
    let pid = text[..open].trim().parse().ok()?;
    let fields: Vec<&str> = text.get(close + 1..)?.split_whitespace().collect();
    // fields[0] is field 3 (state), so field N is fields[N - 3].
    let state = fields.first()?.chars().next()?;
    let num = |n: usize| -> Option<u64> { fields.get(n - 3)?.parse().ok() };
    Some(Stat {
        pid,
        state,
        ppid: u32::try_from(num(4)?).ok()?,
        pgid: u32::try_from(num(5)?).ok()?,
        sid: u32::try_from(num(6)?).ok()?,
        start: StartTime(num(22)?),
    })
}

fn proc_path(pid: Pid) -> PathBuf {
    PathBuf::from(format!("/proc/{pid}"))
}

fn gone(e: &io::Error) -> bool {
    e.kind() == io::ErrorKind::NotFound || e.raw_os_error() == Some(libc::ESRCH)
}

/// The stat of `pid`; `Ok(None)` when it does not exist.
pub fn stat(pid: Pid) -> io::Result<Option<Stat>> {
    match fs::read_to_string(proc_path(pid).join("stat")) {
        Ok(text) => parse_stat(&text).map(Some).ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "unparsable /proc stat")),
        Err(e) if gone(&e) => Ok(None),
        Err(e) => Err(e),
    }
}

pub(crate) fn start_time(pid: Pid) -> io::Result<Option<StartTime>> {
    Ok(stat(pid)?.map(|s| s.start))
}

/// Every pid in `/proc`, in the order of their numbers. The list is not of one moment, but as a rule nobody's child is
/// missing unless its parent is there: numbers are given out in order, so a child behind the reader was started, while the
/// list was made, by somebody whom the reader had met. Not so when the numbers start again from the beginning just then: the
/// child may have a low one behind the reader and the parent a high one, gone before the reader comes to it. That somebody
/// is called stopped or gone takes two readings on end, and it would have to happen in both.
pub(crate) fn listed() -> io::Result<Vec<Pid>> {
    let mut pids = Vec::new();
    for dirent in fs::read_dir("/proc")? {
        pids.extend(dirent?.file_name().to_str().and_then(|n| n.parse::<Pid>().ok()));
    }
    Ok(pids)
}

/// The row of `pid` in the process table.
pub(crate) fn row(pid: Pid) -> Row<ProcEntry> {
    let uid = match fs::metadata(proc_path(pid)) {
        // A process that made itself non-dumpable has `/proc/<pid>` owned by root; its real
        // owner is in `status` (H3).
        Ok(m) if m.uid() == 0 && !nix::unistd::geteuid().is_root() => status_uid(pid).unwrap_or(0),
        Ok(m) => m.uid(),
        Err(e) if gone(&e) => return Row::Exited,
        Err(_) => return Row::Unreadable,
    };
    match stat(pid) {
        Ok(Some(s)) => Row::of(ProcEntry {
            pid,
            ppid: s.ppid,
            pgid: s.pgid,
            sid: Some(s.sid),
            uid,
            start: s.start,
            zombie: s.state == 'Z' || s.state == 'X',
            stopped: s.state == 'T' || s.state == 't',
        }),
        Ok(None) => Row::Exited,
        Err(_) => Row::Unreadable,
    }
}

/// The parent `pid` has now, also when it is a zombie; `Ok(None)` when it is not there or not shown (`hidepid`).
pub(crate) fn parent_of(pid: Pid) -> io::Result<Option<Pid>> {
    Ok(stat(pid)?.map(|s| s.ppid))
}

/// Whether every thread of `pid` is stopped, gone, or (`for_child`) waits inside the system. `false` when that could not be read, unless the process is gone.
pub(crate) fn every_thread_stopped(pid: Pid, for_child: bool) -> bool {
    let threads = match fs::read_dir(proc_path(pid).join("task")) {
        Ok(threads) => threads,
        Err(e) => return gone(&e),
    };
    threads.into_iter().all(|thread| match thread.and_then(|t| fs::read_to_string(t.path().join("stat"))) {
        Ok(text) => parse_stat(&text).is_some_and(|s| matches!(s.state, 'T' | 't' | 'Z' | 'X') || (for_child && s.state == 'D')),
        Err(e) => gone(&e),
    })
}

/// The effective uid from the `Uid:` line of `/proc/<pid>/status` (readable for every process).
pub fn status_uid(pid: Pid) -> Option<u32> {
    let text = fs::read_to_string(proc_path(pid).join("status")).ok()?;
    parse_status_uid(&text)
}

/// The effective uid (second number) of a `status` text.
fn parse_status_uid(text: &str) -> Option<u32> {
    text.lines().find_map(|l| l.strip_prefix("Uid:"))?.split_whitespace().nth(1)?.parse().ok()
}

/// The token in `/proc/<pid>/environ` (entries separated by NULs).
pub(crate) fn token(pid: Pid) -> io::Result<Option<Token>> {
    let raw = fs::read(proc_path(pid).join("environ"))?;
    Ok(Token::find_in_environ(raw.split(|&b| b == 0)))
}

/// `/proc/<pid>/cwd`.
pub(crate) fn cwd(pid: Pid) -> io::Result<PathBuf> {
    fs::read_link(proc_path(pid).join("cwd"))
}

/// `waitid(P_PID, pid, WEXITED | WNOWAIT [| WNOHANG])` through nix: the exit without reaping.
pub(crate) fn peek_exit(pid: Pid, block: bool) -> io::Result<Option<ExitInfo>> {
    let raw = i32::try_from(pid).map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))?;
    let mut flags = WaitPidFlag::WEXITED | WaitPidFlag::WNOWAIT;
    if !block {
        flags |= WaitPidFlag::WNOHANG;
    }
    loop {
        return match waitid(Id::Pid(NixPid::from_raw(raw)), flags) {
            Ok(WaitStatus::Exited(_, code)) => Ok(Some(ExitInfo::exited(code))),
            Ok(WaitStatus::Signaled(_, sig, _)) => Ok(Some(ExitInfo::signalled(sig as i32))),
            Ok(_) => Ok(None),
            Err(Errno::EINTR) => continue,
            Err(e) => Err(e.into()),
        };
    }
}

/// A pidfd (`pidfd_open(2)`, Linux 5.3; K1v V8). It keeps naming the process it was opened for:
/// after that process is reaped, signals through it fail with `ESRCH` instead of reaching a later
/// process with the same pid.
#[derive(Debug)]
pub struct Pidfd(OwnedFd);

impl Pidfd {
    /// Opens a pidfd for `pid`. `ESRCH` when no such process exists; `ENOSYS` on kernels before 5.3.
    pub fn open(pid: Pid) -> io::Result<Pidfd> {
        let raw = libc::pid_t::try_from(pid).map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))?;
        // SAFETY: `pidfd_open(pid, flags)` takes two integers and touches no memory of ours; libc
        // has no wrapper, so the raw syscall is used as the man page documents.
        let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, raw, 0 as libc::c_uint) };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        let fd = i32::try_from(fd).map_err(|_| io::Error::other("pidfd_open returned an out-of-range descriptor"))?;
        // SAFETY: the syscall just returned this new descriptor, and nothing else owns it.
        Ok(Pidfd(unsafe { OwnedFd::from_raw_fd(fd) }))
    }

    /// `pidfd_send_signal(fd, sig, NULL, 0)` (Linux 5.1).
    pub fn send_signal(&self, sig: i32) -> io::Result<()> {
        // SAFETY: a valid pidfd we own, a signal number, a null siginfo pointer (allowed: the kernel
        // then fills in the default info) and flags 0, as `pidfd_send_signal(2)` documents.
        let r = unsafe {
            libc::syscall(libc::SYS_pidfd_send_signal, self.0.as_raw_fd(), sig, std::ptr::null::<libc::siginfo_t>(), 0 as libc::c_uint)
        };
        if r < 0 { Err(io::Error::last_os_error()) } else { Ok(()) }
    }
}

/// Resumes a pinned shim that a member stopped (`SIGSTOP`, the H3 variant): when `/proc` shows it
/// stopped (`T` or `t`), sends `SIGCONT` through the pin. Returns whether it was stopped. Call it
/// before a request to the shim and when a request times out. Only helps while the kernel is
/// alive; after a kernel crash nothing can resume the shim (a documented boundary).
pub fn resume_if_stopped(shim: &crate::posix::Pinned) -> io::Result<bool> {
    if shim.is_reaped() {
        return Ok(false);
    }
    match stat(shim.pid())? {
        Some(s) if s.state == 'T' || s.state == 't' => Ok(shim.signal(crate::posix::Signal::Cont)?),
        _ => Ok(false),
    }
}

/// Makes this process a child subreaper (`PR_SET_CHILD_SUBREAPER`, Linux 3.4): orphaned
/// descendants are re-parented to it instead of init (design 2.2). Not inherited by children;
/// kept across `execve`.
pub fn set_child_subreaper() -> io::Result<()> {
    nix::sys::prctl::set_child_subreaper(true).map_err(io::Error::from)
}

/// Whether this process is a child subreaper.
pub fn is_child_subreaper() -> io::Result<bool> {
    nix::sys::prctl::get_child_subreaper().map_err(io::Error::from)
}

/// Children of this process that are not in `known` (the kernel's own spawned children, kept by
/// the process and terminal layers): processes adopted because this process is a subreaper
/// (design 2.2). Includes zombies.
pub fn adopted_children(known: &HashSet<Pid>) -> io::Result<Vec<ProcEntry>> {
    let me = std::process::id();
    Ok(process_table()?.entries.into_iter().filter(|e| e.ppid == me && e.pid != me && !known.contains(&e.pid)).collect())
}

/// Reaps one adopted zombie with a **directed** `waitpid(pid, WNOHANG)` (never `waitpid(-1)`,
/// design 2.2). Only acts when `entry` is still our zombie child with the same start time;
/// `Ok(None)` otherwise. The caller must not pass a child some other part of the process waits
/// for (see [`adopted_children`]).
pub fn reap_adopted(entry: &ProcEntry) -> io::Result<Option<ExitInfo>> {
    let me = std::process::id();
    match stat(entry.pid)? {
        Some(now) if now.ppid == me && now.start == entry.start && now.state == 'Z' => crate::posix::reap_now(entry.pid),
        _ => Ok(None),
    }
}

/// What cgroup v2 offers this process (design 2.2, 9.2 #6: detect and log only, never used).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CgroupProbe {
    /// The cgroup v2 path of this process (`0::<path>` in `/proc/self/cgroup`), if any.
    pub path: Option<String>,
    /// That cgroup's folder has `cgroup.kill`.
    pub has_kill: bool,
    /// This process may create a child cgroup there (checked by the folder's write permission,
    /// nothing is created).
    pub writable: bool,
}

impl CgroupProbe {
    /// Whether per-executor cgroups could be used.
    pub fn usable(&self) -> bool {
        self.path.is_some() && self.has_kill && self.writable
    }
}

/// Probes cgroup v2 without changing anything.
pub fn probe_cgroup() -> CgroupProbe {
    let path = fs::read_to_string("/proc/self/cgroup")
        .ok()
        .and_then(|text| text.lines().find_map(|line| line.strip_prefix("0::").map(str::to_string)));
    let dir = path.as_ref().map(|p| Path::new("/sys/fs/cgroup").join(p.trim_start_matches('/')));
    let has_kill = dir.as_ref().is_some_and(|d| d.join("cgroup.kill").exists());
    let writable = dir.as_ref().is_some_and(|d| nix::unistd::access(d.as_path(), nix::unistd::AccessFlags::W_OK).is_ok());
    CgroupProbe { path, has_kill, writable }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stat_fields_are_counted_after_the_last_parenthesis() {
        let text = "1234 (a b) (c)) S 1 1234 1200 0 -1 4194560 100 0 0 0 1 2 0 0 20 0 1 0 987654 1000 10";
        let s = parse_stat(text).unwrap();
        assert_eq!(s, Stat { pid: 1234, state: 'S', ppid: 1, pgid: 1234, sid: 1200, start: StartTime(987_654) });
        assert_eq!(parse_stat("garbage"), None);
        assert_eq!(parse_stat("12 (x) Z 1 2"), None, "too short");
    }

    #[test]
    fn the_effective_uid_is_read_from_status() {
        let text = "Name:\tx\nUmask:\t0022\nUid:\t1000\t1001\t1001\t1001\nGid:\t5\t5\t5\t5\n";
        assert_eq!(parse_status_uid(text), Some(1001));
        assert_eq!(parse_status_uid("Name: x\n"), None);
        assert_eq!(status_uid(std::process::id()), Some(nix::unistd::geteuid().as_raw()));
    }

    #[test]
    fn own_stat_and_table_agree() {
        let me = std::process::id();
        let mine = stat(me).unwrap().unwrap();
        assert_eq!(mine.pid, me);
        let table = process_table().unwrap();
        let row = table.entries.iter().find(|e| e.pid == me).expect("own row");
        assert_eq!(row.start, mine.start);
        assert_eq!(row.uid, nix::unistd::geteuid().as_raw());
        assert_eq!(stat(u32::MAX >> 1).unwrap(), None, "no such process");
    }
}
