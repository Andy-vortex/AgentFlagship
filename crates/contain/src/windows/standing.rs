//! Whether suspended processes stand still already. `NtSuspendProcess` only asks for it: a thread that is inside the
//! system goes on until it would return, and one that waits for a processor until it gets one. What it was writing is
//! written meanwhile. A thread that waits inside the system, for a key say, is not marked as suspended until that wait is
//! over, which can take for ever; it stands once it has been in one and the same wait for [`QUIET`].

use std::collections::HashMap;
use std::ffi::c_void;
use std::io;
use std::time::{Duration, Instant};

use super::process::Process;
use crate::common::Pid;

/// Longer than a write to a disk keeps a thread waiting.
const QUIET: Duration = Duration::from_millis(100);

const SYSTEM_PROCESS_INFORMATION: i32 = 5;
const STATUS_INFO_LENGTH_MISMATCH: i32 = 0xC000_0004_u32 as i32;

/// `KTHREAD_STATE` and `KWAIT_REASON`, as `System.Diagnostics.ProcessThread` reads them from the same call.
const TERMINATED: u32 = 4;
const WAITING: u32 = 5;
const SUSPENDED: u32 = 5;
const WR_SUSPENDED: u32 = 12;

#[link(name = "ntdll")]
unsafe extern "system" {
    /// `NTSTATUS NtQuerySystemInformation(SYSTEM_INFORMATION_CLASS, PVOID, ULONG, PULONG)`.
    fn NtQuerySystemInformation(class: i32, buffer: *mut c_void, length: u32, needed: *mut u32) -> i32;
}

/// `SYSTEM_PROCESS_INFORMATION` up to its threads, which follow it.
#[repr(C)]
#[derive(Clone, Copy)]
struct ProcessEntry {
    next: u32,
    threads: u32,
    _times: [i64; 6],
    _name: (u16, u16, *const u16),
    _priority: i32,
    pid: usize,
    _parent: usize,
    _handles: u32,
    _session: u32,
    _key: usize,
    _peak_virtual: usize,
    _virtual: usize,
    _faults: u32,
    _memory: [usize; 9],
    _io: [i64; 6],
}

/// `SYSTEM_THREAD_INFORMATION`.
#[repr(C)]
#[derive(Clone, Copy)]
struct ThreadEntry {
    _times: [i64; 3],
    _wait_time: u32,
    _start: usize,
    _process: usize,
    thread: usize,
    _priority: i32,
    _base_priority: i32,
    switches: u32,
    state: u32,
    wait_reason: u32,
}

#[cfg(target_pointer_width = "64")]
const _: () = assert!(size_of::<ProcessEntry>() == 0x100 && size_of::<ThreadEntry>() == 0x50);

/// Threads that wait inside the system: how often each had run when it was first seen in that wait, and when that was.
#[derive(Default)]
pub(super) struct Waits(HashMap<usize, (u32, Instant)>);

impl Waits {
    fn stands(&mut self, thread: &ThreadEntry, now: Instant) -> bool {
        if thread.state == TERMINATED || (thread.state == WAITING && matches!(thread.wait_reason, SUSPENDED | WR_SUSPENDED)) {
            return true;
        }
        if thread.state != WAITING {
            self.0.remove(&thread.thread);
            return false;
        }
        let (switches, since) = self.0.entry(thread.thread).or_insert((thread.switches, now));
        if *switches != thread.switches {
            (*switches, *since) = (thread.switches, now);
        }
        now.duration_since(*since) >= QUIET
    }
}

/// How many of `processes`, all of them asked to be suspended, have a thread that does not stand at `now`.
/// One that has exited or is gone has none. `waits`: from the look before.
pub(super) fn still_running(processes: &[Process], waits: &mut Waits, now: Instant) -> io::Result<usize> {
    if processes.iter().all(Process::has_exited) {
        return Ok(0);
    }
    let table = snapshot()?;
    Ok(still_running_in(processes, &table, waits, now))
}

pub(super) fn still_running_in(processes: &[Process], table: &[u64], waits: &mut Waits, now: Instant) -> usize {
    let live: HashMap<Pid, &Process> = processes.iter().filter(|p| !p.has_exited()).map(|p| (p.pid(), p)).collect();
    if live.is_empty() {
        return 0;
    }
    let bytes = size_of_val(table);
    let base = table.as_ptr().cast::<u8>();
    let (mut at, mut running) = (0, 0);
    while at + size_of::<ProcessEntry>() <= bytes {
        // SAFETY: the entry lies inside the buffer (checked above) and is plain data; read without asking for alignment.
        let process = unsafe { base.add(at).cast::<ProcessEntry>().read_unaligned() };
        if let Some(&pinned) = live.get(&(process.pid as Pid)) {
            let first = at + size_of::<ProcessEntry>();
            let left = (0..process.threads as usize).filter(|n| {
                let thread = first + n * size_of::<ThreadEntry>();
                if thread + size_of::<ThreadEntry>() > bytes {
                    return true;
                }
                // SAFETY: as above.
                let thread = unsafe { base.add(thread).cast::<ThreadEntry>().read_unaligned() };
                !waits.stands(&thread, now)
            });
            if left.count() > 0 && !pinned.has_exited() {
                running += 1;
            }
        }
        if process.next == 0 {
            break;
        }
        at += process.next as usize;
    }
    running
}

/// All processes with their threads, in a buffer that is aligned for them.
pub(super) fn snapshot() -> io::Result<Vec<u64>> {
    let mut words = 1 << 17;
    for _ in 0..16 {
        let mut table = vec![0_u64; words];
        let mut needed = 0;
        let length = (words * size_of::<u64>()) as u32;
        // SAFETY: the pointer and the length describe `table`, which outlives the call.
        let status = unsafe { NtQuerySystemInformation(SYSTEM_PROCESS_INFORMATION, table.as_mut_ptr().cast(), length, &mut needed) };
        if status >= 0 {
            return Ok(table);
        }
        if status != STATUS_INFO_LENGTH_MISMATCH {
            return Err(io::Error::other(format!("NtQuerySystemInformation failed: 0x{status:08X}")));
        }
        // More may have been started by the next call.
        words = (needed as usize / size_of::<u64>()).max(words) * 5 / 4;
    }
    Err(io::Error::other("the process table kept growing"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_thread_stands_when_it_is_suspended_or_stays_in_one_wait() {
        let entry = |state, wait_reason, switches| ThreadEntry {
            _times: [0; 3],
            _wait_time: 0,
            _start: 0,
            _process: 0,
            thread: 7,
            _priority: 0,
            _base_priority: 0,
            switches,
            state,
            wait_reason,
        };
        let (start, mut waits) = (Instant::now(), Waits::default());
        let mut at = |ms, state, reason, switches| waits.stands(&entry(state, reason, switches), start + Duration::from_millis(ms));
        let (running, for_a_key) = (2, 6);
        assert!(at(0, WAITING, SUSPENDED, 1) && at(0, WAITING, WR_SUSPENDED, 1) && at(0, TERMINATED, 0, 1));
        // The reason of the wait before is still in the entry of a thread that runs.
        assert!(!at(0, running, SUSPENDED, 1) && !at(500, running, SUSPENDED, 1));
        assert!(!at(1000, WAITING, for_a_key, 1) && !at(1099, WAITING, for_a_key, 1) && at(1100, WAITING, for_a_key, 1));
        // It has run since: another wait.
        assert!(!at(1101, WAITING, for_a_key, 2) && !at(1200, WAITING, for_a_key, 2) && at(1201, WAITING, for_a_key, 2));
        assert!(!at(1202, running, for_a_key, 2) && !at(1203, WAITING, for_a_key, 2));
    }
}
