//! Terminals for worker CLIs (the `PtyManager` of packages/kernel/src/pty/pty-manager.ts):
//! create, write, resize, pause, stop, exit notice, bounded scrollback, and `PTY_DATA` events
//! that the hub filters by session (ws.md).
//!
//! Built on `portable-pty` (forkpty on POSIX, ConPTY on Windows). It uses the process layer's
//! rules: the same environment filter, the same program resolution (an npm `.cmd` shim runs as
//! `node <script>`; any other batch file is refused here, because a terminal cannot use the
//! checked `cmd.exe` command line), no shell.
//!
//! Every terminal is contained (design `stage1-process-containment.md` 2, 3.2, 5; the platform
//! work is in `containment.rs`): on Windows and Linux the terminal runs the containment shim,
//! which starts the CLI (Windows: inside a kill-on-close Job; Linux: as a subreaper connected back
//! to the kernel); on macOS the CLI runs directly. The started process is pinned: its pid is never
//! reaped (POSIX) or its handle is held (Windows) until the terminal is released, so no signal
//! can reach a reused pid.
//!
//! Two events end a terminal:
//!
//! - [`PtyEvent::LeaderExited`]: the leader (the CLI) has exited. Nothing is released yet; the
//!   tree may still have members.
//! - [`PtyEvent::Exit`]: the tree was confirmed empty (or, after [`contain::common::EXIT_CONFIRM_LIMIT`]
//!   of trying, given up: [`PtyExit::abandoned`]), the containment released, the output drained
//!   and the terminal closed. `stop`, `wait` and [`Watched::wait`] return at this point.
//!
//! Between the two the terminal confirms (design 3.2): kill the whole tree, list it, wait up to
//! [`CONFIRM_QUICK`]; while members remain, kill and list again every
//! [`contain::common::EXIT_CONFIRM_RETRY`]. The state is published as [`Confirmation`].
//!
//! Pausing stops every process of the tree from running until it is resumed ([`Contained::pause`]);
//! what it cannot stop is an answer ([`Halted::Failed`]), never a success. The time limit counts how
//! long the tree ran ([`Pauses`]).
//!
//! Stopping: the polite step (POSIX `SIGTERM` to the tree; Windows `\x03` on the terminal), `grace`,
//! then the forced step for the whole tree until the leader exits. A paused tree gets the forced step
//! at once: it does not run again, not even to say goodbye.

use std::collections::HashMap;
use std::ffi::OsString;
use std::io::{Read, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use contain::common::Containment;
use contain::common::protocol::TreeSignal;
use portable_pty::{CommandBuilder, MasterPty, PtySize, native_pty_system};
use serde_json::json;
use tokio::sync::{oneshot, watch};

use crate::containment::{self, Check, Contained, Halt, LeaderExit, Partly};
use crate::logging;
use crate::numbers::Numbers;
use crate::process::output::{Tail, Utf8Stream};
use crate::process::resolve::Launch;
use crate::process::{self, Env, KILL_GRACE, env::EnvPatch};

/// Scrollback kept per terminal, in characters (the orchestrator keeps the same 32 000-character
/// tail of a worker's output, ops-workers.ts).
pub const SCROLLBACK_CHARS: usize = 32_000;
const DRAIN_AFTER_EXIT: Duration = Duration::from_secs(2);
/// How long the first confirmation waits for the system to remove killed members (design 3.2
/// `CONFIRM_QUICK`).
pub const CONFIRM_QUICK: Duration = Duration::from_secs(1);
const CHECK_EVERY: Duration = Duration::from_millis(100);
/// Reason while members of an exited leader survive the kills (design 3.2).
pub const EXIT_UNCONFIRMED: &str = "执行器已退出，但仍有子进程未结束";
/// The same when nobody is seen to survive, and it cannot be said either that nobody does.
pub const EXIT_UNSURE: &str = "执行器已退出，但还没能确认它启动的进程都结束了";
/// Why an exit is not confirmed, for whom the last list named.
pub(crate) fn exit_reason(pids: &[u32]) -> &'static str {
    if pids.is_empty() { EXIT_UNSURE } else { EXIT_UNCONFIRMED }
}
/// Reason while a stopped leader does not exit (design 3.3).
pub const STOP_UNCONFIRMED: &str = "请求停止后执行器仍未退出";

/// Typed input as a Windows pseudoconsole should get it. ConPTY reads input as key presses: only
/// a carriage return is the Enter key, while a line feed is Ctrl+Enter, which ends no line, so a
/// program reading whole lines never sees input that ends in `\n` (a POSIX terminal ends a line on
/// either). Each line break (`\r\n`, or a lone `\n`) becomes `\r`, as a terminal's own Enter key and
/// paste send it.
fn enter_keys(data: &str) -> std::borrow::Cow<'_, str> {
    if !data.contains('\n') {
        return std::borrow::Cow::Borrowed(data);
    }
    std::borrow::Cow::Owned(data.replace("\r\n", "\r").replace('\n', "\r"))
}

/// ConPTY's cursor position question (DSR) and the kernel's answer: row 1, column 1.
const CURSOR_QUERY: &[u8] = b"\x1b[6n";
const CURSOR_ANSWER: &[u8] = b"\x1b[1;1R";

/// portable-pty creates the Windows pseudoconsole with `PSEUDOCONSOLE_INHERIT_CURSOR`, so ConPTY
/// first asks the terminal where the cursor is and renders none of the child's output until it is
/// answered: a terminal nobody answers looks hung (no output, and a child blocked writing to it
/// never exits). The kernel answers that first question itself and keeps it out of the output.
/// It is ConPTY's own, because ConPTY renders nothing of the child's before it has the answer;
/// later questions come from the program and pass to the viewer like any other output.
struct FirstCursorQuery {
    done: bool,
    held: Vec<u8>,
}

impl FirstCursorQuery {
    fn new(active: bool) -> FirstCursorQuery {
        FirstCursorQuery { done: !active, held: Vec::new() }
    }

    /// The output to pass on, and whether this chunk completed the question.
    fn filter<'a>(&mut self, chunk: &'a [u8]) -> (std::borrow::Cow<'a, [u8]>, bool) {
        if self.done {
            return (chunk.into(), false);
        }
        self.held.extend_from_slice(chunk);
        if let Some(at) = self.held.windows(CURSOR_QUERY.len()).position(|w| w == CURSOR_QUERY) {
            self.done = true;
            let mut out = std::mem::take(&mut self.held);
            out.drain(at..at + CURSOR_QUERY.len());
            return (out.into(), true);
        }
        // Hold back only an end that could still become the question.
        let keep = (1..CURSOR_QUERY.len()).rev().find(|&n| self.held.ends_with(&CURSOR_QUERY[..n])).unwrap_or(0);
        let out: Vec<u8> = self.held.drain(..self.held.len() - keep).collect();
        (out.into(), false)
    }

    /// Whatever is still held back when the output ends.
    fn finish(&mut self) -> Vec<u8> {
        self.done = true;
        std::mem::take(&mut self.held)
    }
}

pub struct PtySpec {
    /// Terminal id: the worker thread id that `PTY_INPUT`/`PTY_RESIZE`/`PTY_DATA` name.
    pub id: String,
    pub session_id: String,
    pub program: String,
    pub args: Vec<String>,
    pub cwd: PathBuf,
    pub env: EnvPatch,
    pub cols: u16,
    pub rows: u16,
    pub time_limit: Option<Duration>,
    pub grace: Duration,
}

impl PtySpec {
    pub fn new(
        id: impl Into<String>,
        session_id: impl Into<String>,
        program: impl Into<String>,
        args: Vec<String>,
        cwd: impl Into<PathBuf>,
    ) -> PtySpec {
        PtySpec {
            id: id.into(),
            session_id: session_id.into(),
            program: program.into(),
            args,
            cwd: cwd.into(),
            env: Vec::new(),
            cols: 120,
            rows: 32,
            time_limit: None,
            grace: KILL_GRACE,
        }
    }
}

/// How a terminal ended. In [`PtyEvent::LeaderExited`] only the leader's part is final
/// (`abandoned` and `survivors` are still empty); in [`PtyEvent::Exit`] all of it.
#[derive(Debug, Clone, Default)]
pub struct PtyExit {
    pub code: Option<u32>,
    pub signal: Option<String>,
    pub timed_out: bool,
    pub stopped: bool,
    /// What contained the tree (`exitConfirmation.containment`, design 4.2).
    pub containment: Option<Containment>,
    /// The tree could not be confirmed empty within [`contain::common::EXIT_CONFIRM_LIMIT`] (or the
    /// confirmation was cut short with `abandon`); the terminal was released anyway.
    pub abandoned: bool,
    /// Members still seen when the terminal was abandoned (reporting only).
    pub survivors: Vec<u32>,
    /// The CLI never started because containment could not be set up (Linux: "收容垫片未连上").
    pub setup_failed: Option<String>,
}

/// Where a terminal is in the exit confirmation of design 3.2.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Confirmation {
    /// The leader runs.
    #[default]
    Running,
    /// The leader exited; the tree was killed and is being listed.
    Confirming,
    /// Members survive (or a stopped leader does not exit); killed and listed again every
    /// [`contain::common::EXIT_CONFIRM_RETRY`]. `since_ms` is when this state was entered (epoch ms).
    Unconfirmed { since_ms: i64, reason: String, pids: Vec<u32> },
    /// The tree is gone.
    Confirmed,
    /// The leader is gone. The start was degraded, so nobody can tell whether whatever it started is.
    LeaderOnly,
    /// Given up after [`contain::common::EXIT_CONFIRM_LIMIT`] or on request; `pids` survived.
    Abandoned { reason: String, pids: Vec<u32> },
}

pub enum PtyEvent {
    Data {
        id: String,
        session_id: String,
        data: String,
    },
    /// The leader exited; the tree is not confirmed yet and the terminal still exists.
    LeaderExited {
        id: String,
        session_id: String,
        exit: Arc<PtyExit>,
    },
    /// The terminal is over: tree confirmed (or abandoned), released, output drained, closed.
    Exit {
        id: String,
        session_id: String,
        exit: Arc<PtyExit>,
    },
}

pub type PtyEvents = Arc<dyn Fn(PtyEvent) + Send + Sync>;

#[derive(Debug)]
pub enum PtyError {
    Exists,
    CommandLineTooLong(crate::process::cmdline::TooLong),
    /// No file could be opened any more; the words for the user.
    NoOpenFiles(String),
    Spawn(String),
}

impl PtyError {
    /// `what` did not work. The alternate form of an `anyhow` error has the system's own error at its end.
    fn failed(what: &str, error: impl std::fmt::Display) -> PtyError {
        let text = format!("{what}: {error:#}");
        match crate::open_files::reason(&text) {
            Some(reason) => {
                logging::warn("PTY", "打开的文件到了上限，执行器没有启动", json!({ "error": text }));
                PtyError::NoOpenFiles(reason)
            }
            None => PtyError::Spawn(format!("{what}: {error}")),
        }
    }
}

impl std::fmt::Display for PtyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PtyError::Exists => write!(f, "这个终端已经在运行"),
            PtyError::CommandLineTooLong(t) => f.write_str(&t.measured()),
            PtyError::Spawn(message) | PtyError::NoOpenFiles(message) => write!(f, "{message}"),
        }
    }
}

/// What became of a line typed for a member ([`PtyManager::type_line`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Typed {
    /// The member's process ran before and after the write. It has the line; whether it read or followed
    /// it, nobody here can know.
    HandedOver,
    /// Written, but the process has exited since: it may have read the line first, or not.
    LeftMeanwhile,
    /// The process had exited, or was being stopped. Nothing was written.
    Ended,
    /// It was no longer wanted when its turn came. Nothing was written.
    TooLate,
    /// The process runs, but its input is closed or the write failed.
    InputClosed,
    /// There is no such terminal.
    NoTerminal,
    /// Another run than the one that is meant is at work. Nothing was written.
    OtherRun,
}

/// What became of [`PtyManager::pause`] or [`PtyManager::resume`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Halted {
    Done,
    /// It was so before.
    Already,
    /// The process had exited, or is being stopped.
    Ended,
    /// There is no such terminal.
    NoTerminal,
    /// Not done, and why: a tree that could not be paused goes on running, all of it, and one that could not be
    /// resumed is as it was.
    Failed(String),
    /// Some of it stand and the others run ([`Halt::Partly`]).
    Partly(Partly),
}

/// One run of a member: the process behind its terminal at one time. A member that is tried again, or whose task is
/// given back or taken up by a kernel that was started anew, has another one.
#[derive(Clone)]
pub struct Run {
    /// Names this run and no other one, of whatever kernel.
    pub name: String,
    /// Held while a line is typed for it.
    pub numbers: Arc<tokio::sync::Mutex<Numbers>>,
}

/// Whom a line is meant for.
#[derive(Clone, Debug)]
pub enum Meant {
    /// Whoever is at work when its turn comes.
    Whoever,
    /// The run of this name; `None`: the sender saw nobody at work, and nobody gets it.
    Run(Option<String>),
}

/// When the tree was paused, for its time limit and for whoever looks at it.
#[derive(Clone, Copy, Debug, Default)]
struct Pauses {
    /// It is paused, since then.
    since: Option<(tokio::time::Instant, i64)>,
    /// How long the pauses before that one were, all together.
    before: Duration,
}

impl Pauses {
    /// How much of the pauses lay before `started`.
    fn until(&self, started: tokio::time::Instant) -> Duration {
        self.before + self.since.map_or(Duration::ZERO, |(since, _)| started.saturating_duration_since(since))
    }

    /// Those from `earlier` on only.
    fn after(self, earlier: Duration) -> Pauses {
        Pauses { before: self.before.saturating_sub(earlier), ..self }
    }

    /// How long it has run since `started`.
    fn ran(&self, started: tokio::time::Instant, now: tokio::time::Instant) -> Duration {
        self.since.map_or(now, |(since, _)| since).saturating_duration_since(started).saturating_sub(self.before)
    }
}

/// Returns once the tree has run for `limit` since `started` (now); that moment moves on by every pause from then on,
/// and does not come during one.
async fn has_run(limit: Duration, started: tokio::time::Instant, mut pauses: watch::Receiver<Pauses>) {
    let earlier = pauses.borrow().until(started);
    loop {
        let so_far = pauses.borrow_and_update().after(earlier);
        if so_far.ran(started, tokio::time::Instant::now()) >= limit {
            return;
        }
        let end = started.checked_add(limit).and_then(|end| end.checked_add(so_far.before));
        let limit_comes = async {
            match end.filter(|_| so_far.since.is_none()) {
                Some(end) => tokio::time::sleep_until(end).await,
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            _ = limit_comes => {}
            Ok(()) = pauses.changed() => {}
        }
    }
}

struct Terminal {
    run: Run,
    session_id: String,
    pid: Option<u32>,
    contained: Arc<Contained>,
    /// Closed (`None`) once the terminal was released and its output drained.
    master: Mutex<Option<Box<dyn MasterPty + Send>>>,
    writer: Mutex<Option<Box<dyn Write + Send>>>,
    /// The output reader has ended.
    output_ended: AtomicBool,
    input_closed_logged: AtomicBool,
    /// Held while the tree is paused or resumed, so that the two never overlap.
    pausing: Mutex<()>,
    pauses: watch::Sender<Pauses>,
    /// Only a part of it stands: then it is not paused, and what it runs counts for its limit. Set with `pausing` held.
    partly: Mutex<Option<Partly>>,
    scrollback: Mutex<Tail>,
    stop: Mutex<Option<oneshot::Sender<()>>>,
    leader: watch::Receiver<Option<Arc<PtyExit>>>,
    confirmation: watch::Receiver<Confirmation>,
    #[cfg(test)]
    confirmation_tx: watch::Sender<Confirmation>,
    abandon: watch::Sender<bool>,
    done: watch::Receiver<Option<Arc<PtyExit>>>,
}

impl Terminal {
    /// Whether the CLI has exited, also when the exit was not announced yet.
    fn leader_left(&self) -> bool {
        self.leader.borrow().is_some() || self.done.borrow().is_some() || self.contained.leader_left()
    }

    /// Whether the CLI has exited or is being stopped.
    fn is_over(&self) -> bool {
        self.leader_left() || lock(&self.stop).is_none()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ConfirmTiming {
    pub quick: Duration,
    pub retry: Duration,
    pub limit: Duration,
}

impl ConfirmTiming {
    pub(crate) const DEFAULT: ConfirmTiming =
        ConfirmTiming { quick: CONFIRM_QUICK, retry: contain::common::EXIT_CONFIRM_RETRY, limit: contain::common::EXIT_CONFIRM_LIMIT };
}

#[cfg(test)]
pub(crate) type CheckHook = Arc<dyn Fn(&containment::Check) -> containment::Check + Send + Sync>;

#[cfg(test)]
#[derive(Clone, Default)]
pub(crate) struct TestHooks {
    /// Replaces the result of each member check (receives the real result, returns the one to use).
    pub check: Option<CheckHook>,
    /// When true, skips forced kills inside `stop_terminal`.
    pub skip_kill: Option<Arc<AtomicBool>>,
    /// Runs in `type_line` between the write and the second look at the process.
    pub after_typing: Option<Arc<dyn Fn() + Send + Sync>>,
    /// Asked before a pause (`true`) or resume: why it fails.
    pub halt: Option<Arc<dyn Fn(bool) -> Option<Halt> + Send + Sync>>,
}

#[cfg(test)]
type Hooks = TestHooks;

#[cfg(not(test))]
#[derive(Clone, Copy, Default)]
struct Hooks;

#[cfg(test)]
fn apply_check_hook(hooks: &Hooks, result: Check) -> Check {
    match &hooks.check {
        Some(f) => f(&result),
        None => result,
    }
}

#[cfg(not(test))]
fn apply_check_hook(_hooks: &Hooks, result: Check) -> Check {
    result
}

#[cfg(test)]
fn should_skip_kill(hooks: &Hooks) -> bool {
    hooks.skip_kill.as_ref().is_some_and(|flag| flag.load(Ordering::SeqCst))
}

#[cfg(not(test))]
fn should_skip_kill(_hooks: &Hooks) -> bool {
    false
}

#[derive(Clone)]
pub struct PtyManager {
    terminals: Arc<Mutex<HashMap<String, Arc<Terminal>>>>,
    events: PtyEvents,
    timing: ConfirmTiming,
    #[cfg(test)]
    hooks: TestHooks,
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|p| p.into_inner())
}

/// Runs a containment call on a blocking thread.
async fn blocking<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> Option<T> {
    tokio::task::spawn_blocking(work).await.ok()
}

async fn kill_tree(contained: &Arc<Contained>) {
    let contained = contained.clone();
    let _ = blocking(move || contained.kill_tree()).await;
}

async fn check(contained: &Arc<Contained>) -> Check {
    let contained = contained.clone();
    blocking(move || contained.check()).await.unwrap_or_default()
}

async fn signal(contained: &Arc<Contained>, sig: TreeSignal) -> bool {
    let contained = contained.clone();
    blocking(move || contained.signal(sig)).await.unwrap_or(false)
}

fn exit_of(leader: &LeaderExit, stopped: bool, timed_out: bool, containment: Containment) -> PtyExit {
    PtyExit {
        code: leader.code,
        signal: leader.signal.clone(),
        timed_out,
        stopped,
        containment: Some(containment),
        abandoned: false,
        survivors: Vec::new(),
        setup_failed: leader.setup_failed.clone(),
    }
}

impl PtyManager {
    pub fn new(events: PtyEvents) -> PtyManager {
        PtyManager {
            terminals: Arc::default(),
            events,
            timing: ConfirmTiming::DEFAULT,
            #[cfg(test)]
            hooks: TestHooks::default(),
        }
    }

    #[cfg(test)]
    pub(crate) fn with_test_tuning(events: PtyEvents, timing: ConfirmTiming, hooks: TestHooks) -> PtyManager {
        PtyManager { terminals: Arc::default(), events, timing, hooks }
    }

    /// Starts `spec` in a new terminal. Output arrives as `PtyEvent::Data`; the leader's exit as
    /// `PtyEvent::LeaderExited`; the end as `PtyEvent::Exit`, once the tree is confirmed gone (or
    /// abandoned) and the terminal is closed.
    pub fn create(&self, spec: PtySpec) -> Result<Option<u32>, PtyError> {
        self.start(spec).map(|(pid, _)| pid)
    }

    /// Starts `spec` like `create` and keeps a handle to wait for its exit and output, which
    /// stays usable after the terminal has left the manager.
    pub fn create_watched(&self, spec: PtySpec) -> Result<(Option<u32>, Watched), PtyError> {
        self.start(spec).map(|(pid, terminal)| (pid, Watched(terminal)))
    }

    fn start(&self, spec: PtySpec) -> Result<(Option<u32>, Arc<Terminal>), PtyError> {
        if lock(&self.terminals).contains_key(&spec.id) {
            return Err(PtyError::Exists);
        }
        let mut env = process::child_env(&Env::Worker(spec.env.clone()));
        if process::env::lookup(&env, "TERM", cfg!(windows)).is_none() {
            env.push(("TERM".into(), "xterm-256color".into()));
        }
        let (program, mut args): (OsString, Vec<OsString>) =
            match process::launch_for(&spec.program, &env).map_err(|e| PtyError::Spawn(e.to_string()))? {
                Launch::Direct(path) => (path.into_os_string(), Vec::new()),
                Launch::Node { node, script } => (node.into_os_string(), vec![script.into_os_string()]),
                Launch::Batch(path) => {
                    return Err(PtyError::Spawn(format!("终端里无法安全启动批处理文件: {}", path.display())));
                }
            };
        args.extend(spec.args.iter().map(OsString::from));
        let plan = containment::begin(program.clone(), args.clone()).map_err(|e| PtyError::failed("无法准备进程收容", e))?;
        #[cfg(windows)]
        {
            let check = |p: &OsString, a: &[OsString]| -> Result<(), crate::process::cmdline::TooLong> {
                let prog_str = p.to_string_lossy();
                let args_owned: Vec<String> = a.iter().map(|s| s.to_string_lossy().into_owned()).collect();
                let arg_refs: Vec<&str> = args_owned.iter().map(String::as_str).collect();
                crate::process::cmdline::check_windows(&prog_str, &arg_refs)
            };
            // Check the shim command line first (longest in production builds); also check
            // `(program, args)` directly so `#[cfg(test)]` builds—where `containment::shim_launch`
            // passes the real argv via `AF_KERNEL_TEST_SHIM_ARGV`—still enforce the budget.
            let over = plan.shim().and_then(|shim| check(&shim.program, &shim.args).err()).or_else(|| check(&program, &args).err());
            if let Some(too_long) = over {
                plan.abandon();
                return Err(PtyError::CommandLineTooLong(too_long));
            }
        }
        // The shim's arguments are these and a few short ones, so these are the longest.
        #[cfg(target_os = "linux")]
        if let Err(too_long) = crate::process::cmdline::check_linux(std::iter::once(&program).chain(&args).map(|a| a.len())) {
            plan.abandon();
            return Err(PtyError::CommandLineTooLong(too_long));
        }
        let mut command = match plan.shim() {
            Some(shim) => {
                let mut command = CommandBuilder::new(&shim.program);
                command.args(&shim.args);
                command
            }
            None => {
                let mut command = CommandBuilder::new(&program);
                command.args(&args);
                command
            }
        };
        command.env_clear();
        for (key, value) in &env {
            command.env(key, value);
        }
        if let Some(shim) = plan.shim() {
            for (key, value) in &shim.env {
                command.env(key, value);
            }
        }
        let (key, value) = plan.token_env();
        command.env(key, value);
        command.cwd(&spec.cwd);

        let size = PtySize { rows: spec.rows.max(1), cols: spec.cols.max(1), pixel_width: 0, pixel_height: 0 };
        // openpty → cloexec → spawn under the kernel-wide spawn lock: no other child may be
        // forked while the new descriptors can still be inherited (see `containment::spawn_lock`).
        let spawning = containment::spawn_lock();
        let pair = match native_pty_system().openpty(size) {
            Ok(pair) => pair,
            Err(e) => {
                plan.abandon();
                return Err(PtyError::failed("无法创建终端", e));
            }
        };
        let child = match pair.slave.spawn_command(command) {
            Ok(child) => child,
            Err(e) => {
                plan.abandon();
                return Err(PtyError::failed("无法启动进程", e));
            }
        };
        // Pinned before anything else: from here on nothing reaps the child but `release`.
        let contained = match plan.adopt(child.as_ref()) {
            Ok(contained) => Arc::new(contained),
            Err(e) => {
                logging::warn("PTY", "无法收容终端进程", json!({ "id": spec.id, "error": e.to_string() }));
                return Err(PtyError::failed("无法收容执行器进程", e));
            }
        };
        // The kernel keeps no handle to the terminal's child side, so its reader ends when the
        // child side is closed by every process that had it.
        drop(pair.slave);
        drop(spawning);
        let pid = Some(contained.pid());
        let reader = match pair.master.try_clone_reader() {
            Ok(reader) => reader,
            Err(error) => {
                let fallback = contained.clone();
                let spawned = std::thread::Builder::new().name("af-pty-release".into()).spawn(move || {
                    contained.kill_tree();
                    let _ = contained.release();
                });
                if spawned.is_err() {
                    fallback.kill_tree();
                    let _ = fallback.release();
                }
                return Err(PtyError::failed("无法读取终端", error));
            }
        };
        let writer = pair.master.take_writer().ok();

        let (stop_sender, stop_receiver) = oneshot::channel::<()>();
        let (done_sender, done) = watch::channel(None);
        let (leader_sender, leader) = watch::channel(None);
        let (confirm_sender, confirmation) = watch::channel(Confirmation::Running);
        let (abandon, abandon_receiver) = watch::channel(false);
        let terminal = Arc::new(Terminal {
            run: Run { name: crate::util::hex(&crate::util::random_bytes::<16>()), numbers: Arc::default() },
            session_id: spec.session_id.clone(),
            pid,
            contained: contained.clone(),
            master: Mutex::new(Some(pair.master)),
            writer: Mutex::new(writer),
            output_ended: AtomicBool::new(false),
            input_closed_logged: AtomicBool::new(false),
            pausing: Mutex::default(),
            pauses: watch::channel(Pauses::default()).0,
            partly: Mutex::default(),
            scrollback: Mutex::new(Tail::new(SCROLLBACK_CHARS)),
            stop: Mutex::new(Some(stop_sender)),
            leader,
            confirmation,
            #[cfg(test)]
            confirmation_tx: confirm_sender.clone(),
            abandon,
            done,
        });
        lock(&self.terminals).insert(spec.id.clone(), terminal.clone());

        // Output: a blocking reader thread.
        let (drained_sender, drained) = oneshot::channel::<()>();
        {
            let (events, id, session_id, terminal) = (self.events.clone(), spec.id.clone(), spec.session_id.clone(), terminal.clone());
            let mut reader = reader;
            let started = std::thread::Builder::new().name("af-pty-read".into()).spawn(move || {
                let mut decoder = Utf8Stream::default();
                let mut cursor_query = FirstCursorQuery::new(cfg!(windows));
                let mut buffer = [0u8; 8192];
                // EOF or an error (EIO once the child side is closed; on Windows once the
                // pseudoconsole is closed) ends the output.
                while let Ok(n) = reader.read(&mut buffer) {
                    if n == 0 {
                        break;
                    }
                    let (bytes, asked) = cursor_query.filter(&buffer[..n]);
                    if asked && let Some(pipe) = lock(&terminal.writer).as_mut() {
                        let _ = pipe.write_all(CURSOR_ANSWER).and_then(|_| pipe.flush());
                    }
                    let text = decoder.push(&bytes);
                    if !text.is_empty() {
                        lock(&terminal.scrollback).push(&text);
                        events(PtyEvent::Data { id: id.clone(), session_id: session_id.clone(), data: text });
                    }
                }
                let mut rest = decoder.push(&cursor_query.finish());
                rest.push_str(&decoder.finish());
                if !rest.is_empty() {
                    lock(&terminal.scrollback).push(&rest);
                    events(PtyEvent::Data { id, session_id, data: rest });
                }
                terminal.output_ended.store(true, Ordering::SeqCst);
                let _ = drained_sender.send(());
            });
            if started.is_err() {
                logging::warn("PTY", "无法启动终端输出线程", json!({}));
            }
        }

        // The leader's exit: a blocking wait thread. It observes the exit without reaping.
        let (leader_exit_sender, leader_exited) = oneshot::channel::<LeaderExit>();
        {
            let contained = contained.clone();
            let started = std::thread::Builder::new().name("af-pty-wait".into()).spawn(move || {
                let exit = contained.wait_leader();
                // portable-pty's child value never reaps on drop; the pin is `contained`'s.
                drop(child);
                let _ = leader_exit_sender.send(exit);
            });
            if started.is_err() {
                logging::warn("PTY", "无法启动终端等待线程", json!({}));
            }
        }

        let handle = terminal.clone();
        let (manager, id, events) = (self.clone(), spec.id.clone(), self.events.clone());
        let (grace, limit) = (spec.grace, spec.time_limit);
        let timing = self.timing;
        #[cfg(test)]
        let hooks = self.hooks.clone();
        #[cfg(not(test))]
        let hooks = Hooks;
        tokio::spawn(async move {
            let mut leader_exited = leader_exited;
            let mut abandon = abandon_receiver;
            let deadline = has_run(limit.unwrap_or(Duration::MAX), tokio::time::Instant::now(), terminal.pauses.subscribe());
            let (leader, stopped, timed_out) = tokio::select! {
                exit = &mut leader_exited => (Some(exit.unwrap_or_default()), false, false),
                _ = stop_receiver => (stop_terminal(&terminal, &mut leader_exited, grace, timing, &hooks, &confirm_sender, &mut abandon).await, true, false),
                _ = deadline => (stop_terminal(&terminal, &mut leader_exited, grace, timing, &hooks, &confirm_sender, &mut abandon).await, false, true),
            };
            let containment = terminal.contained.containment();
            if let Some(leader) = &leader {
                let exit = Arc::new(exit_of(leader, stopped, timed_out, containment));
                let _ = leader_sender.send(Some(exit.clone()));
                events(PtyEvent::LeaderExited { id: id.clone(), session_id: terminal.session_id.clone(), exit });
                if let Some(reason) = &leader.setup_failed {
                    let line = format!("\r\n\x1b[31m[{reason}]\x1b[0m 执行器没有启动。\r\n");
                    lock(&terminal.scrollback).push(&line);
                    events(PtyEvent::Data { id: id.clone(), session_id: terminal.session_id.clone(), data: line });
                }
            }
            let (abandoned, survivors) = confirm(&terminal, leader.is_some(), timing, &hooks, &confirm_sender, &mut abandon).await;
            let release = {
                let contained = terminal.contained.clone();
                blocking(move || contained.release()).await.unwrap_or_else(|| containment::ReleaseOutcome::unconfirmed(None))
            };
            let abandoned = finalize_confirmation(abandoned, &survivors, release, &confirm_sender);
            close_input(&terminal);
            // The tree is gone and released, so nothing writes any more: close the terminal, then
            // let the reader drain what is left. ConPTY keeps its output open until the
            // pseudoconsole is closed and flushes the rest then, so on Windows the reader (and
            // conhost) end only after the close; closing may wait for that output to be read, so
            // it happens on a thread of its own while the reader goes on. On POSIX the reader
            // holds a descriptor of its own and ends once the child side is closed.
            if let Some(master) = lock(&terminal.master).take() {
                let _ = std::thread::Builder::new().name("af-pty-close".into()).spawn(move || drop(master));
            }
            let _ = tokio::time::timeout(DRAIN_AFTER_EXIT, drained).await;
            let mut exit = exit_of(&leader.unwrap_or_default(), stopped, timed_out, containment);
            exit.abandoned = abandoned;
            exit.survivors = survivors;
            let exit = Arc::new(exit);
            {
                let mut terminals = lock(&manager.terminals);
                if terminals.get(&id).is_some_and(|t| Arc::ptr_eq(t, &terminal)) {
                    terminals.remove(&id);
                }
            }
            let _ = done_sender.send(Some(exit.clone()));
            events(PtyEvent::Exit { id, session_id: terminal.session_id.clone(), exit });
        });
        Ok((pid, handle))
    }

    fn get(&self, id: &str) -> Option<Arc<Terminal>> {
        lock(&self.terminals).get(id).cloned()
    }

    pub fn has(&self, id: &str) -> bool {
        lock(&self.terminals).contains_key(id)
    }

    /// How many terminals exist (running or confirming).
    pub fn running(&self) -> usize {
        lock(&self.terminals).len()
    }

    /// Writes typed input. `false` for an unknown or finished terminal or a closed input; the
    /// first failure is logged (pty-manager.ts).
    pub fn write(&self, id: &str, data: &str) -> bool {
        let Some(terminal) = self.get(id) else { return false };
        write_line(&terminal, id, data, &|| true).unwrap_or(false)
    }

    /// Types one line for the member and says what became of it. Unlike [`PtyManager::write`] it does not
    /// take a terminal for a reader: the terminal outlives its process (the exit confirmation of design 3.2)
    /// and still takes what is written into it then. May block while the process reads nothing.
    /// `wanted` is asked once nobody else is writing, right before the first byte. Also says which run is
    /// there. Whether it is the one that is `meant` is asked of the very terminal that is written into.
    pub fn type_line_for(&self, id: &str, meant: &Meant, line: &str, wanted: &dyn Fn() -> bool) -> (Typed, Option<String>) {
        let Some(terminal) = self.get(id) else { return (Typed::NoTerminal, None) };
        let typed = match meant {
            Meant::Run(name) if name.as_ref() != Some(&terminal.run.name) => {
                if terminal.is_over() {
                    Typed::Ended
                } else {
                    Typed::OtherRun
                }
            }
            _ => self.type_into(&terminal, id, line, wanted),
        };
        (typed, Some(terminal.run.name.clone()))
    }

    #[cfg(test)]
    pub fn type_line_if(&self, id: &str, line: &str, wanted: &dyn Fn() -> bool) -> Typed {
        self.type_line_for(id, &Meant::Whoever, line, wanted).0
    }

    /// The run behind terminal `id`, also one that is over and not released yet.
    pub fn run_of(&self, id: &str) -> Option<Run> {
        self.get(id).map(|terminal| terminal.run.clone())
    }

    /// The name of the run behind terminal `id`, unless it is gone or being stopped.
    pub fn run_at_work(&self, id: &str) -> Option<String> {
        self.get(id).filter(|terminal| !terminal.is_over()).map(|terminal| terminal.run.name.clone())
    }

    fn type_into(&self, terminal: &Terminal, id: &str, line: &str, wanted: &dyn Fn() -> bool) -> Typed {
        if terminal.is_over() {
            return Typed::Ended;
        }
        match write_line(terminal, id, &format!("{line}\n"), wanted) {
            None => return Typed::TooLate,
            Some(true) => {}
            Some(false) => return if terminal.is_over() { Typed::Ended } else { Typed::InputClosed },
        }
        #[cfg(test)]
        if let Some(hook) = &self.hooks.after_typing {
            hook();
        }
        if terminal.is_over() { Typed::LeftMeanwhile } else { Typed::HandedOver }
    }

    /// Changes the terminal size; sizes of 0 are ignored (`false`).
    pub fn resize(&self, id: &str, cols: u16, rows: u16) -> bool {
        let Some(terminal) = self.get(id) else { return false };
        if cols == 0 || rows == 0 || terminal.done.borrow().is_some() {
            return false;
        }
        lock(&terminal.master).as_ref().is_some_and(|m| m.resize(PtySize { rows, cols, pixel_width: 0, pixel_height: 0 }).is_ok())
    }

    /// Stops the terminal's whole tree from running (platforms.md 16), only while its leader has not
    /// exited (design 5) and nobody is stopping it. Blocks until it is done.
    pub fn pause(&self, id: &str) -> Halted {
        self.halt(id, true)
    }

    /// Undoes [`PtyManager::pause`].
    pub fn resume(&self, id: &str) -> Halted {
        self.halt(id, false)
    }

    fn halt(&self, id: &str, pause: bool) -> Halted {
        let Some(terminal) = self.get(id) else { return Halted::NoTerminal };
        let _one_at_a_time = lock(&terminal.pausing);
        if terminal.leader_left() || lock(&terminal.stop).is_none() {
            return Halted::Ended;
        }
        let pauses = *terminal.pauses.borrow();
        if pauses.since.is_some() == pause && lock(&terminal.partly).is_none() {
            return Halted::Already;
        }
        // From when all of it stands until it is let go: what a process runs meanwhile counts for its limit.
        let let_go = tokio::time::Instant::now();
        let not_stopped = || lock(&terminal.stop).is_some();
        let really = || if pause { terminal.contained.pause(&not_stopped) } else { terminal.contained.resume() };
        #[cfg(test)]
        let became = self.hooks.halt.as_ref().and_then(|hook| hook(pause)).unwrap_or_else(really);
        #[cfg(not(test))]
        let became = really();
        let running = || Pauses {
            since: None,
            before: pauses.before + pauses.since.map_or(Duration::ZERO, |(since, _)| let_go.duration_since(since)),
        };
        let warn = |what: &str, why: &str| logging::warn("PTY", what, json!({ "id": id, "error": why }));
        if let Halt::Partly(partly) = &became {
            // Before anything else: whoever stops it meanwhile must not ask it to go first (`stop_terminal`).
            terminal.pauses.send_replace(running());
            *lock(&terminal.partly) = Some(partly.clone());
        }
        match became {
            Halt::Done => {
                *lock(&terminal.partly) = None;
                terminal.pauses.send_replace(if pause {
                    Pauses { since: Some((tokio::time::Instant::now(), crate::util::now_ms())), ..pauses }
                } else {
                    running()
                });
                Halted::Done
            }
            Halt::LeaderGone => Halted::Ended,
            // Somebody stops it, which is more than a pause.
            Halt::Failed(_) | Halt::Partly(_) if !not_stopped() => Halted::Ended,
            Halt::Failed(why) => {
                // Nobody was let go. Of one that stands in part that is still so, and still what is said.
                if !pause && let Some(partly) = lock(&terminal.partly).clone() {
                    return Halted::Partly(partly);
                }
                *lock(&terminal.partly) = None;
                warn(if pause { "终端没有暂停成" } else { "终端没有恢复成" }, &why);
                Halted::Failed(why)
            }
            Halt::Partly(partly) => {
                warn("终端只有一部分停着", &partly.why);
                Halted::Partly(partly)
            }
        }
    }

    /// Who of the terminal's tree still stands while the others run, if it was paused or resumed in part.
    pub fn partly_paused(&self, id: &str) -> Option<Partly> {
        let terminal = self.get(id)?;
        let partly = lock(&terminal.partly).clone();
        partly.filter(|_| !terminal.leader_left())
    }

    /// Whether the terminal's process is there and paused.
    pub fn is_paused(&self, id: &str) -> bool {
        self.paused_at(id).is_some()
    }

    /// Since when (epoch ms) it is paused, if it is.
    pub fn paused_at(&self, id: &str) -> Option<i64> {
        let terminal = self.get(id)?;
        let since = terminal.pauses.borrow().since;
        since.filter(|_| !terminal.leader_left()).map(|(_, at)| at)
    }

    pub fn session_of(&self, id: &str) -> Option<String> {
        self.get(id).map(|t| t.session_id.clone())
    }

    pub fn scrollback(&self, id: &str) -> Option<String> {
        self.get(id).map(|t| lock(&t.scrollback).text().to_string())
    }

    /// The confirmation state of a terminal (`None`: no such terminal).
    pub fn confirmation(&self, id: &str) -> Option<Confirmation> {
        self.get(id).map(|t| t.confirmation.borrow().clone())
    }

    /// Stops a terminal and returns once it is over (`None`: no such terminal).
    pub async fn stop(&self, id: &str) -> Option<Arc<PtyExit>> {
        let terminal = self.get(id)?;
        if let Some(sender) = lock(&terminal.stop).take() {
            let _ = sender.send(());
        }
        Some(wait_done(&terminal).await)
    }

    /// Waits for a terminal to be over (`None`: no such terminal).
    pub async fn wait(&self, id: &str) -> Option<Arc<PtyExit>> {
        let terminal = self.get(id)?;
        Some(wait_done(&terminal).await)
    }

    /// Cuts the exit confirmation of a terminal short: one last kill and list, then it is released
    /// as abandoned. `false` for an unknown terminal.
    pub fn abandon(&self, id: &str) -> bool {
        let Some(terminal) = self.get(id) else { return false };
        terminal.abandon.send_replace(true);
        true
    }

    /// Whether every remaining terminal is already in `Unconfirmed` or `Abandoned`.
    pub fn all_unconfirmed(&self) -> bool {
        lock(&self.terminals)
            .values()
            .all(|t| matches!(*t.confirmation.borrow(), Confirmation::Unconfirmed { .. } | Confirmation::Abandoned { .. }))
    }

    /// Whether the process of terminal `id` has exited (a terminal already gone counts).
    #[cfg(test)]
    pub(crate) fn leader_left_for_test(&self, id: &str) -> bool {
        self.get(id).is_none_or(|t| t.leader_left())
    }

    #[cfg(test)]
    pub(crate) fn set_paused_for_test(&self, id: &str) {
        let since = Some((tokio::time::Instant::now(), crate::util::now_ms()));
        self.get(id).expect("a terminal").pauses.send_modify(|p| p.since = since);
    }

    /// Takes the way into the process away, and gives it back.
    #[cfg(test)]
    pub(crate) fn take_input_for_test(&self, id: &str) -> Option<Box<dyn Write + Send>> {
        lock(&self.get(id).expect("a terminal").writer).take()
    }

    #[cfg(test)]
    pub(crate) fn give_input_for_test(&self, id: &str, input: Option<Box<dyn Write + Send>>) {
        *lock(&self.get(id).expect("a terminal").writer) = input;
    }

    /// Keeps every write to the process waiting until the sender is used or dropped.
    #[cfg(test)]
    pub(crate) fn hold_input_for_test(&self, id: &str) -> std::sync::mpsc::Sender<()> {
        let terminal = self.get(id).expect("a terminal");
        let (release, held) = std::sync::mpsc::channel();
        let (taken, is_taken) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _writer = lock(&terminal.writer);
            let _ = taken.send(());
            let _ = held.recv();
        });
        is_taken.recv().expect("the input is held");
        release
    }

    /// Overrides a terminal's confirmation state (for shutdown/containment unit tests).
    #[cfg(test)]
    pub(crate) fn set_confirmation_for_test(&self, id: &str, state: Confirmation) -> bool {
        let Some(terminal) = self.get(id) else { return false };
        terminal.confirmation_tx.send_replace(state);
        true
    }

    /// Stops every terminal; returns how many were still running at `deadline`.
    /// Terminals already in `Unconfirmed` or `Abandoned` are signalled if needed, but not waited
    /// on here (shutdown's `abandon_all` handles them right after).
    pub async fn stop_all(&self, deadline: Duration) -> usize {
        let all: Vec<Arc<Terminal>> = lock(&self.terminals).values().cloned().collect();
        let mut waitable = Vec::new();
        for terminal in all {
            if let Some(sender) = lock(&terminal.stop).take() {
                let _ = sender.send(());
            }
            if !matches!(*terminal.confirmation.borrow(), Confirmation::Unconfirmed { .. } | Confirmation::Abandoned { .. }) {
                waitable.push(terminal);
            }
        }
        if !waitable.is_empty() && !deadline.is_zero() {
            let waits = waitable.iter().map(|t| wait_done(t));
            let _ = tokio::time::timeout(deadline, futures_util::future::join_all(waits)).await;
        }
        lock(&self.terminals).len()
    }

    /// Shutdown (design 3.5): stops every terminal and abandons every confirmation (no waiting
    /// for the leader's grace, one last forced kill), then waits up to `deadline`; returns how
    /// many terminals were still not released.
    pub async fn abandon_all(&self, deadline: Duration) -> usize {
        let all: Vec<Arc<Terminal>> = lock(&self.terminals).values().cloned().collect();
        for terminal in &all {
            terminal.abandon.send_replace(true);
            if let Some(sender) = lock(&terminal.stop).take() {
                let _ = sender.send(());
            }
        }
        if !all.is_empty() && !deadline.is_zero() {
            let waits = all.iter().map(|t| wait_done(t));
            let _ = tokio::time::timeout(deadline, futures_util::future::join_all(waits)).await;
        }
        lock(&self.terminals).len()
    }
}

/// Closes the input once the tree is gone. A write that nobody took keeps it until the terminal itself is closed, which
/// must not wait for that.
fn close_input(terminal: &Arc<Terminal>) {
    if let Ok(mut writer) = terminal.writer.try_lock() {
        writer.take();
        return;
    }
    let terminal = terminal.clone();
    let _ = std::thread::Builder::new().name("af-pty-input".into()).spawn(move || drop(lock(&terminal.writer).take()));
}

/// Writes unless somebody else is writing: `false` then, at once.
fn write_now(terminal: &Terminal, bytes: &[u8]) -> bool {
    match terminal.writer.try_lock() {
        Ok(writer) => write_to(terminal, writer, None, bytes),
        Err(std::sync::TryLockError::Poisoned(writer)) => write_to(terminal, writer.into_inner(), None, bytes),
        Err(std::sync::TryLockError::WouldBlock) => false,
    }
}

/// Typed input for a terminal that has not finished. `None` as in [`write_raw_if`].
fn write_line(terminal: &Terminal, id: &str, data: &str, wanted: &dyn Fn() -> bool) -> Option<bool> {
    if terminal.done.borrow().is_some() {
        return Some(false);
    }
    let data = if cfg!(windows) { enter_keys(data) } else { std::borrow::Cow::Borrowed(data) };
    write_raw_if(terminal, Some(id), data.as_bytes(), wanted)
}

/// `None`: `wanted` said no when it was this write's turn.
fn write_raw_if(terminal: &Terminal, id: Option<&str>, bytes: &[u8], wanted: &dyn Fn() -> bool) -> Option<bool> {
    let writer = lock(&terminal.writer);
    wanted().then(|| write_to(terminal, writer, id, bytes))
}

type Input<'a> = std::sync::MutexGuard<'a, Option<Box<dyn Write + Send>>>;

/// Writes bytes to the terminal's input; the first failure closes the input and is logged.
fn write_to(terminal: &Terminal, mut writer: Input<'_>, id: Option<&str>, bytes: &[u8]) -> bool {
    let Some(pipe) = writer.as_mut() else { return false };
    if let Err(error) = pipe.write_all(bytes).and_then(|_| pipe.flush()) {
        *writer = None;
        if !terminal.input_closed_logged.swap(true, Ordering::SeqCst) {
            logging::warn("PTY", "终端的输入已关闭，后续输入不再写入", json!({ "id": id, "error": error.to_string() }));
        }
        return false;
    }
    true
}

/// A terminal started with `create_watched`.
pub struct Watched(Arc<Terminal>);

impl Watched {
    /// Waits until the terminal is over; returns the exit with the last `SCROLLBACK_CHARS`
    /// characters of output.
    pub async fn wait(&self) -> (Arc<PtyExit>, String) {
        let exit = wait_done(&self.0).await;
        (exit, lock(&self.0.scrollback).text().to_string())
    }

    /// Waits for the leader's exit (before the tree is confirmed). `None` when the terminal ended
    /// without the leader exiting (a stop that was abandoned).
    pub async fn leader_exited(&self) -> Option<Arc<PtyExit>> {
        let mut leader = self.0.leader.clone();
        let mut done = self.0.done.clone();
        loop {
            if let Some(exit) = leader.borrow().clone() {
                return Some(exit);
            }
            if done.borrow().is_some() {
                return leader.borrow().clone();
            }
            tokio::select! {
                changed = leader.changed() => if changed.is_err() { return leader.borrow().clone() },
                changed = done.changed() => if changed.is_err() { return leader.borrow().clone() },
            }
        }
    }

    /// Returns once the tree has run for `limit` from now on, pauses not counted.
    pub async fn has_run(&self, limit: Duration) {
        has_run(limit, tokio::time::Instant::now(), self.0.pauses.subscribe()).await;
    }

    /// The confirmation state, to follow (design 3.2, 4.2 `exitConfirmation`).
    pub fn confirmation(&self) -> watch::Receiver<Confirmation> {
        self.0.confirmation.clone()
    }

    /// Cuts the exit confirmation short (see [`PtyManager::abandon`]).
    pub fn abandon(&self) {
        self.0.abandon.send_replace(true);
    }

    /// Whether it runs without the containment that knows every process of its tree.
    pub fn is_degraded(&self) -> bool {
        self.0.contained.containment() == Containment::Degraded
    }

    /// The pid of the started process (the shim on Windows and Linux, the CLI on macOS).
    pub fn pid(&self) -> Option<u32> {
        self.0.pid
    }
}

async fn wait_done(terminal: &Terminal) -> Arc<PtyExit> {
    let mut done = terminal.done.clone();
    loop {
        if let Some(exit) = done.borrow().clone() {
            return exit;
        }
        if done.changed().await.is_err() {
            return done.borrow().clone().unwrap_or_default();
        }
    }
}

/// Stop (design 3.3): the polite step and `grace` unless it is paused, then the forced step for the whole
/// tree every [`contain::common::EXIT_CONFIRM_RETRY`] until the leader exits. `None` when the leader did
/// not exit within [`contain::common::EXIT_CONFIRM_LIMIT`] or the stop was abandoned.
async fn stop_terminal(
    terminal: &Arc<Terminal>,
    leader: &mut oneshot::Receiver<LeaderExit>,
    grace: Duration,
    timing: ConfirmTiming,
    hooks: &Hooks,
    confirm: &watch::Sender<Confirmation>,
    abandon: &mut watch::Receiver<bool>,
) -> Option<LeaderExit> {
    let contained = terminal.contained.clone();
    // Also when the time limit stops it: from here on nobody can pause it any more.
    lock(&terminal.stop).take();
    let this = terminal.clone();
    // A pause that is under way decides it.
    let paused = blocking(move || {
        let _one_at_a_time = lock(&this.pausing);
        // Also in part: the end of one that runs would let go one that stands.
        this.pauses.borrow().since.is_some() || lock(&this.partly).is_some()
    });
    // One that does not take what is typed cannot be asked to leave there either: nobody waits for that.
    let asked = paused.await != Some(true)
        && !*abandon.borrow()
        && if cfg!(windows) {
            let this = terminal.clone();
            tokio::time::timeout(grace, blocking(move || write_now(&this, b"\x03"))).await == Ok(Some(true))
        } else {
            signal(&contained, TreeSignal::Polite).await;
            true
        };
    if asked && let Ok(exit) = tokio::time::timeout(grace, &mut *leader).await {
        return Some(exit.unwrap_or_default());
    }
    let started = Instant::now();
    let mut since_ms = None;
    loop {
        if !should_skip_kill(hooks) {
            kill_tree(&contained).await;
        }
        tokio::select! {
            exit = &mut *leader => return Some(exit.unwrap_or_default()),
            _ = tokio::time::sleep(timing.retry) => {}
            _ = abandon.wait_for(|a| *a) => {}
        }
        if let Ok(exit) = leader.try_recv() {
            return Some(exit);
        }
        if started.elapsed() >= timing.limit || *abandon.borrow() {
            return None;
        }
        let pids = apply_check_hook(hooks, check(&contained).await).pids;
        let since_ms = *since_ms.get_or_insert_with(crate::util::now_ms);
        confirm.send_replace(Confirmation::Unconfirmed { since_ms, reason: STOP_UNCONFIRMED.into(), pids });
    }
}

/// Exit confirmation (design 3.2): returns whether the terminal was abandoned and which members
/// survived then. `leader_exited` is false when a stop gave up on the leader: one last kill and
/// list decide. `Confirmation::Confirmed` is sent only after [`Contained::release`] also confirms
/// (via [`finalize_confirmation`]).
async fn confirm(
    terminal: &Terminal,
    leader_exited: bool,
    timing: ConfirmTiming,
    hooks: &Hooks,
    confirm: &watch::Sender<Confirmation>,
    abandon: &mut watch::Receiver<bool>,
) -> (bool, Vec<u32>) {
    let contained = terminal.contained.clone();
    if !leader_exited {
        kill_tree(&contained).await;
        let last = apply_check_hook(hooks, check(&contained).await);
        if last.confirmed {
            return (false, Vec::new());
        }
        confirm.send_replace(Confirmation::Abandoned { reason: STOP_UNCONFIRMED.into(), pids: last.pids.clone() });
        return (true, last.pids);
    }
    confirm.send_replace(Confirmation::Confirming);
    kill_tree(&contained).await;
    let quick = Instant::now() + timing.quick;
    let mut last;
    loop {
        last = apply_check_hook(hooks, check(&contained).await);
        if last.confirmed {
            return (false, Vec::new());
        }
        if Instant::now() >= quick {
            break;
        }
        tokio::time::sleep(CHECK_EVERY).await;
    }
    let since = Instant::now();
    let since_ms = crate::util::now_ms();
    confirm.send_replace(Confirmation::Unconfirmed { since_ms, reason: exit_reason(&last.pids).into(), pids: last.pids.clone() });
    loop {
        if since.elapsed() >= timing.limit || *abandon.borrow() {
            confirm.send_replace(Confirmation::Abandoned { reason: exit_reason(&last.pids).into(), pids: last.pids.clone() });
            return (true, last.pids);
        }
        tokio::select! {
            _ = tokio::time::sleep(timing.retry) => {}
            _ = abandon.wait_for(|a| *a) => {}
        }
        kill_tree(&contained).await;
        last = apply_check_hook(hooks, check(&contained).await);
        if last.confirmed {
            return (false, Vec::new());
        }
        confirm.send_replace(Confirmation::Unconfirmed { since_ms, reason: exit_reason(&last.pids).into(), pids: last.pids.clone() });
    }
}

/// Combines [`confirm`] with [`Contained::release`] (design 3.2): if the shim's `Bye` did not
/// confirm a drained tree (or never arrived), the terminal enters `Abandoned` instead of
/// `Confirmed`, taking the same reporting and worktree-quarantine path as surviving members.
fn finalize_confirmation(
    abandoned: bool,
    survivors: &[u32],
    release: containment::ReleaseOutcome,
    confirm: &watch::Sender<Confirmation>,
) -> bool {
    if abandoned {
        return true;
    }
    if release.confirmed {
        confirm.send_replace(Confirmation::Confirmed);
        false
    } else if release.leader_only {
        // No sign of a survivor, and nobody will ever know more: that is said, and the work is kept.
        confirm.send_replace(Confirmation::LeaderOnly);
        false
    } else {
        let reason = match release.remaining {
            Some(remaining @ 1..) => format!("{EXIT_UNCONFIRMED}（垫片报告仍有 {remaining} 个进程未退出）"),
            Some(0) | None => exit_reason(survivors).into(),
        };
        confirm.send_replace(Confirmation::Abandoned { reason, pids: survivors.to_vec() });
        true
    }
}

#[cfg(test)]
#[path = "pty_tests.rs"]
mod tests;
