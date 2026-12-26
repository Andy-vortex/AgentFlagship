//! Records who descends from a containment's root while the processes are alive (CT1), so that a
//! descendant can still be told from the user's own programs after it left the session, its parent
//! died and System Integrity Protection keeps its environment, and with it the token, from us. The
//! rules are in [`crate::common::lineage`]; this module reads the numbers they work on.
//!
//! - `proc_pidinfo(PROC_PIDUNIQIDENTIFIERINFO)` and `PROC_PIDCOALITIONINFO` give them for every
//!   process, whoever owns it and whatever it is, without privileges. Both are declared in Apple's
//!   private header `sys/proc_info_private.h` only. When a call fails with anything but "no such
//!   process", nothing is known, which means "not confirmed", never "ours" or "gone".
//! - A kqueue reports every `fork` and `exec` of the processes in the root's coalition (macOS has no
//!   `NOTE_TRACK`, so each new process is added when its parent's `NOTE_FORK` arrives). Following
//!   the processes that are not ours just as closely is what lets their orphans be recognised as
//!   not ours.
//! - A pass over the whole process list every [`PASS_EVERY`], and before every scan, finds the rest
//!   and forgets the dead.
//!
//! What this misses is a process that forks and is reaped before the event is handled and that was
//! never in a list either, or that was only seen before its last `exec` (a shell started for one
//! command: the child carries the version from after the `exec`). That is a window of up to the few
//! milliseconds such a process lives. The child is then an orphan of an unknown parent:
//! [`Kin::Unknown`].

use std::io;
use std::mem::{size_of, zeroed};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};

use super::{all_pids, bsdinfo, gone, pid_info, raw_pid, shortinfo, start_of};
use crate::common::lineage::{Kin, Kinship, Ledger, Look, Pass, Sight};
use crate::common::{Identity, Pid, StartTime};

/// How often the whole process list is read while nothing else asks for it.
const PASS_EVERY: Duration = Duration::from_millis(500);

const PROC_PIDUNIQIDENTIFIERINFO: libc::c_int = 17;
const PROC_PIDCOALITIONINFO: libc::c_int = 20;
const PROC_PPID_ONLY: u32 = 6;
const PROC_FLAG_TRACED: u32 = 2;

/// `struct proc_uniqidentifierinfo`.
#[repr(C)]
#[derive(Clone, Copy)]
struct UniqueInfo {
    uuid: [u8; 16],
    unique: u64,
    parent_unique: u64,
    version: i32,
    /// Zero (a reserved field) before xnu-11417.
    original_parent_version: i32,
    reserved: [u64; 2],
}

/// `struct proc_pidcoalitioninfo`: the resource and the jetsam coalition.
#[repr(C)]
#[derive(Clone, Copy)]
struct CoalitionInfo {
    ids: [u64; 2],
    reserved: [u64; 3],
}

const _: () = assert!(size_of::<UniqueInfo>() == 56 && size_of::<CoalitionInfo>() == 40);

fn unique_info(pid: libc::pid_t) -> io::Result<UniqueInfo> {
    // The argument 1 includes a process that has exited but is not reaped yet.
    // SAFETY: `UniqueInfo` is integers only.
    unsafe { pid_info(pid, PROC_PIDUNIQIDENTIFIERINFO, 1) }
}

/// `None` (for any failure) proves nothing: only two known, different coalitions do.
fn coalition(pid: libc::pid_t) -> Option<u64> {
    // SAFETY: `CoalitionInfo` is integers only.
    let info: CoalitionInfo = unsafe { pid_info(pid, PROC_PIDCOALITIONINFO, 0) }.ok()?;
    (info.ids[0] != 0).then_some(info.ids[0])
}

/// The current parent, the start time (0: another user's process) and whether it is being debugged.
fn row(pid: libc::pid_t) -> io::Result<(u32, StartTime, bool)> {
    match bsdinfo(pid) {
        Ok(info) => Ok((info.pbi_ppid, start_of(&info), info.pbi_flags & PROC_FLAG_TRACED != 0)),
        Err(e) if gone(&e) => Err(e),
        Err(_) => shortinfo(pid).map(|info| (info.pbsi_ppid, StartTime(0), info.pbsi_flags & PROC_FLAG_TRACED != 0)),
    }
}

/// `unique` of the current parent. `ppid` is read again afterwards: an orphan only ever goes to
/// launchd, so when it still names the same pid, that pid was the parent all along.
fn live_parent(pid: libc::pid_t, ppid: u32, traced: bool) -> Option<u64> {
    if traced || ppid <= 1 {
        return None;
    }
    let parent = unique_info(raw_pid(ppid).ok()?).ok()?;
    let (again, _, traced) = row(pid).ok()?;
    (again == ppid && !traced).then_some(parent.unique)
}

/// Everything about the process `pid` names now.
fn look(pid: Pid) -> Look {
    let Ok(raw) = raw_pid(pid) else { return Look::Unreadable };
    let before = match unique_info(raw) {
        Ok(info) => info,
        Err(e) => return Look::failed(&e),
    };
    let row = row(raw);
    let (start, live_parent) = match &row {
        Ok((ppid, start, traced)) => (*start, live_parent(raw, *ppid, *traced)),
        Err(_) => (StartTime(0), None),
    };
    let coalition = coalition(raw);
    let after = match unique_info(raw) {
        Ok(info) => info,
        Err(e) => return Look::failed(&e),
    };
    if after.unique != before.unique {
        // The process that had the pid until a moment ago has been reaped.
        return Look::Gone;
    }
    Look::Seen(Sight {
        start,
        exited: row.is_err_and(|e| gone(&e)),
        unique: after.unique,
        version: after.version as u32,
        parent_version: (after.original_parent_version != 0).then_some(after.original_parent_version as u32),
        live_parent,
        coalition,
    })
}

/// The processes whose parent is `pid` now, as far as they can be listed; the next pass finds others.
fn children(pid: Pid) -> Vec<Pid> {
    let mut pids = vec![0 as libc::pid_t; 256];
    loop {
        let bytes = (pids.len() * size_of::<libc::pid_t>()) as libc::c_int;
        // SAFETY: `pids` is writable for `bytes` bytes and outlives the call.
        let got = unsafe { libc::proc_listpids(PROC_PPID_ONLY, pid, pids.as_mut_ptr().cast(), bytes) };
        let n = usize::try_from(got).unwrap_or(0) / size_of::<libc::pid_t>();
        if n < pids.len() || pids.len() >= 1 << 20 {
            pids.truncate(n);
            return pids.into_iter().filter(|&p| p > 1).map(|p| p as Pid).collect();
        }
        pids.resize(pids.len() * 4, 0);
    }
}

fn kqueue() -> Option<OwnedFd> {
    // SAFETY: takes no arguments; the result is checked. A kqueue is not inherited over fork.
    let fd = unsafe { libc::kqueue() };
    // SAFETY: a fresh descriptor that nothing else owns.
    (fd >= 0).then(|| unsafe { OwnedFd::from_raw_fd(fd) })
}

struct Shared {
    ledger: Mutex<Ledger>,
    /// `None`: only the passes over the process list are left.
    events: Option<OwnedFd>,
    stop: AtomicBool,
}

impl Shared {
    fn ledger(&self) -> MutexGuard<'_, Ledger> {
        self.ledger.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Asks for the forks and execs of `pid`. `NOTE_EXIT` makes the system drop the request when the
    /// process ends.
    fn watch(&self, pid: Pid) {
        let Some(events) = &self.events else { return };
        let change = libc::kevent {
            ident: pid as usize,
            filter: libc::EVFILT_PROC,
            flags: libc::EV_ADD | libc::EV_CLEAR,
            fflags: libc::NOTE_FORK | libc::NOTE_EXEC | libc::NOTE_EXIT,
            data: 0,
            udata: std::ptr::null_mut(),
        };
        // Without the watch (the process is gone, or any other error) the passes are left.
        // SAFETY: one valid change, no room for events, no timeout; nothing is written.
        unsafe { libc::kevent(events.as_raw_fd(), &change, 1, std::ptr::null_mut(), 0, std::ptr::null()) };
    }

    /// Notes `pids` and, for the ones that are new, everything they started so far.
    fn observe(&self, ledger: &mut Ledger, mut pids: Vec<Pid>) {
        while let Some(pid) = pids.pop() {
            let Some(seen) = look(pid).seen() else { continue };
            if ledger.refresh(seen.unique, seen.version).is_none() && ledger.note(&seen) != Kin::Unknown {
                pids.extend(self.begin(ledger, pid, &seen));
            }
        }
    }

    /// Starts following a process that is new in the ledger. What it did before the watch was in
    /// place is read afterwards.
    fn begin(&self, ledger: &mut Ledger, pid: Pid, seen: &Sight) -> Vec<Pid> {
        if !ledger.same_coalition(seen) {
            return Vec::new();
        }
        self.watch(pid);
        if let Some(now) = look(pid).seen() {
            ledger.note(&now);
        }
        children(pid)
    }

    /// One pass over the whole process list.
    fn pass(&self, ledger: &mut Ledger) {
        let Ok(pids) = all_pids() else { return };
        let mut pass = Pass::default();
        let mut open = Vec::new();
        for pid in pids {
            let info = match unique_info(pid) {
                Ok(info) => info,
                Err(e) => {
                    pass.failed(&e);
                    continue;
                }
            };
            pass.saw(info.unique);
            if ledger.refresh(info.unique, info.version as u32).is_none()
                && let Some(sight) = look(pid as Pid).seen()
            {
                open.push((pid as Pid, sight));
            }
        }
        // The list is in no useful order: a child may come before its parent.
        loop {
            let before = open.len();
            open.retain(|(pid, sight)| {
                if ledger.note(sight) == Kin::Unknown {
                    return true;
                }
                let started = self.begin(ledger, *pid, sight);
                self.observe(ledger, started);
                false
            });
            if open.len() == before {
                break;
            }
        }
        ledger.end_pass(&pass);
    }

    /// Waits until `deadline` for forks and execs and returns the processes they happened in.
    fn wait(&self, deadline: Instant) -> Vec<Pid> {
        let left = deadline.saturating_duration_since(Instant::now());
        let Some(events) = &self.events else {
            thread::sleep(left);
            return Vec::new();
        };
        let limit = libc::timespec { tv_sec: left.as_secs() as libc::time_t, tv_nsec: left.subsec_nanos() as libc::c_long };
        // SAFETY: all-zero events are valid output storage.
        let mut got: [libc::kevent; 64] = unsafe { zeroed() };
        // SAFETY: no changes; `got` has room for the 64 events asked for; `limit` outlives the call.
        let n = unsafe { libc::kevent(events.as_raw_fd(), std::ptr::null(), 0, got.as_mut_ptr(), got.len() as libc::c_int, &limit) };
        if n < 0 {
            // Interrupted, or the queue is unusable: the passes go on either way.
            thread::sleep(deadline.saturating_duration_since(Instant::now()));
            return Vec::new();
        }
        let news = libc::NOTE_FORK | libc::NOTE_EXEC;
        got[..n as usize].iter().filter(|e| e.fflags & news != 0).map(|e| e.ident as Pid).collect()
    }

    fn run(&self) {
        let mut next = Instant::now() + PASS_EVERY;
        while !self.stop.load(Ordering::Relaxed) {
            for pid in self.wait(next) {
                let mut ledger = self.ledger();
                if let Some(now) = look(pid).seen() {
                    ledger.note(&now);
                }
                let started = children(pid);
                self.observe(&mut ledger, started);
            }
            if Instant::now() >= next {
                self.pass(&mut self.ledger());
                next = Instant::now() + PASS_EVERY;
            }
        }
    }
}

/// The record for one containment: made before its root starts, told the root, asked by the scans.
pub struct Lineage {
    shared: Arc<Shared>,
}

impl std::fmt::Debug for Lineage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Lineage").finish_non_exhaustive()
    }
}

impl Lineage {
    /// Call before the root starts: every process there is now is not a descendant of it. The root
    /// is this process or a child of it, so it has this process's coalition.
    pub fn before_start() -> Self {
        let own = libc::pid_t::try_from(std::process::id()).ok().and_then(coalition);
        let shared = Shared { ledger: Mutex::new(Ledger::new(own)), events: kqueue(), stop: AtomicBool::new(false) };
        {
            let mut ledger = shared.ledger();
            for pid in all_pids().unwrap_or_default() {
                let pid = pid as Pid;
                if let Some(seen) = look(pid).seen() {
                    ledger.stranger(&seen);
                    if ledger.same_coalition(&seen) {
                        shared.watch(pid);
                    }
                }
            }
        }
        Self { shared: Arc::new(shared) }
    }

    /// `root` has started (or is this process, which has just started its first child): it and what
    /// it starts are ours from now on. Follows them on a thread of its own until this value is
    /// dropped; without one, only what a scan finds alive is recorded. When the root cannot be read,
    /// every process stays [`Kin::Unknown`].
    pub fn follow(&self, root: Pid) {
        {
            let mut ledger = self.shared.ledger();
            if let Some(seen) = look(root).seen() {
                ledger.root(&seen);
                let started = self.shared.begin(&mut ledger, root, &seen);
                self.shared.observe(&mut ledger, started);
            }
        }
        let shared = self.shared.clone();
        let _ = thread::Builder::new().name("af-lineage".into()).spawn(move || shared.run());
    }

    /// Instead of [`Lineage::follow`], when the root could not be started: nobody descends from it.
    pub fn never_started(&self) {
        self.shared.ledger().never_started();
    }

    /// Ends the thread that follows the processes; scans still work, without what it would see.
    pub fn stop(&self) {
        self.shared.stop.store(true, Ordering::Relaxed);
    }

    /// The evidence for one scan. Take it after the process table: it brings the record up to date
    /// first, so that every parent still in the table is known.
    pub fn after_table(&self) -> LineageScan<'_> {
        self.shared.pass(&mut self.shared.ledger());
        LineageScan { shared: &self.shared }
    }
}

impl Drop for Lineage {
    fn drop(&mut self) {
        self.stop();
    }
}

/// See [`Lineage::after_table`].
pub struct LineageScan<'a> {
    shared: &'a Shared,
}

impl Kinship for LineageScan<'_> {
    fn learn(&mut self, id: &Identity, kin: Kin) {
        if let Some(seen) = look(id.pid).seen().filter(|s| !s.exited && s.start == id.start) {
            self.shared.ledger().learn(&seen, kin);
        }
    }

    fn kin(&mut self, id: &Identity) -> Kin {
        let look = look(id.pid);
        self.shared.ledger().verdict(id, &look)
    }
}
