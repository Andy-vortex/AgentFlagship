//! Parts shared by Linux and macOS (design `stage1-process-containment.md` 2.2, 2.3, 5, 6). Owned
//! by K1a (8.2).
//!
//! - [`Pinned`]: a child whose exit is observed with `waitid(… WEXITED | WNOWAIT)` and that is only
//!   reaped when containment is done. While it is pinned its pid, and its process group when it
//!   leads one, cannot be reused, so `kill`/`killpg` through it are safe (2.2 "钉住组长").
//! - [`Verified`]: a process whose identity (pid + start time) was checked before a signal; on Linux
//!   it holds a pidfd, on macOS the start time is compared again right before `kill` (2.3, 5).
//! - [`process_table`], [`read_token`], [`cwd_of`], [`dir_use`]: the process table and what can be
//!   read about another process.
//! - [`collect_members`]: the pure attribution rules of design 6 over a table; [`members`] runs them
//!   on the live table.
//!
//! Every function that sends a signal takes a [`Pinned`] or a [`Verified`], never a bare pid
//! (design 5, "结构性约束").

#![cfg(any(target_os = "linux", target_os = "macos"))]

pub mod control;

use std::collections::{HashMap, HashSet};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use nix::errno::Errno;
use nix::sys::signal::{self as nsig, Signal as NixSignal};
use nix::unistd::Pid as NixPid;

use crate::common::closing::{Closing, Row, Seen, Was, nobody_slipped};
use crate::common::lineage::{Kin, Kinship, NoKinship};
use crate::common::protocol::TreeSignal;
use crate::common::scan::{Attribution, TokenRead, kin_by_token};
use crate::common::stop::{LetGo, Reading};
use crate::common::{DirUse, HowFound, Identity, IdentityStrength, Member, Pid, StartTime, Stop, Token, same_process};

#[cfg(target_os = "linux")]
use crate::linux as sys;
#[cfg(target_os = "macos")]
use crate::macos as sys;

/// The signals containment sends on POSIX.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Signal {
    Term,
    Kill,
    Hup,
    Int,
    Stop,
    Cont,
}

impl Signal {
    fn nix(self) -> NixSignal {
        match self {
            Signal::Term => NixSignal::SIGTERM,
            Signal::Kill => NixSignal::SIGKILL,
            Signal::Hup => NixSignal::SIGHUP,
            Signal::Int => NixSignal::SIGINT,
            Signal::Stop => NixSignal::SIGSTOP,
            Signal::Cont => NixSignal::SIGCONT,
        }
    }

    /// The raw signal number.
    pub fn raw(self) -> i32 {
        self.nix() as i32
    }
}

/// The POSIX name of a signal number (e.g. `"SIGKILL"`), or its decimal number if unknown.
pub fn signal_name(signal: i32) -> String {
    NixSignal::try_from(signal).map(|s| s.as_str().to_string()).unwrap_or_else(|_| signal.to_string())
}

impl From<Stop> for Signal {
    fn from(stop: Stop) -> Self {
        match stop {
            Stop::Polite => Signal::Term,
            Stop::Forced => Signal::Kill,
        }
    }
}

impl From<TreeSignal> for Signal {
    fn from(signal: TreeSignal) -> Self {
        match signal {
            TreeSignal::Polite => Signal::Term,
            TreeSignal::Forced => Signal::Kill,
            TreeSignal::Pause => Signal::Stop,
            TreeSignal::Resume => Signal::Cont,
        }
    }
}

/// How a child ended: `code` when it exited, `signal` when a signal ended it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ExitInfo {
    pub code: Option<i32>,
    pub signal: Option<i32>,
}

impl ExitInfo {
    pub fn exited(code: i32) -> Self {
        Self { code: Some(code), signal: None }
    }

    pub fn signalled(signal: i32) -> Self {
        Self { code: None, signal: Some(signal) }
    }

    /// The shell convention: the exit code, or 128 + the signal number.
    pub fn conventional_code(&self) -> i32 {
        match (self.code, self.signal) {
            (Some(code), _) => code,
            (None, Some(sig)) => 128 + sig,
            (None, None) => 1,
        }
    }

    /// Decodes a `waitpid` status word.
    pub fn from_wait_status(status: i32) -> Self {
        if libc::WIFEXITED(status) {
            Self::exited(libc::WEXITSTATUS(status))
        } else if libc::WIFSIGNALED(status) {
            Self::signalled(libc::WTERMSIG(status))
        } else {
            Self { code: None, signal: None }
        }
    }
}

fn nix_pid(pid: Pid) -> io::Result<NixPid> {
    match i32::try_from(pid) {
        Ok(raw) if raw > 1 => Ok(NixPid::from_raw(raw)),
        _ => Err(io::Error::new(io::ErrorKind::InvalidInput, format!("pid {pid} cannot be signalled"))),
    }
}

/// This process's pid.
pub fn own_pid() -> Pid {
    std::process::id()
}

/// This process's effective user id (the whole crate uses effective uid consistently).
pub fn own_uid() -> u32 {
    nix::unistd::geteuid().as_raw()
}

/// `waitpid(pid, 0)` that retries on `EINTR`.
fn reap_blocking(pid: Pid) -> io::Result<ExitInfo> {
    let raw = i32::try_from(pid).map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))?;
    loop {
        let mut status = 0;
        // SAFETY: `status` is a valid, writable int that outlives the call; `waitpid` has no other
        // memory effects.
        let r = unsafe { libc::waitpid(raw, &mut status, 0) };
        if r == raw {
            return Ok(ExitInfo::from_wait_status(status));
        }
        let err = io::Error::last_os_error();
        if err.raw_os_error() != Some(libc::EINTR) {
            return Err(err);
        }
    }
}

/// `waitpid(pid, WNOHANG)`: `Ok(None)` while it still runs.
#[cfg(target_os = "linux")]
pub(crate) fn reap_now(pid: Pid) -> io::Result<Option<ExitInfo>> {
    let raw = i32::try_from(pid).map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))?;
    loop {
        let mut status = 0;
        // SAFETY: as in `reap_blocking`; WNOHANG only makes the call return at once.
        let r = unsafe { libc::waitpid(raw, &mut status, libc::WNOHANG) };
        if r == raw {
            return Ok(Some(ExitInfo::from_wait_status(status)));
        }
        if r == 0 {
            return Ok(None);
        }
        let err = io::Error::last_os_error();
        if err.raw_os_error() != Some(libc::EINTR) {
            return Err(err);
        }
    }
}

enum PinState {
    Pinned,
    Reaped(ExitInfo),
}

/// A child process of this process that stays unreaped until [`Pinned::reap`] (design 2.2 "钉住组长",
/// 2.3). Until then its pid (and its process group, if it leads one) names it and nothing else.
///
/// Whoever creates a `Pinned` must make sure nothing else reaps that child: do not call
/// `Child::wait`/`try_wait` on the std, tokio or portable-pty child value, and keep that value
/// until after [`Pinned::reap`] (std's `Child` never reaps on drop; tokio's queues the child for
/// reaping when it is dropped un-waited, so drop it only afterwards). If something else does reap
/// it, the waits here report `ECHILD` instead of an exit; the signals stay correct only as long as
/// the pin holds, which is why it must not be broken.
///
/// `Pinned` is `Sync`: one thread may block in [`Pinned::wait_exit`] while others send signals.
/// Signals after [`Pinned::reap`] are refused (they return `Ok(false)`), so a reused pid is never
/// hit through it.
pub struct Pinned {
    pid: Pid,
    leads_group: bool,
    state: Mutex<PinState>,
}

impl std::fmt::Debug for Pinned {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Pinned").field("pid", &self.pid).field("leads_group", &self.leads_group).finish()
    }
}

impl Pinned {
    /// Pins `pid`, which must be an unreaped child of this process (else `ECHILD`). Records
    /// whether it leads its own process group (`getpgid(pid) == pid`), which decides whether
    /// [`Pinned::signal_group`] may be used. Call it right after spawning, before anyone could
    /// reap the child. A child that already exited cannot be asked on macOS (`getpgid` of a
    /// zombie fails there) and counts as not leading a group; when the caller made the child a
    /// group leader itself, use [`Pinned::group_leader`].
    pub fn new(pid: Pid) -> io::Result<Self> {
        let target = nix_pid(pid)?;
        // Our unreaped child? `waitid` on anything else fails with ECHILD.
        sys::peek_exit(pid, false)?;
        let leads_group = nix::unistd::getpgid(Some(target)).is_ok_and(|g| g == target);
        Ok(Self { pid, leads_group, state: Mutex::new(PinState::Pinned) })
    }

    /// Pins `pid` like [`Pinned::new`], for a child the caller started as the leader of its own
    /// process group or session (`process_group(0)`, `setsid`, portable-pty's `setsid`): that is
    /// done before `spawn` returns, so the group id is the pid even if the child already exited.
    /// Refused (`InvalidInput`) when the child is still readable and leads no group.
    pub fn group_leader(pid: Pid) -> io::Result<Self> {
        let target = nix_pid(pid)?;
        sys::peek_exit(pid, false)?;
        match nix::unistd::getpgid(Some(target)) {
            Ok(group) if group != target => {
                Err(io::Error::new(io::ErrorKind::InvalidInput, format!("pid {pid} is in process group {group}, it leads none")))
            }
            _ => Ok(Self { pid, leads_group: true, state: Mutex::new(PinState::Pinned) }),
        }
    }

    pub fn pid(&self) -> Pid {
        self.pid
    }

    /// Whether the child led its own process group when it was pinned (the pgid is its pid).
    pub fn leads_group(&self) -> bool {
        self.leads_group
    }

    fn state(&self) -> std::sync::MutexGuard<'_, PinState> {
        self.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// The exit once it happened, without reaping; `None` while it runs.
    pub fn try_exit(&self) -> io::Result<Option<ExitInfo>> {
        if let PinState::Reaped(exit) = *self.state() {
            return Ok(Some(exit));
        }
        sys::peek_exit(self.pid, false)
    }

    /// Blocks until the child exits and returns how, without reaping (the pid stays pinned).
    pub fn wait_exit(&self) -> io::Result<ExitInfo> {
        loop {
            if let PinState::Reaped(exit) = *self.state() {
                return Ok(exit);
            }
            match sys::peek_exit(self.pid, true) {
                Ok(Some(exit)) => return Ok(exit),
                Ok(None) => continue,
                // Reaped by `reap` on another thread meanwhile.
                Err(e) if e.raw_os_error() == Some(libc::ECHILD) && matches!(*self.state(), PinState::Reaped(_)) => continue,
                Err(e) => return Err(e),
            }
        }
    }

    /// Whether [`Pinned::reap`] already ran.
    pub fn is_reaped(&self) -> bool {
        matches!(*self.state(), PinState::Reaped(_))
    }

    /// Signals the pinned child itself. `Ok(false)` once it has been reaped.
    pub fn signal(&self, signal: Signal) -> io::Result<bool> {
        let state = self.state();
        if matches!(*state, PinState::Reaped(_)) {
            return Ok(false);
        }
        match nsig::kill(nix_pid(self.pid)?, signal.nix()) {
            Ok(()) => Ok(true),
            Err(Errno::ESRCH) => Ok(false),
            Err(e) => Err(e.into()),
        }
    }

    /// Signals the process group the child leads (`killpg(pid)`), which is safe because the pinned
    /// pid keeps the group id from being reused. `Ok(false)` once reaped or when no member is left
    /// to signal; an error when the child does not lead a group.
    pub fn signal_group(&self, signal: Signal) -> io::Result<bool> {
        if !self.leads_group {
            return Err(io::Error::new(io::ErrorKind::Unsupported, "the pinned child does not lead a process group"));
        }
        let state = self.state();
        if matches!(*state, PinState::Reaped(_)) {
            return Ok(false);
        }
        match nsig::killpg(nix_pid(self.pid)?, signal.nix()) {
            Ok(()) => Ok(true),
            Err(Errno::ESRCH) => Ok(false),
            Err(e) => Err(e.into()),
        }
    }

    /// Releases the pin: waits for the exit if needed, then reaps the child. After this every signal
    /// through `self` is refused. Calling it again returns the same exit.
    pub fn reap(&self) -> io::Result<ExitInfo> {
        // Wait without holding the lock, so signals (for example a kill) can still go out.
        self.wait_exit()?;
        let mut state = self.state();
        if let PinState::Reaped(exit) = *state {
            return Ok(exit);
        }
        let exit = reap_blocking(self.pid)?;
        *state = PinState::Reaped(exit);
        Ok(exit)
    }
}

/// A process whose identity was checked right before use (design 5). Obtained from an
/// [`Identity`] (from a table scan or a shim's report) with [`Verified::open`].
///
/// - Linux: holds a pidfd opened before the start time was compared, so the pidfd names that very
///   process; signals go through `pidfd_send_signal` and can never reach a later process with the
///   same pid ([`IdentityStrength::Pidfd`]). Kernels without `pidfd_open` (before 5.3) fall back
///   to the macOS way.
/// - macOS: no pidfd. The start time is compared again immediately before each `kill`; the window
///   between the two calls cannot be closed ([`IdentityStrength::StartTime`], design 2.3).
#[derive(Debug)]
pub struct Verified {
    id: Identity,
    #[cfg(target_os = "linux")]
    pidfd: Option<crate::linux::Pidfd>,
}

impl Verified {
    /// `Ok(None)` when the process is gone or the pid now names a different process (start time
    /// changed). Errors are for checks that could not be made (for example another user's process
    /// whose start time is unreadable).
    pub fn open(id: &Identity) -> io::Result<Option<Verified>> {
        nix_pid(id.pid)?;
        #[cfg(target_os = "linux")]
        {
            let pidfd = match crate::linux::Pidfd::open(id.pid) {
                Ok(fd) => Some(fd),
                Err(e) if e.raw_os_error() == Some(libc::ESRCH) => return Ok(None),
                Err(e) if e.raw_os_error() == Some(libc::ENOSYS) => None,
                Err(e) => return Err(e),
            };
            if !same_process(id, sys::start_time(id.pid)?) {
                return Ok(None);
            }
            Ok(Some(Verified { id: *id, pidfd }))
        }
        #[cfg(target_os = "macos")]
        {
            if !same_process(id, sys::start_time(id.pid)?) {
                return Ok(None);
            }
            Ok(Some(Verified { id: *id }))
        }
    }

    pub fn identity(&self) -> Identity {
        self.id
    }

    pub fn strength(&self) -> IdentityStrength {
        #[cfg(target_os = "linux")]
        if self.pidfd.is_some() {
            return IdentityStrength::Pidfd;
        }
        IdentityStrength::StartTime
    }

    /// Sends `signal`. `Ok(false)` when the process is gone (or, without pidfd, its pid now names
    /// another process); `EPERM` is an error (another user's process).
    pub fn signal(&self, signal: Signal) -> io::Result<bool> {
        #[cfg(target_os = "linux")]
        if let Some(fd) = &self.pidfd {
            return match fd.send_signal(signal.raw()) {
                Ok(()) => Ok(true),
                Err(e) if e.raw_os_error() == Some(libc::ESRCH) => Ok(false),
                Err(e) => Err(e),
            };
        }
        if !same_process(&self.id, sys::start_time(self.id.pid)?) {
            return Ok(false);
        }
        match nsig::kill(nix_pid(self.id.pid)?, signal.nix()) {
            Ok(()) => Ok(true),
            Err(Errno::ESRCH) => Ok(false),
            Err(e) => Err(e.into()),
        }
    }
}

/// Signals every identity after checking it: `(signalled, failed)`; a process already gone counts
/// as neither.
pub fn signal_all(ids: &[Identity], signal: Signal) -> (u32, u32) {
    let (mut signalled, mut failed) = (0, 0);
    for id in ids {
        match Verified::open(id).and_then(|v| v.map(|v| v.signal(signal)).transpose()) {
            Ok(Some(true)) => signalled += 1,
            Ok(Some(false)) | Ok(None) => {}
            Err(_) => failed += 1,
        }
    }
    (signalled, failed)
}

/// `ids` (parents first) the other way round, as a tree is ended: once a process has gone, the system lets a stopped
/// process group that has nobody left to continue it run again (`SIGHUP`, `SIGCONT`). By then it has its `SIGKILL`.
pub fn children_first(mut ids: Vec<Identity>) -> Vec<Identity> {
    ids.reverse();
    ids
}

/// Ends every process that `claim` finds, children before their parents ([`children_first`]).
///
/// Not on macOS, like [`members`] and [`stop_members`]: there a scan without the evidence of descent misses what the
/// system withholds the environment of, so whoever has a [`crate::macos::Lineage`] has to pass it.
#[cfg(not(target_os = "macos"))]
pub fn kill_members(claim: &Claim) -> io::Result<()> {
    let table = process_table()?;
    let found = collect_claims(&table.entries, claim, read_token);
    kill_found(&table, &found);
    Ok(())
}

/// The last resort of whoever has lost the shim, and with it the record of descent: ends what is in the group or carries
/// the token. It says nothing about what is left, and on macOS it may miss members: the tree is not confirmed then.
pub fn kill_without_descent(claim: &Claim) -> io::Result<()> {
    let table = process_table()?;
    let found = collect_claims(&table.entries, claim, read_token);
    kill_found(&table, &found);
    Ok(())
}

/// `kill_members` with the evidence of descent that `lineage` has gathered ([`members_with`]).
#[cfg(target_os = "macos")]
pub fn kill_members_with(claim: &Claim, lineage: &crate::macos::Lineage) -> io::Result<()> {
    let table = process_table()?;
    let found = collect_claims_with(&table.entries, claim, read_token, &mut lineage.after_table());
    kill_found(&table, &found);
    Ok(())
}

fn kill_found(table: &ProcTable, found: &Claims) {
    let records: Vec<_> = table.entries.iter().map(ProcEntry::record).collect();
    let parents: HashMap<Pid, Pid> = records.iter().map(|r| (r.pid, r.ppid)).collect();
    let depth = |pid: Pid| std::iter::successors(Some(pid), |p| parents.get(p).copied().filter(|up| up != p)).take(records.len()).count();
    let mut ids: Vec<Identity> = found.members.iter().map(|m| m.id).collect();
    ids.sort_by_key(|id| depth(id.pid));
    signal_all(&children_first(ids), Signal::Kill);
}

/// Whether nothing of the process runs: the table shows the state of its first thread only, and the others stop on
/// their own (Linux).
///
/// Linux: one that was stopped while it starts another (`vfork`) waits inside the system for that one, which is stopped
/// itself. It is not shown as stopped, and does nothing before the other goes on.
pub(crate) fn stands(entry: &ProcEntry, table: &[ProcEntry]) -> bool {
    #[cfg(target_os = "linux")]
    {
        let for_child = table.iter().any(|child| child.ppid == entry.pid && child.stopped);
        (entry.stopped || for_child) && sys::every_thread_stopped(entry.pid, for_child)
    }
    #[cfg(target_os = "macos")]
    {
        let _ = table;
        entry.stopped
    }
}

/// Stops every process that `claim` finds until it is sent `SIGCONT` ([`crate::common::stop::stop_tree`]), for at most
/// [`crate::common::PAUSE_LIMIT`]. A process that could be a member and cannot be told is not passed over. Whoever is
/// signalled is added to `stopped`, also when it fails in the end.
#[cfg(not(target_os = "macos"))]
pub fn stop_members(claim: &Claim, stopped: &mut Vec<Identity>) -> Result<usize, String> {
    stop_within_limit(stopped, |until| {
        let table = process_table()?;
        let found = collect_claims(&table.entries, claim, read_token);
        // Nothing here proves that somebody is a stranger (the shim can), so anybody new keeps the reading open.
        Ok(standing(&table, found, stands, || nobody_new(table.seen(|_| Some(false)), |_| false, Some(until))))
    })
}

/// `stop_members` with the evidence of descent that `lineage` has gathered ([`members_with`]).
#[cfg(target_os = "macos")]
pub fn stop_members_with(claim: &Claim, lineage: &crate::macos::Lineage, stopped: &mut Vec<Identity>) -> Result<usize, String> {
    stop_within_limit(stopped, |until| {
        let table = process_table()?;
        let mut descent = lineage.after_table();
        let found = collect_claims_with(&table.entries, claim, read_token, &mut descent);
        let strangers = found.strangers.clone();
        Ok(standing(&table, found, stands, || closed_by_descent(&table, &strangers, claim, &mut descent, Some(until))))
    })
}

/// Only members are stopped; whoever cannot be attributed is not, and then the tree is not called stopped either.
fn standing(
    table: &ProcTable,
    found: Claims,
    stands: impl Fn(&ProcEntry, &[ProcEntry]) -> bool,
    closed: impl FnOnce() -> Closing,
) -> Reading {
    let stopped: HashSet<Pid> = table.entries.iter().filter(|e| stands(e, &table.entries)).map(|e| e.pid).collect();
    let members = found.members.iter().map(|m| (m.id, stopped.contains(&m.id.pid))).collect();
    Reading::new(members, table.unreadable == 0 && found.unattributed.is_empty(), closed)
}

/// [`nobody_slipped`] on the live system. No look is begun after `until`: whoever waits for the answer would give up.
pub(crate) fn nobody_new(seen: Seen, stranger: impl FnMut(&ProcEntry) -> bool, until: Option<std::time::Instant>) -> Closing {
    let again = || until.is_none_or(|until| std::time::Instant::now() < until);
    nobody_slipped(seen, sys::listed, sys::row, |e: &ProcEntry| e.start, stranger, again)
}

/// Whether nobody who may be a member turned up since `table` was read and before now: everybody who did carries the
/// token of another containment or is known to descend from somebody else. Take it when all in the table are judged;
/// `strangers` are those of them who were proven to be somebody else's. Of `claim` the group, the tokens and the user count;
/// `until` as in [`nobody_new`].
#[cfg(target_os = "macos")]
pub(crate) fn closed_by_descent(
    table: &ProcTable,
    strangers: &HashSet<Pid>,
    claim: &Claim,
    descent: &mut dyn Kinship,
    until: Option<std::time::Instant>,
) -> Closing {
    let stranger = |e: &ProcEntry| {
        let joined = claim.group.is_some_and(|g| e.pgid == g || e.sid == Some(g));
        let read = claim.uid.is_none_or(|u| u == e.uid).then(|| TokenRead::from_result(read_token(e.pid)));
        crate::common::scan::proven_stranger(joined, read, |t| claim.tokens.contains(t), || descent.kin(&e.identity()))
    };
    nobody_new(table.seen(|pid| Some(strangers.contains(&pid))), stranger, until)
}

/// Lets go whoever is a member `now` or was `stopped` as one ([`crate::common::stop::let_go`]).
pub fn let_go(now: &[Identity], stopped: &[Identity]) -> LetGo {
    let send = |id: &Identity| Verified::open(id).and_then(|v| v.map_or(Ok(false), |v| v.signal(Signal::Cont)));
    let table = std::cell::OnceCell::new();
    crate::common::stop::let_go(now, stopped, send, |id| {
        let table = table.get_or_init(|| process_table().ok()).as_ref()?;
        match table.entries.iter().find(|e| e.identity() == *id) {
            Some(e) => Some(stands(e, &table.entries)),
            // Gone, unless it is one of those that could not be read.
            None => (table.unreadable == 0).then_some(false),
        }
    })
}

/// Which of `ids` stand now.
pub fn standing_of(ids: &[Identity]) -> io::Result<Vec<Pid>> {
    let table = process_table()?;
    Ok(table.entries.iter().filter(|e| ids.contains(&e.identity()) && stands(e, &table.entries)).map(|e| e.pid).collect())
}

/// [`crate::common::stop::stop_tree`] with `SIGSTOP` and the clock; `stopped` as in `stop_members`. `read` is told when the
/// time is up: it may read the table once after that, and not look at everybody again.
pub(crate) fn stop_within_limit(
    stopped: &mut Vec<Identity>,
    mut read: impl FnMut(std::time::Instant) -> io::Result<Reading>,
) -> Result<usize, String> {
    let deadline = std::time::Instant::now() + crate::common::PAUSE_LIMIT;
    crate::common::stop::stop_tree(
        || read(deadline),
        |ids| {
            stopped.extend_from_slice(ids);
            signal_all(ids, Signal::Stop).1
        },
        |new| {
            if !new {
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            std::time::Instant::now() < deadline
        },
    )
}

/// One row of the process table.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ProcEntry {
    pub pid: Pid,
    pub ppid: Pid,
    pub pgid: Pid,
    /// Session id; `None` when it could not be read (macOS, another user's process).
    pub sid: Option<Pid>,
    /// Effective user id (Linux: owner of `/proc/<pid>`; macOS: `pbi_uid`/`pbsi_uid`).
    pub uid: u32,
    /// `StartTime(0)` when unknown (macOS, another user's process): such an entry can be reported
    /// but never passes [`Verified::open`].
    pub start: StartTime,
    /// Exited but not reaped yet.
    pub zombie: bool,
    /// Stopped by a signal (`SIGSTOP`), or by a debugger.
    pub stopped: bool,
}

impl ProcEntry {
    pub fn identity(&self) -> Identity {
        Identity::new(self.pid, self.start)
    }

    pub fn record(&self) -> crate::common::ProcessRecord {
        crate::common::ProcessRecord { pid: self.pid, ppid: self.ppid, start: (self.start != StartTime(0)).then_some(self.start) }
    }
}

/// A snapshot of the process table. `unreadable` counts processes that were listed but could not
/// be read (not those that exited meanwhile).
#[derive(Debug, Clone, Default)]
pub struct ProcTable {
    pub entries: Vec<ProcEntry>,
    pub unreadable: usize,
    /// Those that were listed and had exited when they were read (on macOS also whoever nobody has reaped).
    pub exited: Vec<Pid>,
}

impl ProcTable {
    /// For [`nobody_slipped`]. `stranger` says who is proven to be somebody else's; about whom it says `None` is looked at
    /// once more there.
    pub(crate) fn seen(&self, stranger: impl Fn(Pid) -> Option<bool>) -> Seen {
        let there = self.entries.iter().filter_map(|e| match stranger(e.pid) {
            _ if e.zombie => Some((e.pid, Was::Gone)),
            Some(true) => Some((e.pid, Was::Stranger(e.start))),
            Some(false) => Some((e.pid, Was::Judged(e.start))),
            None => None,
        });
        self.exited.iter().map(|&pid| (pid, Was::Gone)).chain(there).collect()
    }
}

impl Row<ProcEntry> {
    pub(crate) fn of(entry: ProcEntry) -> Self {
        if entry.zombie { Row::Zombie(entry) } else { Row::Runs(entry) }
    }
}

/// Reads the process table (Linux `/proc/<pid>/stat`; macOS libproc).
pub fn process_table() -> io::Result<ProcTable> {
    let mut table = ProcTable::default();
    for pid in sys::listed()? {
        match sys::row(pid) {
            Row::Runs(entry) | Row::Zombie(entry) => table.entries.push(entry),
            Row::Exited => table.exited.push(pid),
            Row::Unreadable => table.unreadable += 1,
        }
    }
    Ok(table)
}

/// The start time of `pid` now; `Ok(None)` when no such process exists.
pub fn start_time(pid: Pid) -> io::Result<Option<StartTime>> {
    sys::start_time(pid)
}

/// The identity of `pid` now; `Ok(None)` when no such process exists.
pub fn identity_of(pid: Pid) -> io::Result<Option<Identity>> {
    Ok(sys::start_time(pid)?.map(|start| Identity::new(pid, start)))
}

/// The containment token in `pid`'s environment, if any (Linux `/proc/<pid>/environ`; macOS
/// `KERN_PROCARGS2`). Another user's process is an error (`EACCES`/`EPERM`/`EINVAL`), and so is an
/// environment macOS leaves out of its answer (its own programs, with System Integrity Protection
/// on): `Ok(None)` means that an environment was read and holds no token.
pub fn read_token(pid: Pid) -> io::Result<Option<Token>> {
    sys::token(pid)
}

/// The current directory of `pid`, as the system reports it (symbolic links resolved).
pub fn cwd_of(pid: Pid) -> io::Result<PathBuf> {
    sys::cwd(pid)
}

/// Live processes whose current directory is `dir` or inside it (design 2.2 "外人的发现方法", 2.3,
/// TS `process-probe.ts`). `dir` is resolved first, since the system reports real paths. Processes
/// whose directory cannot be read (another user's) are left out.
pub fn processes_inside(dir: &Path) -> io::Result<Vec<Identity>> {
    let real = std::fs::canonicalize(dir)?;
    let table = process_table()?;
    let mut out = Vec::new();
    for entry in table.entries.iter().filter(|e| !e.zombie) {
        if let Ok(cwd) = sys::cwd(entry.pid)
            && cwd.starts_with(&real)
        {
            out.push(entry.identity());
        }
    }
    Ok(out)
}

/// Whether any process has its current directory in `dir` (design 3.4 occupancy check).
pub fn dir_use(dir: &Path) -> io::Result<DirUse> {
    // Only what is not there is missing: a folder that cannot be looked at is an error, and the caller keeps it.
    match std::fs::metadata(dir) {
        Ok(_) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(DirUse::Missing(dir.to_path_buf())),
        Err(e) => return Err(e),
    }
    let inside = processes_inside(dir)?;
    if inside.is_empty() { Ok(DirUse::Idle) } else { Ok(DirUse::InUse { pids: inside.iter().map(|i| i.pid).collect() }) }
}

/// What makes a process a member of one executor (design 6, "我方").
#[derive(Debug, Clone, Default)]
pub struct Claim {
    /// Descendants of this live process count ([`HowFound::Subtree`]): the Linux shim, or a live
    /// macOS leader.
    pub subtree: Option<Pid>,
    /// The pid of a **pinned** leader: processes whose pgid or sid equals it count
    /// ([`HowFound::ProcessGroup`], [`HowFound::Session`]). Pass it only while the leader is pinned
    /// (2.2, 6 rule 3).
    pub group: Option<Pid>,
    /// Processes adopted by this pid (the kernel, as subreaper) are never claimed by pgid or sid,
    /// only by token (2.2 rule 2, 6). The pinned leader itself (`group`) is exempt: it is the
    /// kernel's own child.
    pub adopted_by: Option<Pid>,
    /// Environment tokens that make a process a member ([`HowFound::Token`]) ...
    pub tokens: Vec<Token>,
    /// ... when it started no earlier than this (6 rule 4: not before the attempt).
    pub not_before: Option<StartTime>,
    /// Only processes of this user are read for tokens (another user's environment is unreadable).
    pub uid: Option<u32>,
    /// Never members (the kernel itself, for example).
    pub skip: Vec<Pid>,
}

/// Applies `claim` to `entries` (pure: `token_of` reads a process's token). Zombies are not live
/// members. Each process is reported once, with the first rule that matched in the order subtree,
/// process group, session, token. `token_of` is only asked about processes not claimed otherwise
/// and that pass the user and start-time filters.
#[cfg(test)]
fn collect_members(entries: &[ProcEntry], claim: &Claim, mut token_of: impl FnMut(Pid) -> Option<Token>) -> Vec<Member> {
    collect_claims(entries, claim, |pid| Ok(token_of(pid))).members
}

/// The result of [`collect_claims`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Claims {
    pub members: Vec<Member>,
    /// Processes that passed every filter of the token rule (this user, not older than the
    /// attempt, and on Linux adopted by the kernel when `adopted_by` is set) but whose environment
    /// could not be read — typically a process that made itself non-dumpable
    /// (`PR_SET_DUMPABLE 0`) — or, where descent is recorded (macOS), processes without a token,
    /// readable or not, of unknown descent ([`Kin::Unknown`]). They cannot be attributed, so they are never signalled; while any is
    /// alive the tree is **not** confirmed dead (H3).
    pub unattributed: Vec<Identity>,
    /// Those of the others who are proven to be somebody else's ([`crate::common::scan::proven_stranger`]), or are older than
    /// the attempt.
    pub strangers: HashSet<Pid>,
}

/// Applies `claim` without evidence of descent. Reports also the processes whose token could not be read
/// (`token_of` returns an error for them) and adopted processes of another user.
fn collect_claims(entries: &[ProcEntry], claim: &Claim, token_of: impl FnMut(Pid) -> io::Result<Option<Token>>) -> Claims {
    collect_claims_with(entries, claim, token_of, &mut NoKinship)
}

/// [`collect_claims`] with evidence of descent for the processes without our token ([`crate::common::scan::whose`]). A member found by it is reported as [`HowFound::Subtree`].
pub fn collect_claims_with(
    entries: &[ProcEntry],
    claim: &Claim,
    mut token_of: impl FnMut(Pid) -> io::Result<Option<Token>>,
    kinship: &mut dyn Kinship,
) -> Claims {
    let records: Vec<_> = entries.iter().map(ProcEntry::record).collect();
    let subtree: HashSet<Pid> = match claim.subtree {
        Some(root) => crate::common::descendants(root, &records).iter().map(|r| r.pid).collect(),
        None => HashSet::new(),
    };
    let mut out = Claims::default();
    let mut claimed: HashSet<Pid> = HashSet::new();
    let ours = |t: &Token| claim.tokens.contains(t);
    // Members by evidence read after the table, without a start time that ties it to the row. They
    // are reported and never signalled; that must hold for the children listed under their pid too.
    let mut loose: HashSet<Pid> = HashSet::new();
    // Decided last, so that descent can build on everything group, session and tokens say.
    let mut open: Vec<(&ProcEntry, Option<TokenRead>)> = Vec::new();
    for e in entries {
        if e.zombie || claim.skip.contains(&e.pid) {
            continue;
        }
        // The leader itself is the kernel's own child, not an adopted one.
        let adopted = claim.adopted_by.is_some_and(|k| e.ppid == k) && claim.group != Some(e.pid);
        let how = if subtree.contains(&e.pid) {
            Some(HowFound::Subtree)
        } else if !adopted && claim.group.is_some_and(|g| e.pgid == g) {
            Some(HowFound::ProcessGroup)
        } else if !adopted && claim.group.is_some_and(|g| e.sid == Some(g)) {
            Some(HowFound::Session)
        } else if adopted
            && claim.uid.is_some_and(|u| u != e.uid)
            && claim.not_before.is_none_or(|t| e.start == StartTime(0) || e.start >= t)
        {
            out.unattributed.push(e.identity());
            None
        } else if !claim.tokens.is_empty()
            && claim.uid.is_none_or(|u| u == e.uid)
            && claim.not_before.is_none_or(|t| e.start == StartTime(0) || e.start >= t)
        {
            let read = TokenRead::from_result(token_of(e.pid));
            if let Some(kin) = kin_by_token(read, ours) {
                kinship.learn(&e.identity(), kin);
            }
            if matches!(&read, TokenRead::Token(t) if ours(t)) {
                Some(HowFound::Token)
            } else {
                open.push((e, Some(read)));
                None
            }
        } else {
            if claim.uid.is_some_and(|u| u != e.uid) {
                open.push((e, None));
            } else if claim.not_before.is_some_and(|t| e.start != StartTime(0) && e.start < t) {
                out.strangers.insert(e.pid);
            }
            None
        };
        if let Some(how_found) = how {
            claimed.insert(e.pid);
            if how_found != HowFound::Token {
                kinship.learn(&e.identity(), Kin::Ours);
            } else if e.start == StartTime(0) {
                loose.insert(e.pid);
            }
            out.members.push(Member { id: e.identity(), how_found });
        }
    }
    for (e, read) in open {
        let id = e.identity();
        let (whose, proven) = crate::common::scan::whose(read, ours, || kinship.kin(&id));
        if proven {
            out.strangers.insert(e.pid);
        }
        match whose {
            Attribution::Ours => {
                claimed.insert(e.pid);
                if e.start == StartTime(0) {
                    loose.insert(e.pid);
                }
                out.members.push(Member { id, how_found: HowFound::Subtree });
            }
            Attribution::NotOurs => {}
            Attribution::Unknown => {
                if claim.adopted_by.is_none_or(|k| e.ppid == k) {
                    out.unattributed.push(id);
                }
            }
        }
    }
    // Any live non-zombie descendant of an already-claimed member is also a member (for example,
    // a child spawned by `sudo` in a new session/pty while `sudo` itself stays in our process
    // group on macOS).
    if !claimed.is_empty() {
        let roots: Vec<Pid> = out.members.iter().map(|m| m.id.pid).filter(|pid| !loose.contains(pid)).collect();
        let derived: HashSet<Pid> = crate::common::descendants_of_any(&roots, &records).iter().map(|r| r.pid).collect();
        if !derived.is_empty() {
            for e in entries {
                if !e.zombie && !claim.skip.contains(&e.pid) && derived.contains(&e.pid) && claimed.insert(e.pid) {
                    out.members.push(Member { id: e.identity(), how_found: HowFound::Subtree });
                }
            }
            out.unattributed.retain(|id| !claimed.contains(&id.pid));
            out.strangers.retain(|pid| !claimed.contains(pid));
        }
    }
    out
}

/// [`collect_claims`] on the live process table. The flag is false when an empty list does not prove
/// the tree is gone (design 3.2 c): part of the table could not be read, or, without a subreaper
/// (macOS, `adopted_by` not set), there is a process that cannot be attributed. With one, an
/// unattributed process is any the kernel adopted, whichever attempt it came from; [`sweep`] reports
/// those for the attempt that lost its shim.
#[cfg(not(target_os = "macos"))]
pub fn members(claim: &Claim) -> io::Result<(Vec<Member>, bool)> {
    let table = process_table()?;
    Ok(judge_claims(&table, claim, collect_claims(&table.entries, claim, read_token)))
}

/// `members` with the evidence of descent that `lineage` has gathered since before the leader
/// started. An empty list is not complete either when somebody turned up meanwhile who may be a member.
#[cfg(target_os = "macos")]
pub fn members_with(claim: &Claim, lineage: &crate::macos::Lineage) -> io::Result<(Vec<Member>, bool)> {
    let table = process_table()?;
    let mut descent = lineage.after_table();
    let found = collect_claims_with(&table.entries, claim, read_token, &mut descent);
    let strangers = found.strangers.clone();
    let (members, complete) = judge_claims(&table, claim, found);
    // Of a list that names somebody it says nothing new: the tree is not gone.
    let closed = !complete || !members.is_empty() || closed_by_descent(&table, &strangers, claim, &mut descent, None) == Closing::Closed;
    Ok((members, complete && closed))
}

/// The live processes below `root` while it runs. Parents alone say so: no environment is read, and nobody else is judged.
pub fn live_descendants(root: Pid) -> io::Result<Vec<Identity>> {
    let claim = Claim { subtree: Some(root), skip: vec![own_pid()], ..Claim::default() };
    let found = collect_claims(&process_table()?.entries, &claim, read_token);
    Ok(found.members.iter().map(|m| m.id).collect())
}

fn judge_claims(table: &ProcTable, claim: &Claim, found: Claims) -> (Vec<Member>, bool) {
    let attributed = claim.adopted_by.is_some() || found.unattributed.is_empty();
    (found.members, table.unreadable == 0 && attributed)
}

/// What [`sweep`] did and found.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Sweep {
    /// The pinned leader's process group was signalled.
    pub group_killed: bool,
    /// Members killed (after an identity check) during the sweep.
    pub killed: u32,
    /// Members still alive at the end (with how they were found).
    pub remaining: Vec<Member>,
    /// Candidates whose environment was unreadable: reported, never signalled ([`Claims`]).
    pub unattributed: Vec<Identity>,
    /// The whole process table was readable at the end.
    pub complete: bool,
}

impl Sweep {
    /// Confirmed dead: nothing left, nothing unattributable, the table read whole.
    pub fn confirmed(&self) -> bool {
        self.remaining.is_empty() && self.unattributed.is_empty() && self.complete
    }
}

/// The kernel's own clean-up when a shim (or a directly started leader) is gone without a `bye`
/// (H3 mitigation): kills the pinned leader's process group, kills every member `claim` finds
/// (token included) after an identity check, waits up to `settle` for them to disappear, and
/// reports what is left. Unattributable candidates are only reported. The caller treats anything
/// but [`Sweep::confirmed`] as "not confirmed dead".
#[cfg(not(target_os = "macos"))]
pub fn sweep(leader: Option<&Pinned>, claim: &Claim, settle: std::time::Duration) -> io::Result<Sweep> {
    sweep_with(leader, claim, settle, process_table, read_token)
}

#[cfg(any(not(target_os = "macos"), test))]
fn sweep_with(
    leader: Option<&Pinned>,
    claim: &Claim,
    settle: std::time::Duration,
    mut read_table: impl FnMut() -> io::Result<ProcTable>,
    mut token_of: impl FnMut(Pid) -> io::Result<Option<Token>>,
) -> io::Result<Sweep> {
    let mut out = Sweep::default();
    if let Some(leader) = leader
        && leader.leads_group()
    {
        out.group_killed = leader.signal_group(Signal::Kill).unwrap_or(false);
    }
    let deadline = std::time::Instant::now() + settle;
    loop {
        let table = read_table()?;
        let found = collect_claims(&table.entries, claim, &mut token_of);
        out.complete = table.unreadable == 0;
        out.unattributed = found.unattributed;
        if (found.members.is_empty() && out.unattributed.is_empty() && out.complete) || std::time::Instant::now() >= deadline {
            out.remaining = found.members;
            return Ok(out);
        }
        if !found.members.is_empty() {
            let ids: Vec<Identity> = found.members.iter().map(|m| m.id).collect();
            let (signalled, _) = signal_all(&ids, Signal::Kill);
            out.killed += signalled;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(pid: Pid, ppid: Pid, pgid: Pid, sid: Pid, start: u64) -> ProcEntry {
        ProcEntry { pid, ppid, pgid, sid: Some(sid), uid: 1000, start: StartTime(start), zombie: false, stopped: false }
    }

    #[test]
    fn members_are_claimed_by_subtree_group_session_and_token_in_that_order() {
        let kernel = 100;
        let token = Token::generate().unwrap();
        let entries = [
            entry(kernel, 1, kernel, kernel, 1),
            entry(200, kernel, 200, 200, 10), // pinned leader (a zombie in practice)
            entry(201, 200, 200, 200, 11),    // same group, child of the leader
            entry(202, 1, 200, 200, 12),      // same group, re-parented to init
            entry(203, 1, 203, 200, 13),      // own group, same session
            entry(204, kernel, 200, 200, 14), // same group but adopted by the kernel
            entry(205, 1, 205, 205, 15),      // setsid, carries the token
            entry(206, 1, 206, 206, 5),       // carries the token but started too early
            entry(207, 1, 207, 207, 16),      // stranger
            ProcEntry { zombie: true, ..entry(208, 200, 200, 200, 17) },
        ];
        let claim = Claim {
            subtree: None,
            group: Some(200),
            adopted_by: Some(kernel),
            tokens: vec![token],
            not_before: Some(StartTime(10)),
            uid: Some(1000),
            skip: vec![kernel],
        };
        let mut asked = Vec::new();
        let found = collect_members(&entries, &claim, |pid| {
            asked.push(pid);
            [204, 205, 206].contains(&pid).then_some(token)
        });
        let got: Vec<(Pid, HowFound)> = found.iter().map(|m| (m.id.pid, m.how_found)).collect();
        assert_eq!(
            got,
            [
                (200, HowFound::ProcessGroup),
                (201, HowFound::ProcessGroup),
                (202, HowFound::ProcessGroup),
                (203, HowFound::Session),
                (204, HowFound::Token),
                (205, HowFound::Token)
            ]
        );
        assert!(!asked.contains(&206), "a process older than the attempt is not even read");
        assert!(!asked.contains(&201), "already claimed by group");
    }

    #[test]
    fn the_subtree_rule_wins_and_other_users_are_not_read_for_tokens() {
        let token = Token::generate().unwrap();
        let mut other_user = entry(303, 1, 303, 303, 30);
        other_user.uid = 0;
        let entries = [entry(300, 1, 300, 300, 20), entry(301, 300, 301, 301, 21), entry(302, 301, 302, 302, 22), other_user];
        let claim = Claim { subtree: Some(300), tokens: vec![token], uid: Some(1000), ..Claim::default() };
        let found = collect_members(&entries, &claim, |pid| {
            assert_ne!(pid, 303, "another user's environment is not read");
            Some(token)
        });
        let got: Vec<(Pid, HowFound)> = found.iter().map(|m| (m.id.pid, m.how_found)).collect();
        assert_eq!(got, [(300, HowFound::Token), (301, HowFound::Subtree), (302, HowFound::Subtree)]);
    }

    #[test]
    fn an_adopted_process_with_an_unreadable_environment_is_unattributed_and_never_a_member() {
        let kernel = 100;
        let token = Token::generate().unwrap();
        let entries = [
            entry(400, kernel, 400, 400, 50), // adopted, unreadable (non-dumpable): unattributed
            entry(401, kernel, 401, 401, 51), // adopted, readable, our token: member
            entry(402, 7, 402, 402, 52),      // not adopted, unreadable: someone else's, ignored
            entry(403, kernel, 403, 403, 5),  // adopted, unreadable, older than the attempt: ignored
        ];
        let claim =
            Claim { adopted_by: Some(kernel), tokens: vec![token], not_before: Some(StartTime(10)), uid: Some(1000), ..Claim::default() };
        let found = collect_claims(&entries, &claim, |pid| match pid {
            401 => Ok(Some(token)),
            _ => Err(io::Error::from(io::ErrorKind::PermissionDenied)),
        });
        assert_eq!(found.members.iter().map(|m| m.id.pid).collect::<Vec<_>>(), [401]);
        assert_eq!(found.unattributed.iter().map(|i| i.pid).collect::<Vec<_>>(), [400]);
        let sweep = Sweep { unattributed: found.unattributed, complete: true, ..Sweep::default() };
        assert!(!sweep.confirmed(), "an unattributable candidate keeps the tree unconfirmed");
        assert!(Sweep { complete: true, ..Sweep::default() }.confirmed());
    }

    #[test]
    fn a_process_nothing_is_known_about_keeps_a_direct_start_unconfirmed() {
        #[derive(Default)]
        struct Descent(Vec<(Pid, Kin)>);
        impl Kinship for Descent {
            fn learn(&mut self, id: &Identity, kin: Kin) {
                self.0.push((id.pid, kin));
            }
            fn kin(&mut self, id: &Identity) -> Kin {
                match id.pid {
                    410 | 413 | 415 => Kin::Ours,
                    411 => Kin::Stranger,
                    _ => Kin::Unknown,
                }
            }
        }
        let (token, other) = (Token::generate().unwrap(), Token::generate().unwrap());
        let table = ProcTable {
            entries: vec![
                entry(409, 1, 300, 300, 49),                         // in the leader's group
                entry(410, 1, 410, 410, 50),                         // a descendant
                entry(411, 1, 411, 411, 51),                         // someone else's
                entry(412, 1, 412, 412, 52),                         // nobody knows
                ProcEntry { uid: 0, ..entry(413, 1, 413, 413, 53) }, // a descendant, now root
                ProcEntry { uid: 0, ..entry(414, 1, 414, 414, 54) }, // any daemon
                entry(415, 1, 415, 415, 55),                         // a descendant with another token
                entry(416, 1, 416, 416, 56),                         // another worker's
            ],
            ..ProcTable::default()
        };
        let claim = Claim { group: Some(300), tokens: vec![token], not_before: Some(StartTime(10)), uid: Some(1000), ..Claim::default() };
        // Who had exited when asked for, and another user's process of which nothing is known, are not proven to be anybody's.
        struct Says;
        impl Kinship for Says {
            fn learn(&mut self, _: &Identity, _: Kin) {}
            fn kin(&mut self, id: &Identity) -> Kin {
                if id.pid == 422 { Kin::Stranger } else { Kin::Unknown }
            }
        }
        let others = [
            entry(420, 1, 420, 420, 60),
            ProcEntry { uid: 0, ..entry(421, 1, 421, 421, 60) },
            ProcEntry { uid: 0, ..entry(422, 1, 422, 422, 60) },
            entry(423, 1, 423, 423, 9), // older than the attempt
        ];
        let exited = |_| Err(io::Error::from_raw_os_error(libc::ESRCH));
        assert_eq!(collect_claims_with(&others, &claim, exited, &mut Says).strangers, HashSet::from([422, 423]));
        // Withheld, and read but without a token: the same.
        for withheld in [true, false] {
            let read = |pid| match pid {
                415 | 416 => Ok(Some(other)),
                _ if withheld => Err(io::Error::from(io::ErrorKind::PermissionDenied)),
                _ => Ok(None),
            };
            let mut descent = Descent::default();
            let found = collect_claims_with(&table.entries, &claim, read, &mut descent);
            assert_eq!(descent.0, [(409, Kin::Ours), (415, Kin::Stranger), (416, Kin::Stranger)]);
            assert_eq!(found.unattributed.iter().map(|i| i.pid).collect::<Vec<_>>(), [412]);
            let (members, complete) = judge_claims(&table, &claim, found);
            assert_eq!(members.iter().map(|m| m.id.pid).collect::<Vec<_>>(), [409, 410, 413, 415]);
            assert!(!complete, "no token is not proof that it is someone else's (withheld: {withheld})");
        }
    }

    /// The same for a terminal: what a pause stops and a resume lets go on.
    #[test]
    fn a_descendant_without_a_token_is_stopped_with_the_others_and_one_nobody_knows_is_not() {
        struct Descent;
        impl Kinship for Descent {
            fn learn(&mut self, _: &Identity, _: Kin) {}
            fn kin(&mut self, id: &Identity) -> Kin {
                match id.pid {
                    410 => Kin::Ours,
                    411 => Kin::Stranger,
                    _ => Kin::Unknown,
                }
            }
        }
        let known = vec![
            ProcEntry { stopped: true, ..entry(300, 1, 300, 300, 49) }, // the leader, stopped with its group
            entry(410, 1, 410, 410, 50),                                // a descendant
            entry(411, 1, 411, 411, 51),                                // someone else's
        ];
        let unknown = [known.clone(), vec![entry(412, 1, 412, 412, 52)]].concat();
        let claim = Claim {
            group: Some(300),
            tokens: vec![Token::generate().unwrap()],
            not_before: Some(StartTime(10)),
            uid: Some(1000),
            ..Claim::default()
        };
        for (entries, complete) in [(known, true), (unknown, false)] {
            let table = ProcTable { entries, ..ProcTable::default() };
            let withheld = |_| Err(io::Error::from(io::ErrorKind::PermissionDenied));
            let found = collect_claims_with(&table.entries, &claim, withheld, &mut Descent);
            let reading = standing(&table, found, |e, _| e.stopped, || Closing::Closed);
            assert_eq!(reading.members.iter().map(|(id, stands)| (id.pid, *stands)).collect::<Vec<_>>(), [(300, true), (410, false)]);
            assert_eq!(reading.complete, complete);
        }
    }

    #[test]
    fn a_process_without_a_start_time_is_judged_but_places_nobody() {
        struct Descent;
        impl Kinship for Descent {
            fn learn(&mut self, _: &Identity, _: Kin) {}
            fn kin(&mut self, id: &Identity) -> Kin {
                if id.pid == 500 { Kin::Ours } else { Kin::Unknown }
            }
        }
        let entries = [
            entry(500, 1, 500, 500, 0),    // a descendant, says a look at the pid after the table
            entry(501, 500, 501, 501, 60), // child of whoever had the pid in the table
            entry(502, 1, 502, 502, 0),    // nobody knows
        ];
        let claim =
            Claim { tokens: vec![Token::generate().unwrap()], not_before: Some(StartTime(10)), uid: Some(1000), ..Claim::default() };
        let found = collect_claims_with(&entries, &claim, |_| Ok(None), &mut Descent);
        assert_eq!(found.members.iter().map(|m| m.id.pid).collect::<Vec<_>>(), [500]);
        assert_eq!(found.unattributed.iter().map(|i| i.pid).collect::<Vec<_>>(), [501, 502]);
    }

    /// Its token is read after the table, by the pid alone: it may be that of a later process than the row.
    #[test]
    fn a_process_with_our_token_and_no_start_time_is_a_member_but_places_nobody() {
        let (token, other) = (Token::generate().unwrap(), Token::generate().unwrap());
        let claim = Claim { tokens: vec![token], not_before: Some(StartTime(10)), uid: Some(1000), ..Claim::default() };
        for (start, members) in [(0, &[500][..]), (50, &[500, 501][..])] {
            let entries = [
                entry(500, 1, 500, 500, start),
                entry(501, 500, 501, 501, 60), // child of whoever had the pid in the table; another worker's
            ];
            let found = collect_claims(&entries, &claim, |pid| Ok(Some(if pid == 500 { token } else { other })));
            assert_eq!(found.members.iter().map(|m| m.id.pid).collect::<Vec<_>>(), members, "started at {start}");
            assert_eq!(found.members[0].how_found, HowFound::Token);
            assert!(found.unattributed.is_empty());
        }
    }

    #[test]
    fn gone_candidates_are_not_unattributed_and_sweep_retries_transient_unattributed() {
        let kernel = 100;
        let token = Token::generate().unwrap();
        let entries = [
            entry(500, kernel, 500, 500, 50), // exited before environ was read (NotFound)
            entry(501, kernel, 501, 501, 51), // exited before environ was read (ESRCH)
            entry(502, kernel, 502, 502, 52), // genuinely unreadable (PermissionDenied)
        ];
        let claim =
            Claim { adopted_by: Some(kernel), tokens: vec![token], not_before: Some(StartTime(10)), uid: Some(1000), ..Claim::default() };
        let found = collect_claims(&entries, &claim, |pid| match pid {
            500 => Err(io::Error::from(io::ErrorKind::NotFound)),
            501 => Err(io::Error::from_raw_os_error(libc::ESRCH)),
            _ => Err(io::Error::from(io::ErrorKind::PermissionDenied)),
        });
        assert!(found.members.is_empty());
        assert_eq!(found.unattributed.iter().map(|i| i.pid).collect::<Vec<_>>(), [502]);

        let mut scan = 0u32;
        let swept = sweep_with(
            None,
            &claim,
            std::time::Duration::from_secs(1),
            || {
                scan += 1;
                if scan == 1 {
                    Ok(ProcTable { entries: vec![entry(502, kernel, 502, 502, 52)], ..ProcTable::default() })
                } else {
                    Ok(ProcTable::default())
                }
            },
            |_| Err(io::Error::from(io::ErrorKind::PermissionDenied)),
        )
        .unwrap();
        assert_eq!(scan, 2);
        assert!(swept.confirmed(), "sweep retried after the transient unattributed disappeared: {swept:?}");
    }

    #[test]
    fn an_adopted_process_of_another_user_is_unattributed_and_never_a_member() {
        let kernel = 100;
        let token = Token::generate().unwrap();
        let other_adopted = ProcEntry { uid: 0, ..entry(600, kernel, 600, 600, 50) };
        let other_old = ProcEntry { uid: 0, ..entry(601, kernel, 601, 601, 5) };
        let other_unrelated = ProcEntry { uid: 0, ..entry(602, 1, 602, 602, 50) };
        let other_leader = ProcEntry { uid: 0, ..entry(200, kernel, 200, 200, 50) };
        let entries = [other_adopted, other_old, other_unrelated, other_leader];
        let claim = Claim {
            group: Some(200),
            adopted_by: Some(kernel),
            tokens: vec![token],
            not_before: Some(StartTime(10)),
            uid: Some(1000),
            ..Claim::default()
        };
        let found = collect_claims(&entries, &claim, |pid| {
            panic!("another user's environment must not be read (pid {pid})");
        });
        assert_eq!(found.members.iter().map(|m| m.id.pid).collect::<Vec<_>>(), [200]);
        assert_eq!(found.unattributed.iter().map(|i| i.pid).collect::<Vec<_>>(), [600]);
    }

    #[test]
    fn exit_info_follows_the_shell_convention() {
        assert_eq!(ExitInfo::exited(3).conventional_code(), 3);
        assert_eq!(ExitInfo::signalled(9).conventional_code(), 137);
        assert_eq!(Signal::from(Stop::Forced), Signal::Kill);
        assert_eq!(Signal::from(TreeSignal::Pause), Signal::Stop);
        assert_eq!(Signal::Kill.raw(), libc::SIGKILL);
    }

    #[test]
    fn descendants_of_group_claimed_root_process_are_also_claimed() {
        // Models macOS shortinfo rows (start == 0, uid == 0): worker leader 200 exited (zombie),
        // sudo (700) stayed in pgid 200 and was reparented to init (1), and sudo's child node (701)
        // entered its own session (e.g. sudo use_pty) with ppid 700.
        let token = Token::generate().unwrap();
        let entries = [
            ProcEntry { zombie: true, ..entry(200, 100, 200, 200, 10) },
            ProcEntry { pid: 700, ppid: 1, pgid: 200, sid: Some(200), uid: 0, start: StartTime(0), zombie: false, stopped: false },
            ProcEntry { pid: 701, ppid: 700, pgid: 701, sid: Some(701), uid: 0, start: StartTime(0), zombie: false, stopped: false },
            ProcEntry { pid: 702, ppid: 701, pgid: 701, sid: Some(701), uid: 0, start: StartTime(0), zombie: true, stopped: false },
            ProcEntry { pid: 800, ppid: 1, pgid: 800, sid: Some(800), uid: 0, start: StartTime(0), zombie: false, stopped: false },
        ];
        let claim = Claim {
            subtree: None,
            group: Some(200),
            adopted_by: None,
            tokens: vec![token],
            not_before: Some(StartTime(10)),
            uid: Some(501),
            skip: vec![100],
        };
        let found = collect_claims(&entries, &claim, |pid| {
            panic!("root process environment must not be read (pid {pid})");
        });
        let got: Vec<(Pid, HowFound)> = found.members.iter().map(|m| (m.id.pid, m.how_found)).collect();
        assert_eq!(got, [(700, HowFound::ProcessGroup), (701, HowFound::Subtree)]);
        assert!(found.unattributed.is_empty());
    }
}
