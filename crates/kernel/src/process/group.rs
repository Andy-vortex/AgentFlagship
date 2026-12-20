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

use crate::containment::{KnownChildGuard, ReleaseOutcome};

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

/// Maps a [`ReleaseOutcome`] to the warning message (and optional remaining count) logged when
/// the shim did not confirm an empty subtree (design 3.2, K1a M1).
#[cfg(any(target_os = "linux", test))]
pub(crate) fn release_warning(outcome: ReleaseOutcome) -> Option<(&'static str, Option<u32>)> {
    if outcome.confirmed {
        return None;
    }
    match outcome.remaining {
        Some(remaining) => Some(("收容垫片退出时子树未清空，视为退出未确认", Some(remaining))),
        None => Some(("收容垫片未返回退出确认（Bye），视为退出未确认", None)),
    }
}

/// Pure decision for [`Tree::is_empty`] when backed by a Linux pipe shim: once the control link
/// is broken (or `List` fails / is incomplete), the tree cannot be confirmed empty (design 3.2).
#[cfg(any(target_os = "linux", test))]
pub(crate) fn shim_list_is_empty(link_broken: bool, reply: Option<&contain::common::protocol::ShimMessage>) -> bool {
    if link_broken {
        return false;
    }
    matches!(reply, Some(contain::common::protocol::ShimMessage::Members { members, complete: true }) if members.is_empty())
}

#[cfg(target_os = "linux")]
#[derive(Clone)]
enum PipeLinkState {
    Up(std::sync::mpsc::Sender<crate::containment::Request>),
    Gone,
}

/// What the link thread hands over when the CLI ends: the exit code and signal the shim reported, if any.
#[cfg(target_os = "linux")]
type PipeExit = Option<(Option<i32>, Option<i32>)>;

#[cfg(target_os = "linux")]
struct PipeShim {
    token: contain::common::Token,
    not_before: Option<contain::common::StartTime>,
    link: std::sync::Mutex<PipeLinkState>,
    exit_rx: std::sync::Mutex<Option<std::sync::mpsc::Receiver<PipeExit>>>,
    link_broken: std::sync::atomic::AtomicBool,
    released: std::sync::atomic::AtomicBool,
}

#[cfg(target_os = "linux")]
impl PipeShim {
    fn new(link: contain::linux::control::ShimLink, token: contain::common::Token, not_before: Option<contain::common::StartTime>) -> Self {
        let (requests, inbox) = std::sync::mpsc::channel::<crate::containment::Request>();
        let (report, reported) = std::sync::mpsc::channel();
        let started =
            std::thread::Builder::new().name("af-proc-shim-link".into()).spawn(move || crate::containment::link_loop(link, inbox, report));
        let (state, broken) = if started.is_ok() { (PipeLinkState::Up(requests), false) } else { (PipeLinkState::Gone, true) };
        Self {
            token,
            not_before,
            link: std::sync::Mutex::new(state),
            exit_rx: std::sync::Mutex::new(Some(reported)),
            link_broken: std::sync::atomic::AtomicBool::new(broken),
            released: std::sync::atomic::AtomicBool::new(false),
        }
    }

    fn ask(&self, message: contain::common::protocol::KernelMessage) -> Option<contain::common::protocol::ShimMessage> {
        let state = self.link.lock().unwrap_or_else(|p| p.into_inner()).clone();
        match state {
            PipeLinkState::Up(sender) => crate::containment::ask_sender(&sender, message),
            PipeLinkState::Gone => None,
        }
    }

    fn mark_broken(&self) {
        self.link_broken.store(true, std::sync::atomic::Ordering::SeqCst);
        *self.link.lock().unwrap_or_else(|p| p.into_inner()) = PipeLinkState::Gone;
    }
}

/// One contained child and its descendants.
pub struct Tree {
    #[cfg(unix)]
    pinned: contain::posix::Pinned,
    #[cfg(unix)]
    containment: Containment,
    /// Descendants seen in the child's subtree before a stop, so they can still be reached after
    /// the child is gone (they keep their identity; a reused pid fails the check).
    #[cfg(unix)]
    known: std::sync::Mutex<Vec<Identity>>,
    #[cfg(target_os = "linux")]
    shim: Option<PipeShim>,
    #[cfg(windows)]
    process: contain::windows::Process,
    #[cfg(windows)]
    job: Option<contain::windows::Job>,
    known_guard: KnownChildGuard,
}

impl std::fmt::Debug for Tree {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Tree").field("pid", &self.pid()).field("containment", &self.containment()).finish()
    }
}

#[cfg(unix)]
impl Tree {
    /// Wraps a child already pinned as the leader of its own process group (`process_group(0)`).
    pub(crate) fn from_pinned(pinned: contain::posix::Pinned, containment: Containment, known_guard: KnownChildGuard) -> Tree {
        Tree {
            pinned,
            containment,
            known: std::sync::Mutex::default(),
            #[cfg(target_os = "linux")]
            shim: None,
            known_guard,
        }
    }

    /// Wraps an authenticated Linux pipe-mode containment shim whose process is already pinned as
    /// a group leader (design 2.2, ruling M2).
    #[cfg(target_os = "linux")]
    pub(crate) fn with_pipe_shim(
        pinned: contain::posix::Pinned,
        link: contain::linux::control::ShimLink,
        token: contain::common::Token,
        known_guard: KnownChildGuard,
    ) -> Tree {
        let not_before = contain::posix::start_time(pinned.pid()).ok().flatten();
        Tree {
            pinned,
            containment: Containment::Subreaper,
            known: std::sync::Mutex::default(),
            shim: Some(PipeShim::new(link, token, not_before)),
            known_guard,
        }
    }

    pub fn pid(&self) -> u32 {
        self.pinned.pid()
    }

    pub fn containment(&self) -> Containment {
        self.containment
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
        #[cfg(target_os = "linux")]
        if let Some(shim) = &self.shim {
            let rx = shim.exit_rx.lock().unwrap_or_else(|p| p.into_inner()).take();
            match rx.and_then(|rx| rx.recv().ok()).flatten() {
                Some((code, signal)) => return Exit { code, signal },
                None => {
                    // The shim's control link dropped before reporting the CLI's exit: treat as
                    // leader anomaly (design 2.2.1), fall back to group kill and mark unconfirmed.
                    shim.mark_broken();
                    crate::logging::warn(
                        "PROC",
                        "收容垫片控制连接中途断开，改用进程组与令牌补杀并记为退出未确认",
                        serde_json::json!({ "pid": self.pid() }),
                    );
                    self.kill_shim_fallback(shim);
                    if crate::containment::wait_exit_bounded(&self.pinned, crate::containment::REAP_WAIT_LIMIT)
                        && let Ok(Some(exit)) = self.pinned.try_exit()
                    {
                        return Exit { code: exit.code, signal: exit.signal };
                    }
                    return Exit::default();
                }
            }
        }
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

    /// The polite step: `SIGTERM` to the group and to the remembered descendants (or via the
    /// Linux pipe shim's control link).
    pub fn polite(&self) -> bool {
        #[cfg(target_os = "linux")]
        if let Some(shim) = &self.shim {
            use contain::common::protocol::{KernelMessage, ShimMessage, TreeSignal};
            if let Some(ShimMessage::Signalled { signalled, .. }) = shim.ask(KernelMessage::Signal { signal: TreeSignal::Polite }) {
                return signalled > 0;
            }
            shim.mark_broken();
        }
        self.remember_descendants();
        self.send(contain::posix::Signal::Term)
    }

    /// Fallback kill when the Linux pipe shim's control link is broken or unreachable: kills the
    /// pinned process group and every live member claimed by the shim's token (matching
    /// `Contained::kill_tree` in `containment.rs`, design 2.2.1).
    #[cfg(target_os = "linux")]
    fn kill_shim_fallback(&self, shim: &PipeShim) {
        let _ = self.pinned.signal_group(contain::posix::Signal::Kill);
        let me = contain::posix::own_pid();
        let claim = contain::posix::Claim {
            subtree: None,
            group: (!self.pinned.is_reaped()).then_some(self.pinned.pid()),
            adopted_by: Some(me),
            tokens: vec![shim.token],
            not_before: shim.not_before,
            uid: Some(contain::posix::own_uid()),
            skip: vec![me],
        };
        if let Ok((members, _)) = contain::posix::members(&claim) {
            let ids: Vec<_> = members.iter().map(|m| m.id).collect();
            contain::posix::signal_all(&ids, contain::posix::Signal::Kill);
        }
    }

    /// The forced step: `SIGKILL` to the group and to every remembered descendant (or `KillTree`
    /// via the Linux pipe shim, with group + token-claim fallback if the link dropped).
    pub fn kill_all(&self) {
        #[cfg(target_os = "linux")]
        if let Some(shim) = &self.shim {
            if !shim.link_broken.load(std::sync::atomic::Ordering::SeqCst)
                && shim.ask(contain::common::protocol::KernelMessage::KillTree).is_some()
            {
                return;
            }
            shim.mark_broken();
            self.kill_shim_fallback(shim);
            return;
        }
        if self.pinned.try_exit().is_ok_and(|exit| exit.is_none()) {
            self.remember_descendants();
        }
        self.send(contain::posix::Signal::Kill);
    }

    /// `SIGSTOP`/`SIGCONT` to the tree; nothing once the child has been reaped.
    pub fn pause(&self, pause: bool) -> bool {
        #[cfg(target_os = "linux")]
        if let Some(shim) = &self.shim {
            use contain::common::protocol::{KernelMessage, ShimMessage, TreeSignal};
            let signal = if pause { TreeSignal::Pause } else { TreeSignal::Resume };
            if let Some(ShimMessage::Signalled { signalled, .. }) = shim.ask(KernelMessage::Signal { signal }) {
                return signalled > 0;
            }
            shim.mark_broken();
        }
        let signal = if pause { contain::posix::Signal::Stop } else { contain::posix::Signal::Cont };
        self.send(signal)
    }

    /// Whether nothing of the tree is left: via the Linux pipe shim's `List` when connected (a
    /// broken link or failed/incomplete `List` is never reported empty); otherwise no live process
    /// in the child's group but the child itself, and no remembered descendant still running as the
    /// same process.
    pub fn is_empty(&self) -> bool {
        #[cfg(target_os = "linux")]
        if let Some(shim) = &self.shim {
            if shim.link_broken.load(std::sync::atomic::Ordering::SeqCst) {
                return false;
            }
            let reply = shim.ask(contain::common::protocol::KernelMessage::List);
            if reply.is_none() {
                shim.mark_broken();
                return false;
            }
            return shim_list_is_empty(false, reply.as_ref());
        }
        let leader = self.pinned.pid();
        let Ok(table) = contain::posix::process_table() else { return false };
        let known = self.known().clone();
        !table
            .entries
            .iter()
            .any(|e| !e.zombie && e.pid != leader && (e.pgid == leader || known.iter().any(|id| id.pid == e.pid && id.start == e.start)))
    }

    /// Ends the pin: on Linux with a pipe shim, sends `Exit` and judges `Bye` with
    /// [`crate::containment::judge_bye`], logging a warning if undrained or missing, then reaps
    /// the shim; otherwise reaps the child directly.
    pub fn release(&self) -> ReleaseOutcome {
        #[cfg(target_os = "linux")]
        if let Some(shim) = &self.shim {
            if shim.released.swap(true, std::sync::atomic::Ordering::SeqCst) {
                return ReleaseOutcome::confirmed();
            }
            let outcome = if shim.link_broken.load(std::sync::atomic::Ordering::SeqCst) {
                self.kill_shim_fallback(shim);
                ReleaseOutcome::unconfirmed(None)
            } else {
                let answer = shim.ask(contain::common::protocol::KernelMessage::Exit);
                *shim.link.lock().unwrap_or_else(|p| p.into_inner()) = PipeLinkState::Gone;
                if answer.is_none() {
                    self.kill_shim_fallback(shim);
                }
                crate::containment::judge_bye(answer.as_ref())
            };
            if let Some((message, remaining)) = release_warning(outcome) {
                match remaining {
                    Some(remaining) => {
                        crate::logging::warn("PROC", message, serde_json::json!({ "pid": self.pid(), "remaining": remaining }))
                    }
                    None => crate::logging::warn("PROC", message, serde_json::json!({ "pid": self.pid() })),
                }
            }
            let reaped = self.reap_shim();
            if reaped && self.pinned.is_reaped() {
                self.known_guard.unregister();
            }
            crate::containment::attempt_ended(&shim.token);
            return crate::containment::apply_reap_outcome(outcome, reaped);
        }
        let _ = self.pinned.reap();
        if self.pinned.is_reaped() {
            self.known_guard.unregister();
        }
        ReleaseOutcome::confirmed()
    }

    #[cfg(target_os = "linux")]
    fn reap_shim(&self) -> bool {
        if crate::containment::wait_exit_bounded(&self.pinned, crate::containment::REAP_WAIT_LIMIT) {
            let _ = self.pinned.reap();
            return true;
        }
        let _ = self.pinned.signal_group(contain::posix::Signal::Kill);
        if crate::containment::wait_exit_bounded(&self.pinned, crate::containment::REAP_WAIT_LIMIT) {
            let _ = self.pinned.reap();
            return true;
        }
        crate::logging::warn(
            "PROC",
            "发送 SIGKILL 后收容垫片仍未在时限内退出，无法回收，视为退出未确认",
            serde_json::json!({ "pid": self.pid() }),
        );
        false
    }
}

#[cfg(unix)]
impl Drop for Tree {
    fn drop(&mut self) {
        #[cfg(target_os = "linux")]
        if let Some(shim) = &self.shim
            && !shim.released.swap(true, std::sync::atomic::Ordering::SeqCst)
        {
            *shim.link.lock().unwrap_or_else(|p| p.into_inner()) = PipeLinkState::Gone;
            crate::containment::attempt_ended(&shim.token);
        }
        // Reap an exited child that was never released; a running one is left alone (the caller
        // ends it first, see `KillOnDrop` in mod.rs). Only unregister from `KNOWN` once reaped.
        if !self.pinned.is_reaped() && matches!(self.pinned.try_exit(), Ok(Some(_))) {
            let _ = self.pinned.reap();
        }
        if !self.pinned.is_reaped() {
            self.known_guard.disarm();
        }
    }
}

#[cfg(windows)]
impl Tree {
    /// Takes a child started with `CREATE_SUSPENDED` when `job` is given: puts it into the Job and
    /// resumes it. Without a Job (it could not be created), or if the child cannot be put into it,
    /// the tree is degraded and the child is resumed as it is.
    pub(crate) fn adopt(
        child: &std::process::Child,
        job: Option<contain::windows::Job>,
        known_guard: KnownChildGuard,
    ) -> Result<Tree, (io::Error, KnownChildGuard)> {
        use std::os::windows::io::AsHandle;
        let process = match contain::windows::Process::duplicate(child.as_handle()) {
            Ok(process) => process,
            Err(error) => return Err((error, known_guard)),
        };
        let Some(job) = job else { return Ok(Tree { process, job: None, known_guard }) };
        match job.assign(&process) {
            Ok(()) => {
                if let Err(error) = process.resume_suspended() {
                    let _ = job.terminate(contain::windows::TERMINATED_EXIT_CODE);
                    return Err((error, known_guard));
                }
                Ok(Tree { process, job: Some(job), known_guard })
            }
            Err(error) => {
                crate::logging::warn(
                    "PROC",
                    "子进程无法放入作业对象，退回快照方式收容",
                    serde_json::json!({ "pid": process.pid(), "error": error.to_string() }),
                );
                if let Err(resume_err) = process.resume_suspended() {
                    return Err((resume_err, known_guard));
                }
                Ok(Tree { process, job: None, known_guard })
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

    /// Nothing to reap on Windows; unregisters from `KNOWN` immediately (and `KnownChildGuard`
    /// guarantees unregistration on drop as well).
    pub fn release(&self) -> ReleaseOutcome {
        self.known_guard.unregister();
        ReleaseOutcome::confirmed()
    }
}

/// Waits until [`Tree::is_empty`] or `limit`; `true` once empty. Checks at once, then after
/// 1, 2, 4 … 20 ms: right after a normal exit the tree is usually empty already (Windows: a quick
/// `QueryInformationJobObject`), so a normal exit costs no fixed wait and starts no process.
/// Each check runs on tokio's blocking pool so Linux shim `List` requests never block a worker.
pub async fn wait_empty(tree: &std::sync::Arc<Tree>, limit: Duration) -> bool {
    let start = tokio::time::Instant::now();
    let mut pause = Duration::from_millis(1);
    loop {
        let check_tree = tree.clone();
        let empty = tokio::task::spawn_blocking(move || check_tree.is_empty()).await.unwrap_or(false);
        if empty {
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

    #[test]
    fn release_outcome_maps_to_expected_warning() {
        assert_eq!(release_warning(ReleaseOutcome::confirmed()), None);
        assert_eq!(release_warning(ReleaseOutcome::unconfirmed(Some(2))), Some(("收容垫片退出时子树未清空，视为退出未确认", Some(2))));
        assert_eq!(release_warning(ReleaseOutcome::unconfirmed(None)), Some(("收容垫片未返回退出确认（Bye），视为退出未确认", None)));
    }

    #[test]
    fn shim_list_is_empty_never_confirms_when_broken_or_incomplete() {
        use contain::common::Identity;
        use contain::common::protocol::ShimMessage;

        let empty_complete = ShimMessage::Members { members: Vec::new(), complete: true };
        let empty_incomplete = ShimMessage::Members { members: Vec::new(), complete: false };
        let non_empty = ShimMessage::Members { members: vec![Identity { pid: 42, start: contain::common::StartTime(1) }], complete: true };
        let wrong_reply = ShimMessage::Bye { code: 0, drained: true, remaining: 0 };

        assert!(shim_list_is_empty(false, Some(&empty_complete)));
        assert!(!shim_list_is_empty(true, Some(&empty_complete)));
        assert!(!shim_list_is_empty(false, Some(&empty_incomplete)));
        assert!(!shim_list_is_empty(false, Some(&non_empty)));
        assert!(!shim_list_is_empty(false, Some(&wrong_reply)));
        assert!(!shim_list_is_empty(false, None));
        assert!(!shim_list_is_empty(true, None));
    }
}
