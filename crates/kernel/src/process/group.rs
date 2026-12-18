//! The process layer's view of containment: a thin layer over the `contain` crate, which holds
//! every system call that ends or signals a process (design `stage1-process-containment.md` 2.0,
//! 5; this crate keeps `#![forbid(unsafe_code)]`).
//!
//! A [`Tree`] is one child of the process layer together with everything it started:
//!
//! - **Windows**: the child is created suspended, put into its own kill-on-close Job Object and
//!   only then resumed, so every descendant is in the Job (grandchildren whose parent already
//!   exited, detached and new-console processes included). Ending the tree is `TerminateJobObject`;
//!   no process id is involved. If no Job can be set up the tree is degraded: it is ended through a
//!   pinned snapshot walk (`contain::windows::degraded`) and a warning is logged.
//! - **POSIX**: the child leads its own process group and is pinned (`waitid … WNOWAIT`, reaped only
//!   in [`Tree::release`]), so the group id cannot be reused while the layer may still signal it,
//!   even after the child exited. Before a stop the child's live subtree is listed, which also
//!   finds descendants that left the group with `setsid`; those are signalled one by one after an
//!   identity check (pidfd on Linux, start time on macOS). A process found only by its directory is
//!   never signalled (design 6).
//!
//! [`signal`] keeps the old pid-based entry point for the terminal manager (`pty.rs`) until its
//! own containment replaces it; it too only acts through `contain`'s identity-checked types.

use std::io;
use std::time::Duration;

#[cfg(unix)]
use contain::common::Identity;
use contain::common::{Containment, Pid};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sig {
    Terminate,
    Kill,
    Pause,
    Resume,
}

/// How the child itself ended.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Exit {
    /// Exit code; `None` when a signal ended it or the status could not be read.
    pub code: Option<i32>,
    /// POSIX signal that ended it.
    pub signal: Option<i32>,
}

/// A pid that may be signalled: never 0 or 1 (0 would be the kernel's own group, 1 init).
fn usable(pid: u32) -> Option<Pid> {
    i32::try_from(pid).ok().filter(|p| *p > 1).map(|p| p as Pid)
}

/// One contained child and its descendants.
pub struct Tree {
    #[cfg(unix)]
    pinned: contain::posix::Pinned,
    /// Descendants seen in the child's subtree before a stop, so they can still be reached after
    /// the child is gone (they keep their identity; a reused pid fails the check).
    #[cfg(unix)]
    known: std::sync::Mutex<Vec<Identity>>,
    #[cfg(windows)]
    process: contain::windows::Process,
    #[cfg(windows)]
    job: Option<contain::windows::Job>,
}

impl std::fmt::Debug for Tree {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Tree").field("pid", &self.pid()).field("containment", &self.containment()).finish()
    }
}

#[cfg(unix)]
impl Tree {
    /// Pins a child that was started as the leader of its own process group (`process_group(0)`).
    /// Call it right after the spawn; nothing else may wait for this child.
    pub fn pin_group_leader(pid: u32) -> io::Result<Tree> {
        Ok(Tree { pinned: contain::posix::Pinned::group_leader(pid)?, known: std::sync::Mutex::default() })
    }

    pub fn pid(&self) -> u32 {
        self.pinned.pid()
    }

    pub fn containment(&self) -> Containment {
        Containment::Group
    }

    fn known(&self) -> std::sync::MutexGuard<'_, Vec<Identity>> {
        self.known.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Lists the child's live subtree and remembers it. Only useful while the child runs: once it
    /// exited its children belong to someone else and cannot be told from strangers.
    pub fn remember_descendants(&self) {
        let claim = contain::posix::Claim { subtree: Some(self.pinned.pid()), skip: vec![contain::posix::own_pid()], ..Default::default() };
        if let Ok((found, _)) = contain::posix::members(&claim) {
            let mut known = self.known();
            for member in found {
                if !known.contains(&member.id) {
                    known.push(member.id);
                }
            }
        }
    }

    /// Test hook: remember `id` as if a scan had found it in the subtree.
    #[cfg(test)]
    pub fn remember(&self, id: Identity) {
        self.known().push(id);
    }

    /// Blocks until the child exits, without reaping it.
    pub fn wait_exit(&self) -> Exit {
        match self.pinned.wait_exit() {
            Ok(exit) => Exit { code: exit.code, signal: exit.signal },
            Err(_) => Exit::default(),
        }
    }

    fn send(&self, signal: contain::posix::Signal) -> bool {
        let group = self.pinned.signal_group(signal).unwrap_or(false);
        let known = self.known().clone();
        let (reached, _) = contain::posix::signal_all(&known, signal);
        group || reached > 0
    }

    /// The polite step: `SIGTERM` to the group and to the remembered descendants.
    pub fn polite(&self) -> bool {
        self.remember_descendants();
        self.send(contain::posix::Signal::Term)
    }

    /// The forced step: `SIGKILL` to the group and to every remembered descendant.
    pub fn kill_all(&self) {
        if self.pinned.try_exit().is_ok_and(|exit| exit.is_none()) {
            self.remember_descendants();
        }
        self.send(contain::posix::Signal::Kill);
    }

    /// `SIGSTOP`/`SIGCONT` to the group; nothing once the child has been reaped.
    pub fn pause(&self, pause: bool) -> bool {
        let signal = if pause { contain::posix::Signal::Stop } else { contain::posix::Signal::Cont };
        self.send(signal)
    }

    /// Whether nothing of the tree is left: no live process in the child's group but the child
    /// itself, and no remembered descendant still running as the same process.
    pub fn is_empty(&self) -> bool {
        let leader = self.pinned.pid();
        let Ok(table) = contain::posix::process_table() else { return false };
        let known = self.known().clone();
        !table
            .entries
            .iter()
            .any(|e| !e.zombie && e.pid != leader && (e.pgid == leader || known.iter().any(|id| id.pid == e.pid && id.start == e.start)))
    }

    /// Ends the pin: reaps the child. Signals through this tree are refused afterwards.
    pub fn release(&self) {
        let _ = self.pinned.reap();
    }
}

#[cfg(unix)]
impl Drop for Tree {
    fn drop(&mut self) {
        // Reap an exited child that was never released; a running one is left alone (the caller
        // ends it first, see `KillOnDrop` in mod.rs).
        if !self.pinned.is_reaped() && matches!(self.pinned.try_exit(), Ok(Some(_))) {
            let _ = self.pinned.reap();
        }
    }
}

#[cfg(windows)]
impl Tree {
    /// Takes a child started with `CREATE_SUSPENDED` when `job` is given: puts it into the Job and
    /// resumes it. Without a Job (it could not be created), or if the child cannot be put into it,
    /// the tree is degraded and the child is resumed as it is.
    pub fn adopt(child: &std::process::Child, job: Option<contain::windows::Job>) -> io::Result<Tree> {
        use std::os::windows::io::AsHandle;
        let process = contain::windows::Process::duplicate(child.as_handle())?;
        let Some(job) = job else { return Ok(Tree { process, job: None }) };
        match job.assign(&process) {
            Ok(()) => {
                if let Err(error) = process.resume_suspended() {
                    let _ = job.terminate(contain::windows::TERMINATED_EXIT_CODE);
                    return Err(error);
                }
                Ok(Tree { process, job: Some(job) })
            }
            Err(error) => {
                crate::logging::warn(
                    "PROC",
                    "子进程无法放入作业对象，退回快照方式收容",
                    serde_json::json!({ "pid": process.pid(), "error": error.to_string() }),
                );
                process.resume_suspended()?;
                Ok(Tree { process, job: None })
            }
        }
    }

    pub fn pid(&self) -> u32 {
        self.process.pid()
    }

    pub fn containment(&self) -> Containment {
        if self.job.is_some() { Containment::Job } else { Containment::Degraded }
    }

    /// Nothing to remember: the Job holds every descendant.
    pub fn remember_descendants(&self) {}

    /// Blocks until the child exits.
    pub fn wait_exit(&self) -> Exit {
        while !self.process.wait(Duration::from_secs(3600)) {}
        let code = self.process.exit_code().ok().flatten().map(|code| code as i32);
        Exit { code, signal: None }
    }

    /// No polite step on Windows: console programs ignore a close request and the layer's
    /// children have no window (design 1.3 item 3). Returns `false`.
    pub fn polite(&self) -> bool {
        false
    }

    /// Ends every process of the tree: the whole Job, or (degraded) the pinned snapshot walk.
    pub fn kill_all(&self) {
        match &self.job {
            Some(job) => {
                let _ = job.terminate(contain::windows::TERMINATED_EXIT_CODE);
            }
            None => {
                let _ = contain::windows::degraded::kill_tree(&self.process);
            }
        }
    }

    /// No pause on Windows (platforms.md item 16).
    pub fn pause(&self, _pause: bool) -> bool {
        false
    }

    /// Whether nothing of the tree is left. Degraded: only the child itself can be checked.
    pub fn is_empty(&self) -> bool {
        match &self.job {
            Some(job) => job.is_empty().unwrap_or(false),
            None => !self.process.is_running(),
        }
    }

    /// Nothing to reap on Windows; the handles close when the tree is dropped (and a Job that still
    /// held anything ends it then).
    pub fn release(&self) {}
}

/// Waits until [`Tree::is_empty`] or `limit`; `true` once empty. Checks at once, then after
/// 1, 2, 4 … 20 ms: right after a normal exit the tree is usually empty already (Windows: a quick
/// `QueryInformationJobObject`), so a normal exit costs no fixed wait and starts no process.
pub async fn wait_empty(tree: &Tree, limit: Duration) -> bool {
    let start = tokio::time::Instant::now();
    let mut pause = Duration::from_millis(1);
    loop {
        if tree.is_empty() {
            return true;
        }
        if start.elapsed() >= limit {
            return false;
        }
        tokio::time::sleep(pause).await;
        pause = (pause * 2).min(Duration::from_millis(20));
    }
}

/// Signals the terminal child `pid` and its group (the old entry point, kept for `pty.rs` until the
/// terminal manager has its own containment). The terminal manager keeps the child's handle (or,
/// on POSIX, the child unreaped while it may call this), so `pid` still names its child.
///
/// - POSIX: every live member of the process group `pid` (with `fallback`, `pid` itself when the
///   group is empty) is identity-checked and signalled one by one.
/// - Windows: `Kill` ends `pid` and the descendants a pinned snapshot walk still connects to it;
///   there is no polite step and no pause. Returns whether something was signalled.
#[cfg(unix)]
pub fn signal(pid: u32, sig: Sig, fallback: bool) -> bool {
    use contain::posix::Signal;
    let Some(pid) = usable(pid) else { return false };
    let signal = match sig {
        Sig::Terminate => Signal::Term,
        Sig::Kill => Signal::Kill,
        Sig::Pause => Signal::Stop,
        Sig::Resume => Signal::Cont,
    };
    let Ok(table) = contain::posix::process_table() else { return false };
    let mut targets: Vec<Identity> = table.entries.iter().filter(|e| e.pgid == pid && !e.zombie).map(|e| e.identity()).collect();
    if targets.is_empty() && fallback {
        targets.extend(table.entries.iter().filter(|e| e.pid == pid && !e.zombie).map(|e| e.identity()));
    }
    contain::posix::signal_all(&targets, signal).0 > 0
}

#[cfg(windows)]
pub fn signal(pid: u32, sig: Sig, _fallback: bool) -> bool {
    let Some(pid) = usable(pid) else { return false };
    if sig != Sig::Kill {
        return false;
    }
    let Ok(root) = contain::windows::Process::open(pid) else { return false };
    contain::windows::degraded::kill_tree(&root).is_ok_and(|done| done.iter().any(|kill| kill.result.is_ok()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_kernels_own_group_and_init_are_never_signalled() {
        assert_eq!(usable(0), None);
        assert_eq!(usable(1), None);
        assert_eq!(usable(u32::MAX), None);
        assert_eq!(usable(1234), Some(1234));
        assert!(!signal(0, Sig::Kill, true));
        assert!(!signal(1, Sig::Terminate, true));
    }
}
