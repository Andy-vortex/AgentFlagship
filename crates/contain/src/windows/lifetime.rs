//! Ties every process this process starts to its own life, from the moment the child exists.
//!
//! A [`Job`] per child is not enough for that: the child is created first and put into its Job
//! afterwards. If the kernel is killed between the two steps, nobody holds a Job with the child in
//! it. A child created with `CREATE_SUSPENDED` then stays for good: its only thread never runs, and
//! it keeps its working folder in use, so the user can neither delete nor move that folder.
//!
//! [`tie_children`] closes the gap from the other side. The current process puts *itself* into a
//! kill-on-close Job without breakaway, whose only handle it holds. Windows creates a child inside
//! its parent's Job, in the same system call that creates the child, so there is no moment at which
//! a child exists outside it. However this process ends, its handles are closed and the system ends
//! every process that is still in the Job. The Job of a single child ([`Job::assign`]) becomes a
//! nested Job of this one and works as before.
//!
//! Why not `PROC_THREAD_ATTRIBUTE_JOB_LIST`, which names the Job in the `CreateProcessW` call: the
//! standard library offers process attributes only behind an unstable feature, and portable-pty not
//! at all. The kernel would need its own copy of what `std::process` does around `CreateProcessW`
//! (quoting, environment block, pipes), and pipe handles made inheritable by a second
//! implementation leak into children the standard library starts at the same moment, because the
//! lock it takes against that is private. This way covers every child, however it is started.
//!
//! If this process is already in a Job (the desktop app's, a CI runner's), the new Job is nested in
//! that one. When the outer Job lets children break away silently, as the one of libuv (Node,
//! Electron) does, they still do not leave: a child only breaks away while its innermost Job allows
//! it, and this one does not.

use std::io;
use std::sync::OnceLock;

use super::job::Job;

/// The Job is never dropped: closing its last handle ends every member, this process included.
static TIED: OnceLock<Result<Job, String>> = OnceLock::new();

/// From now on every process this process starts, and everything those start, ends when this process
/// ends, for whatever reason. Children that already exist are not affected. Only the first call does
/// anything; later ones return its outcome again.
///
/// On error nothing has changed: children are only as safe as their own Job makes them.
pub fn tie_children() -> io::Result<()> {
    match TIED.get_or_init(|| tie().map_err(|error| error.to_string())) {
        Ok(_) => Ok(()),
        Err(error) => Err(io::Error::other(error.clone())),
    }
}

fn tie() -> io::Result<Job> {
    let job = Job::new()?;
    job.assign_current_process()?;
    Ok(job)
}
