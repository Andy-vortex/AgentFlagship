//! [`Job`]: one Job Object per executor or child process (design 2.1).
//!
//! The Job is created with `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE` and nothing else: no
//! `BREAKAWAY_OK`, no `SILENT_BREAKAWAY_OK` (so no member can leave it, not even through a nested
//! Job that allows breakaway), no `DIE_ON_UNHANDLED_EXCEPTION`. Its handle is never inheritable
//! and only this process holds it: when the last handle closes (drop, or the kernel dies) every
//! member is ended.

use std::ffi::c_void;
use std::io;
use std::mem::{offset_of, size_of};
use std::os::windows::io::{AsRawHandle, OwnedHandle};
use std::ptr;
use std::thread;
use std::time::{Duration, Instant};

#[cfg(test)]
use windows_sys::Win32::Foundation::{ERROR_ACCESS_DENIED, WAIT_FAILED};
use windows_sys::Win32::Foundation::{ERROR_INVALID_PARAMETER, ERROR_MORE_DATA, HANDLE};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, IsProcessInJob, JOB_OBJECT_LIMIT_BREAKAWAY_OK, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    JOB_OBJECT_LIMIT_SILENT_BREAKAWAY_OK, JOBOBJECT_BASIC_ACCOUNTING_INFORMATION, JOBOBJECT_BASIC_PROCESS_ID_LIST,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JOBOBJECTINFOCLASS, JobObjectBasicAccountingInformation, JobObjectBasicProcessIdList,
    JobObjectExtendedLimitInformation, QueryInformationJobObject, SetInformationJobObject, TerminateJobObject,
};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, PROCESS_SUSPEND_RESUME};
#[cfg(test)]
use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, WaitForSingleObject};

use super::process::Process;
use super::standing::{Waits, still_running};
#[cfg(test)]
use super::standing::{snapshot, still_running_in};
use super::sys::{check, owned};
use crate::common::{HowFound, Member, PAUSE_LIMIT, Pid};

/// The exit code members get when [`Job::terminate`] is used by the containment code.
pub const TERMINATED_EXIT_CODE: u32 = 1;

/// How often [`Job::suspend_all`] lists the members again before it gives up on a Job that keeps
/// starting processes faster than they can be stopped.
const SUSPEND_ROUNDS: usize = 64;

/// The members [`Job::suspend_all`] stopped. Each is pinned and was stopped once, so that
/// [`Suspended::resume`] resumes it once: Windows counts suspensions per thread. Dropping this
/// resumes nothing; ending the Job ends suspended members like any other.
#[derive(Debug, Default)]
pub struct Suspended {
    members: Vec<Process>,
}

impl Suspended {
    /// Lets every member run again. On error the ones that could not be resumed are kept, for
    /// another call.
    pub fn resume(&mut self) -> io::Result<()> {
        let mut failed = None;
        self.members.retain(|process| match process.resume_once() {
            Ok(()) => false,
            Err(error) => {
                failed = Some(error);
                true
            }
        });
        failed.map_or(Ok(()), Err)
    }

    pub fn pids(&self) -> Vec<Pid> {
        self.members.iter().map(Process::pid).collect()
    }
}

/// A Job Object handle owned by this process. Dropping it closes the handle; if it was the last
/// one, every process still in the Job (and its child Jobs) is ended.
#[derive(Debug)]
pub struct Job {
    handle: OwnedHandle,
}

impl Job {
    /// A new, empty kill-on-close Job (design 2.1 "限制").
    pub fn new() -> io::Result<Job> {
        // SAFETY: null security attributes (default, not inheritable) and a null name (an
        // anonymous Job nobody else can open by name) are documented as allowed.
        let job = Job { handle: owned(unsafe { CreateJobObjectW(ptr::null(), ptr::null()) })? };
        let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        // SAFETY: the pointer and length describe `info`, which outlives the call.
        check(unsafe {
            SetInformationJobObject(
                job.raw(),
                JobObjectExtendedLimitInformation,
                (&raw const info).cast::<c_void>(),
                size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            )
        })?;
        Ok(job)
    }

    /// Puts `process` into the Job. If the process is already in another Job (the kernel's own
    /// Job, say), this Job becomes a child of that one (nested Jobs, Windows 8 and later).
    pub fn assign(&self, process: &Process) -> io::Result<()> {
        // SAFETY: both handles are open; the process handle needs PROCESS_SET_QUOTA and
        // PROCESS_TERMINATE, which the creator's handle and `Process::open` have (otherwise the
        // call fails and reports it).
        check(unsafe { AssignProcessToJobObject(self.raw(), process.raw()) })
    }

    /// Puts the calling process itself into the Job; every process it starts from now on is created
    /// in the Job. Closing the last handle ends the caller too, see [`super::tie_children`].
    pub(super) fn assign_current_process(&self) -> io::Result<()> {
        // SAFETY: the Job handle is open; the pseudo handle of the current process is always valid
        // and has all rights.
        check(unsafe { AssignProcessToJobObject(self.raw(), GetCurrentProcess()) })
    }

    /// For a child started with `CREATE_SUSPENDED` (design 2.1, process layer): puts it into the
    /// Job while it has not run any code, then resumes it ([`Process::resume_suspended`], which
    /// falls back to a Toolhelp thread snapshot). `process` pins the id, so the snapshot cannot
    /// name another process.
    ///
    /// On error the child may stay suspended; dropping the Job (if the assignment succeeded) or
    /// terminating the process ends it.
    pub fn adopt_suspended(&self, process: &Process) -> io::Result<()> {
        self.assign(process)?;
        process.resume_suspended()
    }

    /// Whether `process` is in this Job or one of its child Jobs.
    pub fn contains(&self, process: &Process) -> io::Result<bool> {
        let mut result = 0;
        // SAFETY: both handles are open; `result` outlives the call.
        check(unsafe { IsProcessInJob(process.raw(), self.raw(), &mut result) })?;
        Ok(result != 0)
    }

    /// Ends every process in the Job and its child Jobs (`TerminateJobObject`); no process id is
    /// involved. Ending is asynchronous: confirm with [`Job::is_empty`] / [`Job::wait_empty`].
    pub fn terminate(&self, exit_code: u32) -> io::Result<()> {
        // SAFETY: the Job handle is open with all access (we created it).
        check(unsafe { TerminateJobObject(self.raw(), exit_code) })
    }

    /// Stops every process in the Job and its child Jobs from running (`NtSuspendProcess`), until
    /// [`Suspended::resume`]. Windows has no documented call that does this for a whole Job.
    ///
    /// A member may start others while the first ones are being stopped, so the list is read again
    /// until it names nobody new after all of them stood: a stopped process starts nothing. All or
    /// nothing: if one member cannot be stopped, the others are resumed and this fails.
    ///
    /// `held` are the members that stand already (left by a resume that was done in part); all of them are in it
    /// afterwards. After an error it holds the ones that could not be resumed: those still stand.
    pub fn suspend_all(&self, held: &mut Suspended) -> io::Result<()> {
        let start = Instant::now();
        let again = || {
            thread::sleep(Duration::from_millis(1));
            start.elapsed() < PAUSE_LIMIT
        };
        let mut waits = Waits::default();
        let running = |members: &[Process]| still_running(members, &mut waits, Instant::now());
        self.suspend_rounds(held, || {}, |pid| Process::open_limited(pid, PROCESS_SUSPEND_RESUME), running, again)
    }

    /// `between` runs after each reading of the list that named somebody new (for the test of what starts just then);
    /// `open` opens a member; `running` says how many of them do not stand yet; `again`: whether to look once more then.
    fn suspend_rounds(
        &self,
        held: &mut Suspended,
        mut between: impl FnMut(),
        open: impl Fn(Pid) -> io::Result<Process>,
        mut running: impl FnMut(&[Process]) -> io::Result<usize>,
        mut again: impl FnMut() -> bool,
    ) -> io::Result<()> {
        let (mut rounds, mut stood) = (0, false);
        loop {
            match self.suspend_new(held, &open) {
                Ok(0) if stood => return Ok(()),
                Ok(0) => {}
                Ok(_) => {
                    rounds += 1;
                    if rounds == SUSPEND_ROUNDS {
                        return Err(undo(held, io::Error::other("它一直在生新的进程")));
                    }
                    between();
                }
                Err(error) => return Err(undo(held, error)),
            }
            let left = match running(&held.members) {
                Ok(left) => left,
                Err(error) => return Err(undo(held, error)),
            };
            stood = left == 0;
            if !stood && !again() {
                return Err(undo(held, io::Error::other(format!("有 {left} 个进程没有停下"))));
            }
        }
    }

    /// Stops the members `held` does not have yet; how many those were.
    fn suspend_new(&self, held: &mut Suspended, open: &impl Fn(Pid) -> io::Result<Process>) -> io::Result<usize> {
        let before = held.members.len();
        for pid in self.process_ids()? {
            if held.members.iter().any(|p| p.pid() == pid) {
                continue;
            }
            let process = match open(pid) {
                Ok(process) => process,
                // It has exited since it was listed.
                Err(error) if error.raw_os_error() == Some(ERROR_INVALID_PARAMETER as i32) => continue,
                Err(error) => return Err(error),
            };
            // Asked of the pinned process: the listed id may belong to another one by now.
            if self.contains(&process)? && process.suspend_once()? {
                held.members.push(process);
            }
        }
        Ok(held.members.len() - before)
    }

    /// `ActiveProcesses` of the Job's basic accounting: the processes currently in the Job,
    /// child Jobs included.
    pub fn active_processes(&self) -> io::Result<u32> {
        Ok(accounting(self.raw())?.ActiveProcesses)
    }

    /// The confirmation test of design 2.1: no process is left **in this Job** (or its child Jobs).
    ///
    /// `true` does not prove that nothing a member started is still alive. A process that is no
    /// longer in the Job is not counted: one a member started through another process as its
    /// parent (`PROC_THREAD_ATTRIBUTE_PARENT_PROCESS` with a handle to, say, `explorer.exe`, which
    /// puts the new process in that parent's Job), or work handed to a service, the task
    /// scheduler or WMI. Containment is meant for trees that do not fight back; see
    /// `docs/kernel-contract/platforms.md` item 15.
    pub fn is_empty(&self) -> io::Result<bool> {
        Ok(self.active_processes()? == 0)
    }

    /// Polls [`Job::is_empty`] every 20 ms for up to `limit`; `true` once the Job is empty, with the
    /// same limits as [`Job::is_empty`]: it shows that the Job emptied, not that no process a
    /// member started is alive.
    pub fn wait_empty(&self, limit: Duration) -> io::Result<bool> {
        let start = Instant::now();
        loop {
            if self.is_empty()? {
                return Ok(true);
            }
            if start.elapsed() >= limit {
                return Ok(false);
            }
            thread::sleep(Duration::from_millis(20));
        }
    }

    /// Ids of the processes in the Job and its child Jobs (`JobObjectBasicProcessIdList`), for
    /// reporting. Not pinned: a listed process may exit at any time.
    pub fn process_ids(&self) -> io::Result<Vec<Pid>> {
        process_ids(self.raw())
    }

    /// The live members with their identities (`how_found: job`), for the member list of 2.0.
    /// A process that exits while it is being listed, or that cannot be opened to read its
    /// creation time, is left out; [`Job::process_ids`] and [`Job::active_processes`] still count
    /// it, and only those decide whether the Job is empty.
    pub fn members(&self) -> io::Result<Vec<Member>> {
        Ok(self
            .process_ids()?
            .into_iter()
            .filter_map(|pid| Process::open_limited(pid, 0).ok())
            .filter(Process::is_running)
            .map(|p| Member { id: p.identity(), how_found: HowFound::Job })
            .collect())
    }

    fn raw(&self) -> HANDLE {
        self.handle.as_raw_handle()
    }
}

/// `held` keeps those that could not be resumed.
fn undo(held: &mut Suspended, error: io::Error) -> io::Error {
    let _ = held.resume();
    error
}

fn query<T>(job: HANDLE, class: JOBOBJECTINFOCLASS, out: &mut T) -> io::Result<()> {
    // SAFETY: the pointer and length describe `*out`, a plain-data struct of the type `class`
    // expects (callers pair them); a null `job` means the calling process's own Job.
    check(unsafe { QueryInformationJobObject(job, class, (out as *mut T).cast::<c_void>(), size_of::<T>() as u32, ptr::null_mut()) })
}

fn accounting(job: HANDLE) -> io::Result<JOBOBJECT_BASIC_ACCOUNTING_INFORMATION> {
    let mut info = JOBOBJECT_BASIC_ACCOUNTING_INFORMATION::default();
    query(job, JobObjectBasicAccountingInformation, &mut info)?;
    Ok(info)
}

fn process_ids(job: HANDLE) -> io::Result<Vec<Pid>> {
    // The struct is a header of two u32 counters followed by a ULONG_PTR array; keep the buffer
    // in `usize` units so it is aligned for the struct.
    let header = offset_of!(JOBOBJECT_BASIC_PROCESS_ID_LIST, ProcessIdList) / size_of::<usize>();
    let mut room = 64usize;
    for _ in 0..8 {
        let mut buf = vec![0usize; header + room];
        // SAFETY: the buffer is writable for its whole byte length and aligned for the struct;
        // a null `job` means the calling process's own Job.
        let ok = unsafe {
            QueryInformationJobObject(
                job,
                JobObjectBasicProcessIdList,
                buf.as_mut_ptr().cast::<c_void>(),
                (buf.len() * size_of::<usize>()) as u32,
                ptr::null_mut(),
            )
        };
        let more_data = ok == 0 && io::Error::last_os_error().raw_os_error() == Some(ERROR_MORE_DATA as i32);
        if ok == 0 && !more_data {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: the buffer starts with the struct's header, which the call wrote (on success and
        // on ERROR_MORE_DATA); it is aligned and large enough to read the two counters.
        let (assigned, listed) = unsafe {
            let list = buf.as_ptr().cast::<JOBOBJECT_BASIC_PROCESS_ID_LIST>();
            ((*list).NumberOfAssignedProcesses as usize, (*list).NumberOfProcessIdsInList as usize)
        };
        // A successful call listed every process that fits, and it only fails with
        // ERROR_MORE_DATA when the buffer is too small. `assigned` can stay above `listed` while
        // a member is still exiting (counted, no longer listed); waiting for the two to agree
        // made a busy Job fail with "kept growing" (seen in the K3 git experiment).
        if !more_data && (listed >= assigned || listed < room) {
            return Ok(buf[header..header + listed.min(room)].iter().map(|&pid| pid as u32).collect());
        }
        room = (assigned + 16).max(room * 2);
    }
    Err(io::Error::other("the Job's process list kept growing"))
}

/// Whether the calling process's own (innermost) Job is one the kernel made for it alone: a
/// kill-on-close Job without breakaway in which this process is the only member.
///
/// This is what the Windows shim waits for before it starts the CLI (design 2.1). A plain
/// "am I in any Job" (`IsProcessInJob(self, NULL)`) is not enough: a child is created inside its
/// parent's Job, and the kernel itself is usually in one (the desktop session's or the CI
/// runner's, design 7.2 V13), so that test passes before the kernel has assigned anything. The
/// parent's Job always also holds the parent, so "only member" tells the two apart.
pub(crate) fn own_job_is_ours_alone() -> bool {
    let mut in_job = 0;
    // SAFETY: the pseudo handle of the current process is always valid; a null Job asks about any
    // Job; `in_job` outlives the call.
    if unsafe { IsProcessInJob(GetCurrentProcess(), ptr::null_mut(), &mut in_job) } == 0 || in_job == 0 {
        return false;
    }
    let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
    if query(ptr::null_mut(), JobObjectExtendedLimitInformation, &mut limits).is_err() {
        return false;
    }
    let flags = limits.BasicLimitInformation.LimitFlags;
    if flags & JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE == 0
        || flags & (JOB_OBJECT_LIMIT_BREAKAWAY_OK | JOB_OBJECT_LIMIT_SILENT_BREAKAWAY_OK) != 0
    {
        return false;
    }
    matches!(process_ids(ptr::null_mut()).as_deref(), Ok([only]) if *only == std::process::id())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::windows::{CREATE_NO_WINDOW, CREATE_SUSPENDED};
    use std::os::windows::{io::AsRawHandle, process::CommandExt};
    use std::process::{Child, Command, Stdio};

    fn member_of(job: &Job) -> Child {
        let mut command = Command::new("cmd.exe");
        command.args(["/d", "/c", "pause"]).creation_flags(CREATE_SUSPENDED | CREATE_NO_WINDOW);
        let child = command.stdin(Stdio::piped()).stdout(Stdio::null()).spawn().expect("cmd.exe");
        job.adopt_suspended(&Process::from_raw_pinned(child.as_raw_handle(), child.id()).unwrap()).unwrap();
        child
    }

    #[test]
    fn a_member_started_while_the_others_are_being_suspended_is_suspended_too() {
        let job = Job::new().unwrap();
        let mut members = vec![member_of(&job)];
        let mut held = Suspended::default();
        job.suspend_rounds(
            &mut held,
            || {
                if members.len() < 3 {
                    members.push(member_of(&job));
                }
            },
            |pid| Process::open_limited(pid, PROCESS_SUSPEND_RESUME),
            |_| Ok(0),
            || true,
        )
        .unwrap();
        assert_eq!(members.len(), 3);
        for member in &members {
            assert!(held.pids().contains(&member.id()), "{} of {:?}", member.id(), held.pids());
        }
        job.terminate(1).unwrap();
        for member in &mut members {
            member.wait().unwrap();
        }
    }

    /// Nobody may be passed over, and what stands already goes on: it is not paused then.
    #[test]
    fn one_member_that_cannot_be_stopped_is_a_failure_and_lets_the_others_go_on() {
        let job = Job::new().unwrap();
        let mut members: Vec<Child> = (0..3).map(|_| member_of(&job)).collect();
        for (at, code) in [(0, ERROR_ACCESS_DENIED), (2, ERROR_ACCESS_DENIED), (1, ERROR_INVALID_PARAMETER)] {
            let one = members[at].id();
            let open = |pid| {
                if pid == one { Err(io::Error::from_raw_os_error(code as i32)) } else { Process::open_limited(pid, PROCESS_SUSPEND_RESUME) }
            };
            let mut held = Suspended::default();
            let done = job.suspend_rounds(&mut held, || {}, open, |_| Ok(0), || true);
            if code == ERROR_INVALID_PARAMETER {
                // It has exited meanwhile, as far as Windows says: the others are all there is.
                done.unwrap();
                let held_of = |at: usize| held.pids().contains(&members[at].id());
                assert_eq!([held_of(0), held_of(1), held_of(2)], [true, false, true]);
                held.resume().unwrap();
                continue;
            }
            assert_eq!(done.unwrap_err().raw_os_error(), Some(code as i32), "{at}");
            assert!(held.pids().is_empty(), "{at}");
        }
        // Each runs: it takes the key it waits for and exits. A suspended one would not.
        for member in &mut members {
            drop(member.stdin.take());
            assert!(exits(member), "{} was left suspended", member.id());
        }
    }

    /// Asked to stop is not stopped: until the last thread stands it is not called so, and in the end it is a failure.
    #[test]
    fn a_member_that_does_not_stand_yet_is_looked_at_again_and_not_for_ever() {
        let job = Job::new().unwrap();
        let mut member = member_of(&job);
        let open = |pid| Process::open_limited(pid, PROCESS_SUSPEND_RESUME);
        let mut looks = vec![0, 1, 2];
        let mut held = Suspended::default();
        job.suspend_rounds(&mut held, || {}, open, |_| Ok(looks.pop().unwrap_or(0)), || true).unwrap();
        assert_eq!((held.pids(), looks.len()), (vec![member.id()], 0));
        held.resume().unwrap();
        let mut left = 3;
        let again = || {
            left -= 1;
            left > 0
        };
        let why = job.suspend_rounds(&mut held, || {}, open, |_| Ok(1), again).unwrap_err();
        assert_eq!((why.to_string(), left), ("有 1 个进程没有停下".to_string(), 0));
        assert_eq!(job.suspend_rounds(&mut held, || {}, open, |_| Err(io::Error::other("no")), || true).unwrap_err().to_string(), "no");
        drop(member.stdin.take());
        assert!(exits(&mut member), "it was left suspended");
    }

    /// Whoever could not be let go stands on, is known, and is let go by the next try; the others run meanwhile.
    #[test]
    fn a_member_that_could_not_be_resumed_is_kept_and_the_others_run() {
        let job = Job::new().unwrap();
        let mut members: Vec<Child> = (0..2).map(|_| member_of(&job)).collect();
        let stuck = members[1].id();
        let able = |pid| Process::open_limited(pid, PROCESS_SUSPEND_RESUME).unwrap();
        // Without the right to resume it.
        let spoil =
            |held: &mut Suspended| *held.members.iter_mut().find(|p| p.pid() == stuck).unwrap() = Process::open_limited(stuck, 0).unwrap();
        let mut held = Suspended::default();
        job.suspend_all(&mut held).unwrap();
        spoil(&mut held);
        held.resume().unwrap_err();
        assert_eq!(held.pids(), [stuck]);
        // A pause from there: it is not stopped a second time, or one resume would not be enough.
        held.members[0] = able(stuck);
        job.suspend_all(&mut held).unwrap();
        // (With whatever else is in the Job, such as the console's host.)
        assert!(members.iter().all(|m| held.pids().iter().filter(|&&pid| pid == m.id()).count() == 1), "{:?}", held.pids());
        held.resume().unwrap();
        assert!(held.pids().is_empty());
        // The same for a pause that fails and cannot be taken back whole.
        job.suspend_all(&mut held).unwrap();
        spoil(&mut held);
        job.suspend_rounds(&mut held, || {}, |pid| Ok(able(pid)), |_| Err(io::Error::other("no")), || true).unwrap_err();
        assert_eq!(held.pids(), [stuck]);
        // Both get their key, this one first; the other one is the clock.
        drop(members[1].stdin.take());
        drop(members[0].stdin.take());
        assert!(exits(&mut members[0]), "the other one runs");
        assert!(members[1].try_wait().unwrap().is_none(), "this one stands");
        held.members[0] = able(stuck);
        held.resume().unwrap();
        assert!(exits(&mut members[1]), "and goes on in the end");
    }

    /// Read from Windows. The member waits for a key, inside the system, and is suspended all the same.
    #[test]
    fn whether_a_member_stands_is_read_of_its_threads() {
        let job = Job::new().unwrap();
        let mut member = member_of(&job);
        let me = Process::open_limited(std::process::id(), 0).unwrap();
        let pinned = Process::from_raw_pinned(member.as_raw_handle(), member.id()).unwrap();
        let (mut waits, later) = (Waits::default(), Duration::from_secs(1));
        let mut of = |process: &Process, at| still_running(std::slice::from_ref(process), &mut waits, at).unwrap();
        let now = Instant::now();
        assert_eq!((of(&me, now), of(&me, now + later)), (1, 1), "this one runs");
        let mut held = Suspended::default();
        job.suspend_all(&mut held).unwrap();
        of(&pinned, now);
        assert_eq!(of(&pinned, now + later), 0);
        held.resume().unwrap();
        drop(member.stdin.take());
        assert!(exits(&mut member));
        assert_eq!(of(&pinned, now), 0);
    }

    fn exits(member: &mut Child) -> bool {
        let gone = Process::from_raw_pinned(member.as_raw_handle(), member.id()).unwrap().wait(Duration::from_secs(20));
        if !gone {
            member.kill().unwrap();
        }
        member.wait().unwrap();
        gone
    }

    /// A process whose handle already reports exited does not count as running, even when a snapshot of the process
    /// table still lists its threads (as Windows can briefly do while tearing them down).
    #[test]
    fn an_exited_process_does_not_count_as_running_even_when_the_table_still_lists_it() {
        let job = Job::new().unwrap();
        let mut member = member_of(&job);
        let pinned = Process::from_raw_pinned(member.as_raw_handle(), member.id()).unwrap();
        let table = snapshot().unwrap();
        let (mut waits, now) = (Waits::default(), Instant::now());
        assert_eq!(still_running_in(std::slice::from_ref(&pinned), &table, &mut waits, now), 1);
        drop(member.stdin.take());
        assert!(exits(&mut member));
        assert_eq!(still_running_in(std::slice::from_ref(&pinned), &table, &mut waits, now), 0);
        // Same through `suspend_rounds`: an exited member left in `held` neither stalls nor fails the pause.
        let mut held = Suspended { members: vec![pinned] };
        let open = |pid| Process::open_limited(pid, PROCESS_SUSPEND_RESUME);
        let running = |members: &[Process]| Ok(still_running_in(members, &table, &mut waits, now));
        Job::new().unwrap().suspend_rounds(&mut held, || {}, open, running, || panic!("exited member must not trigger retry")).unwrap();
    }

    /// A live process whose handle lacks `SYNCHRONIZE` cannot have its exit state polled (`WaitForSingleObject`
    /// returns `WAIT_FAILED`); unreadable state must fall back to the thread table and still count as running.
    #[test]
    fn a_handle_without_synchronize_still_counts_as_running() {
        let pid = std::process::id();
        // SAFETY: plain Win32 call with no pointers; `owned` checks the returned handle.
        let raw = owned(unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) }).unwrap();
        // SAFETY: `raw` is an open process handle without SYNCHRONIZE; a zero timeout only polls.
        let wait_status = unsafe { WaitForSingleObject(raw.as_raw_handle(), 0) };
        let wait_err = io::Error::last_os_error();
        assert_eq!(wait_status, WAIT_FAILED);
        assert_eq!(wait_err.raw_os_error(), Some(ERROR_ACCESS_DENIED as i32));
        let without_sync = Process::from_raw_pinned(raw.as_raw_handle(), pid).unwrap();
        let (mut waits, now) = (Waits::default(), Instant::now());
        assert_eq!(still_running(std::slice::from_ref(&without_sync), &mut waits, now).unwrap(), 1);
        let table = snapshot().unwrap();
        assert_eq!(still_running_in(std::slice::from_ref(&without_sync), &table, &mut waits, now), 1);
    }
}
