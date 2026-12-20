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
//! Stopping: pause first undone, the polite step (POSIX `SIGTERM` to the tree; Windows `\x03` on
//! the terminal), `grace`, then the forced step for the whole tree until the leader exits.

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

use crate::containment::{self, Check, Contained, LeaderExit};
use crate::logging;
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
    Spawn(String),
}

impl std::fmt::Display for PtyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PtyError::Exists => write!(f, "这个终端已经在运行"),
            PtyError::Spawn(message) => write!(f, "{message}"),
        }
    }
}

struct Terminal {
    session_id: String,
    pid: Option<u32>,
    contained: Arc<Contained>,
    /// Closed (`None`) once the terminal was released and its output drained.
    master: Mutex<Option<Box<dyn MasterPty + Send>>>,
    writer: Mutex<Option<Box<dyn Write + Send>>>,
    /// The output reader has ended.
    output_ended: AtomicBool,
    input_closed_logged: AtomicBool,
    paused: AtomicBool,
    scrollback: Mutex<Tail>,
    stop: Mutex<Option<oneshot::Sender<()>>>,
    leader: watch::Receiver<Option<Arc<PtyExit>>>,
    confirmation: watch::Receiver<Confirmation>,
    abandon: watch::Sender<bool>,
    done: watch::Receiver<Option<Arc<PtyExit>>>,
}

#[derive(Clone)]
pub struct PtyManager {
    terminals: Arc<Mutex<HashMap<String, Arc<Terminal>>>>,
    events: PtyEvents,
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
        PtyManager { terminals: Arc::default(), events }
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
        let plan = containment::begin(program.clone(), args.clone()).map_err(|e| PtyError::Spawn(format!("无法准备进程收容: {e}")))?;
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
                return Err(PtyError::Spawn(format!("无法创建终端: {e}")));
            }
        };
        let child = match pair.slave.spawn_command(command) {
            Ok(child) => child,
            Err(e) => {
                plan.abandon();
                return Err(PtyError::Spawn(format!("无法启动进程: {e}")));
            }
        };
        // Pinned before anything else: from here on nothing reaps the child but `release`.
        let contained = match plan.adopt(child.as_ref()) {
            Ok(contained) => Arc::new(contained),
            Err(e) => {
                logging::warn("PTY", "无法收容终端进程", json!({ "id": spec.id, "error": e.to_string() }));
                return Err(PtyError::Spawn(format!("无法收容执行器进程: {e}")));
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
                return Err(PtyError::Spawn(format!("无法读取终端: {error}")));
            }
        };
        let writer = pair.master.take_writer().ok();

        let (stop_sender, stop_receiver) = oneshot::channel::<()>();
        let (done_sender, done) = watch::channel(None);
        let (leader_sender, leader) = watch::channel(None);
        let (confirm_sender, confirmation) = watch::channel(Confirmation::Running);
        let (abandon, abandon_receiver) = watch::channel(false);
        let terminal = Arc::new(Terminal {
            session_id: spec.session_id.clone(),
            pid,
            contained: contained.clone(),
            master: Mutex::new(Some(pair.master)),
            writer: Mutex::new(writer),
            output_ended: AtomicBool::new(false),
            input_closed_logged: AtomicBool::new(false),
            paused: AtomicBool::new(false),
            scrollback: Mutex::new(Tail::new(SCROLLBACK_CHARS)),
            stop: Mutex::new(Some(stop_sender)),
            leader,
            confirmation,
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
        tokio::spawn(async move {
            let mut leader_exited = leader_exited;
            let mut abandon = abandon_receiver;
            let deadline = async {
                match limit {
                    Some(limit) => tokio::time::sleep(limit).await,
                    None => std::future::pending().await,
                }
            };
            let (leader, stopped, timed_out) = tokio::select! {
                exit = &mut leader_exited => (Some(exit.unwrap_or_default()), false, false),
                _ = stop_receiver => (stop_terminal(&terminal, &mut leader_exited, grace, &confirm_sender, &mut abandon).await, true, false),
                _ = deadline => (stop_terminal(&terminal, &mut leader_exited, grace, &confirm_sender, &mut abandon).await, false, true),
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
            let (abandoned, survivors) = confirm(&terminal, leader.is_some(), &confirm_sender, &mut abandon).await;
            let release = {
                let contained = terminal.contained.clone();
                blocking(move || contained.release()).await.unwrap_or_else(|| containment::ReleaseOutcome::unconfirmed(None))
            };
            let abandoned = finalize_confirmation(abandoned, &survivors, release, &confirm_sender);
            lock(&terminal.writer).take();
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
        if terminal.done.borrow().is_some() {
            return false;
        }
        let data = if cfg!(windows) { enter_keys(data) } else { std::borrow::Cow::Borrowed(data) };
        write_raw(&terminal, Some(id), data.as_bytes())
    }

    /// Changes the terminal size; sizes of 0 are ignored (`false`).
    pub fn resize(&self, id: &str, cols: u16, rows: u16) -> bool {
        let Some(terminal) = self.get(id) else { return false };
        if cols == 0 || rows == 0 || terminal.done.borrow().is_some() {
            return false;
        }
        lock(&terminal.master).as_ref().is_some_and(|m| m.resize(PtySize { rows, cols, pixel_width: 0, pixel_height: 0 }).is_ok())
    }

    /// POSIX: `SIGSTOP` to the terminal's tree, only while its leader has not exited (design 5).
    /// Windows has no equivalent (platforms.md 16).
    pub fn pause(&self, id: &str) -> bool {
        let Some(terminal) = self.get(id) else { return false };
        let paused = terminal.contained.signal(TreeSignal::Pause);
        if paused {
            terminal.paused.store(true, Ordering::SeqCst);
        }
        paused
    }

    pub fn resume(&self, id: &str) -> bool {
        let Some(terminal) = self.get(id) else { return false };
        terminal.paused.store(false, Ordering::SeqCst);
        terminal.contained.signal(TreeSignal::Resume)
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

/// Writes bytes to the terminal's input; the first failure closes the input and is logged.
fn write_raw(terminal: &Terminal, id: Option<&str>, bytes: &[u8]) -> bool {
    let mut writer = lock(&terminal.writer);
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

    /// The confirmation state, to follow (design 3.2, 4.2 `exitConfirmation`).
    pub fn confirmation(&self) -> watch::Receiver<Confirmation> {
        self.0.confirmation.clone()
    }

    /// Cuts the exit confirmation short (see [`PtyManager::abandon`]).
    pub fn abandon(&self) {
        self.0.abandon.send_replace(true);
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

/// Stop (design 3.3): undo a pause, the polite step, `grace`, then the forced step for the whole
/// tree every [`contain::common::EXIT_CONFIRM_RETRY`] until the leader exits. `None` when the leader did
/// not exit within [`contain::common::EXIT_CONFIRM_LIMIT`] or the stop was abandoned.
async fn stop_terminal(
    terminal: &Terminal,
    leader: &mut oneshot::Receiver<LeaderExit>,
    grace: Duration,
    confirm: &watch::Sender<Confirmation>,
    abandon: &mut watch::Receiver<bool>,
) -> Option<LeaderExit> {
    let contained = terminal.contained.clone();
    if terminal.paused.load(Ordering::SeqCst) {
        signal(&contained, TreeSignal::Resume).await;
    }
    if !*abandon.borrow() {
        if cfg!(windows) {
            write_raw(terminal, None, b"\x03");
        } else {
            signal(&contained, TreeSignal::Polite).await;
        }
        if let Ok(exit) = tokio::time::timeout(grace, &mut *leader).await {
            return Some(exit.unwrap_or_default());
        }
    }
    let started = Instant::now();
    let mut since_ms = None;
    loop {
        kill_tree(&contained).await;
        tokio::select! {
            exit = &mut *leader => return Some(exit.unwrap_or_default()),
            _ = tokio::time::sleep(contain::common::EXIT_CONFIRM_RETRY) => {}
            _ = abandon.wait_for(|a| *a) => {}
        }
        if let Ok(exit) = leader.try_recv() {
            return Some(exit);
        }
        if started.elapsed() >= contain::common::EXIT_CONFIRM_LIMIT || *abandon.borrow() {
            return None;
        }
        let pids = check(&contained).await.pids;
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
    confirm: &watch::Sender<Confirmation>,
    abandon: &mut watch::Receiver<bool>,
) -> (bool, Vec<u32>) {
    let contained = terminal.contained.clone();
    if !leader_exited {
        kill_tree(&contained).await;
        let last = check(&contained).await;
        if last.confirmed {
            return (false, Vec::new());
        }
        confirm.send_replace(Confirmation::Abandoned { reason: STOP_UNCONFIRMED.into(), pids: last.pids.clone() });
        return (true, last.pids);
    }
    confirm.send_replace(Confirmation::Confirming);
    kill_tree(&contained).await;
    let quick = Instant::now() + CONFIRM_QUICK;
    let mut last;
    loop {
        last = check(&contained).await;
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
    confirm.send_replace(Confirmation::Unconfirmed { since_ms, reason: EXIT_UNCONFIRMED.into(), pids: last.pids.clone() });
    loop {
        if since.elapsed() >= contain::common::EXIT_CONFIRM_LIMIT || *abandon.borrow() {
            confirm.send_replace(Confirmation::Abandoned { reason: EXIT_UNCONFIRMED.into(), pids: last.pids.clone() });
            return (true, last.pids);
        }
        tokio::select! {
            _ = tokio::time::sleep(contain::common::EXIT_CONFIRM_RETRY) => {}
            _ = abandon.wait_for(|a| *a) => {}
        }
        kill_tree(&contained).await;
        last = check(&contained).await;
        if last.confirmed {
            return (false, Vec::new());
        }
        confirm.send_replace(Confirmation::Unconfirmed { since_ms, reason: EXIT_UNCONFIRMED.into(), pids: last.pids.clone() });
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
    } else {
        let reason = match release.remaining {
            Some(remaining) => format!("{EXIT_UNCONFIRMED}（垫片报告仍有 {remaining} 个进程未退出）"),
            None => EXIT_UNCONFIRMED.into(),
        };
        confirm.send_replace(Confirmation::Abandoned { reason, pids: survivors.to_vec() });
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    type Seen = Arc<Mutex<Vec<(String, String, String)>>>;
    type Exits = Arc<Mutex<Vec<(String, Arc<PtyExit>)>>>;
    type Order = Arc<Mutex<Vec<(String, &'static str)>>>;

    fn manager() -> (PtyManager, Seen, Exits, Order) {
        let data: Seen = Arc::default();
        let exits: Exits = Arc::default();
        let order: Order = Arc::default();
        let (d, e, o) = (data.clone(), exits.clone(), order.clone());
        let manager = PtyManager::new(Arc::new(move |event| match event {
            PtyEvent::Data { id, session_id, data } => lock(&d).push((id, session_id, data)),
            PtyEvent::LeaderExited { id, .. } => lock(&o).push((id, "leader")),
            PtyEvent::Exit { id, exit, .. } => {
                lock(&o).push((id.clone(), "exit"));
                lock(&e).push((id, exit));
            }
        }));
        (manager, data, exits, order)
    }

    fn node(id: &str, script: &str, args: &[&str]) -> PtySpec {
        let mut all = vec!["-e".to_string(), script.to_string()];
        all.extend(args.iter().map(|a| a.to_string()));
        PtySpec::new(id, "session-a", "node", all, std::env::temp_dir())
    }

    fn output(seen: &Seen, id: &str) -> String {
        lock(seen).iter().filter(|(i, _, _)| i == id).map(|(_, _, d)| d.as_str()).collect()
    }

    async fn wait_for_output(seen: &Seen, id: &str, needle: &str) -> bool {
        for _ in 0..400 {
            if output(seen, id).contains(needle) {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        false
    }

    async fn until(limit: Duration, mut done: impl FnMut() -> bool) -> bool {
        let start = Instant::now();
        while start.elapsed() < limit {
            if done() {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        done()
    }

    fn expected_containment() -> Containment {
        if cfg!(windows) {
            Containment::Job
        } else if cfg!(target_os = "linux") {
            Containment::Subreaper
        } else {
            Containment::Group
        }
    }

    /// Processes a test watches, taken while they are known to run, so that a later pid reuse
    /// (frequent on Windows while tests run in parallel) cannot pass for them: on Windows an open
    /// handle pins each pid; on POSIX the start time is compared.
    struct Tracked {
        #[cfg(windows)]
        processes: Vec<contain::windows::Process>,
        #[cfg(unix)]
        ids: Vec<contain::common::Identity>,
    }

    impl Tracked {
        fn take(pids: &[u32]) -> Tracked {
            #[cfg(windows)]
            {
                Tracked { processes: pids.iter().map(|&p| contain::windows::Process::open(p).expect("a running process")).collect() }
            }
            #[cfg(unix)]
            {
                Tracked { ids: pids.iter().map(|&p| contain::posix::identity_of(p).unwrap().expect("a running process")).collect() }
            }
        }

        /// The tracked processes still running (zombies count as gone).
        fn alive(&self) -> Vec<u32> {
            #[cfg(windows)]
            {
                self.processes.iter().filter(|p| p.is_running()).map(|p| p.pid()).collect()
            }
            #[cfg(unix)]
            {
                let table = contain::posix::process_table().unwrap();
                self.ids
                    .iter()
                    .filter(|id| table.entries.iter().any(|e| e.pid == id.pid && e.start == id.start && !e.zombie))
                    .map(|id| id.pid)
                    .collect()
            }
        }

        /// Test clean-up only: ends what a failed assertion left running.
        fn end(&self) {
            #[cfg(windows)]
            for process in self.processes.iter().filter(|p| p.is_running()) {
                let _ = process.terminate(1);
            }
            #[cfg(unix)]
            for id in &self.ids {
                if let Ok(Some(verified)) = contain::posix::Verified::open(id) {
                    let _ = verified.signal(contain::posix::Signal::Kill);
                }
            }
        }
    }

    /// The tracked processes that survived an exit. POSIX: the ones still running then. Windows:
    /// a Job counts a process as gone (`ActiveProcesses`, the confirmation of design 2.1) once its
    /// termination has begun, but a process attached to the pseudoconsole finishes terminating
    /// only when the pseudoconsole closes (measured: up to the drain after the exit); so there the
    /// ones still running 10 s after the exit. The probe files show separately that nothing ran on.
    async fn survivors_at_exit(tracked: &Tracked) -> Vec<u32> {
        if cfg!(windows) {
            until(Duration::from_secs(10), || tracked.alive().is_empty()).await;
        }
        tracked.alive()
    }

    /// A probe file that no longer grows: three looks, 300 ms apart (design 7.1 "存活判断").
    async fn stopped_growing(file: &Path) -> bool {
        let size = || std::fs::metadata(file).map(|m| m.len()).unwrap_or(0);
        let first = size();
        for _ in 0..3 {
            tokio::time::sleep(Duration::from_millis(300)).await;
            if size() != first {
                return false;
            }
        }
        true
    }

    /// A stand-in CLI: `node -e SPAWNER <pids file> <probe base> <kinds> <stay>`. For each kind
    /// (`same`: same process group; `setsid`: node's `detached`, a new session on POSIX) it starts a
    /// writer that ignores SIGTERM, SIGHUP and SIGINT and appends to `<probe base>.<i>` every
    /// 100 ms, waits until every writer has written, writes `{child, writers}` to the pids file,
    /// then exits 0 once `<pids file>.go` exists (`stay` = 0) or keeps running and ignores those
    /// signals itself (`stay` = 1).
    /// The writers outlive it as orphans. Nothing opens a window (`windowsHide`, and on Windows no
    /// `detached`, which would give the writer a console of its own).
    const SPAWNER: &str = concat!(
        "const fs=require('fs'),{spawn}=require('child_process');",
        "const [pids,probe,kinds,stay]=process.argv.slice(1);",
        "const w=`for(const s of ['SIGTERM','SIGHUP','SIGINT'])process.on(s,()=>{});",
        "setInterval(()=>require('fs').appendFileSync(process.argv[1],'x'),100)`;",
        "const writers=kinds.split(',').map((k,i)=>{const g=spawn(process.execPath,['-e',w,probe+'.'+i],",
        "{stdio:'ignore',windowsHide:true,detached:k==='setsid'&&process.platform!=='win32'});g.unref();return g.pid});",
        "if(stay==='1'){for(const s of ['SIGTERM','SIGHUP','SIGINT'])process.on(s,()=>{});setInterval(()=>{},1000)}",
        "const t=setInterval(()=>{if(writers.every((_,i)=>{try{return fs.statSync(probe+'.'+i).size>0}catch{return false}})){",
        "clearInterval(t);fs.writeFileSync(pids,JSON.stringify({child:process.pid,writers}));",
        "if(stay!=='1')setInterval(()=>{if(fs.existsSync(pids+'.go'))process.exit(0)},50)}},50);"
    );

    struct Spawned {
        child: u32,
        writers: Vec<u32>,
    }

    fn read_spawned(file: &Path) -> Option<Spawned> {
        let value: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(file).ok()?).ok()?;
        let writers = value["writers"].as_array()?.iter().filter_map(|p| p.as_u64()).map(|p| p as u32).collect();
        Some(Spawned { child: value["child"].as_u64()? as u32, writers })
    }

    fn spawner(id: &str, dir: &Path, kinds: &str, stay: bool) -> PtySpec {
        let pids = dir.join("pids.json");
        let probe = dir.join("probe");
        node(id, SPAWNER, &[&pids.to_string_lossy(), &probe.to_string_lossy(), kinds, if stay { "1" } else { "0" }])
    }

    #[test]
    fn line_breaks_become_the_enter_key() {
        assert_eq!(enter_keys("继续写\n"), "继续写\r");
        assert_eq!(enter_keys("a\r\nb\nc\r"), "a\rb\rc\r");
        assert!(matches!(enter_keys("plain\r"), std::borrow::Cow::Borrowed("plain\r")));
    }

    #[test]
    fn only_the_first_cursor_query_is_answered_and_kept_out_of_the_output() {
        let mut query = FirstCursorQuery::new(true);
        let (out, asked) = query.filter(b"\x1b[?9001h\x1b");
        assert_eq!((&*out, asked), (&b"\x1b[?9001h"[..], false), "a possible start is held back");
        let (out, asked) = query.filter(b"[6nhello");
        assert_eq!((&*out, asked), (&b"hello"[..], true));
        let (out, asked) = query.filter(b"\x1b[6n");
        assert_eq!((&*out, asked), (&b"\x1b[6n"[..], false), "the program's own question passes");
        let mut query = FirstCursorQuery::new(true);
        assert_eq!(&*query.filter(b"ab\x1b[").0, b"ab");
        assert_eq!(query.finish(), b"\x1b[", "held bytes are not lost at the end");
        let mut off = FirstCursorQuery::new(false);
        assert_eq!(off.filter(b"\x1b[6n"), (std::borrow::Cow::Borrowed(&b"\x1b[6n"[..]), false));
    }

    #[tokio::test]
    async fn output_and_exit_are_reported_for_the_session() {
        let (manager, data, exits, order) = manager();
        let (_, watched) = manager.create_watched(node("t1", "console.log('你好 terminal');process.exit(3)", &[])).unwrap();
        let exit = manager.wait("t1").await.unwrap();
        assert_eq!(exit.code, Some(3));
        assert!(!exit.stopped && !exit.timed_out && !exit.abandoned);
        assert_eq!(exit.containment, Some(expected_containment()));
        assert!(output(&data, "t1").contains("你好 terminal"));
        assert!(lock(&data).iter().all(|(_, session, _)| session == "session-a"));
        assert_eq!(lock(&exits).len(), 1, "one exit notice");
        let events: Vec<&str> = lock(&order).iter().filter(|(id, _)| id == "t1").map(|(_, kind)| *kind).collect();
        assert_eq!(events, ["leader", "exit"], "the leader's exit comes first, once");
        assert_eq!(watched.leader_exited().await.unwrap().code, Some(3));
        assert_eq!(*watched.confirmation().borrow(), Confirmation::Confirmed);
        assert!(!manager.has("t1"), "released after the exit");
        assert!(!manager.write("t1", "x"), "an unknown terminal takes no input");
        assert!(manager.stop("t1").await.is_none());
    }

    /// 0d2cbf7, second half (handoff 7.4): after the exit the pseudoterminal is closed, so the
    /// reader thread (and on Windows conhost) ends instead of living as long as the kernel.
    #[tokio::test]
    async fn the_terminal_is_closed_after_the_exit() {
        let (manager, _, _, _) = manager();
        let (_, watched) = manager.create_watched(node("tc", "process.stdout.write('bye');process.exit(0)", &[])).unwrap();
        let (exit, scrollback) = watched.wait().await;
        assert_eq!(exit.code, Some(0));
        assert!(scrollback.contains("bye"), "the last output is drained before the exit: {scrollback:?}");
        assert!(lock(&watched.0.master).is_none(), "the pseudoterminal is closed");
        assert!(lock(&watched.0.writer).is_none(), "the input is closed");
        assert!(until(Duration::from_secs(10), || watched.0.output_ended.load(Ordering::SeqCst)).await, "the output reader ended");
    }

    #[tokio::test]
    async fn input_reaches_the_program_and_resize_is_seen() {
        let (manager, data, _, _) = manager();
        let script = "process.stdout.write('size '+process.stdout.columns+'x'+process.stdout.rows+'\\n');\
                      process.stdout.on('resize',()=>process.stdout.write('size '+process.stdout.columns+'x'+process.stdout.rows+'\\n'));\
                      process.stdin.setRawMode(true);process.stdin.on('data',d=>{const s=String(d);process.stdout.write('got '+s.toUpperCase()+'\\n');if(s.includes('q'))process.exit(0)})";
        let mut spec = node("t2", script, &[]);
        spec.cols = 90;
        spec.rows = 30;
        manager.create(spec).unwrap();
        assert!(wait_for_output(&data, "t2", "size 90x30").await, "{}", output(&data, "t2"));
        assert!(manager.resize("t2", 100, 40));
        assert!(!manager.resize("t2", 0, 40), "a zero size is ignored");
        assert!(wait_for_output(&data, "t2", "size 100x40").await, "{}", output(&data, "t2"));
        assert!(manager.write("t2", "ab"));
        assert!(wait_for_output(&data, "t2", "got AB").await, "{}", output(&data, "t2"));
        assert!(manager.write("t2", "q"));
        let exit = manager.wait("t2").await.unwrap();
        assert_eq!(exit.code, Some(0));
    }

    #[tokio::test]
    async fn a_line_of_input_reaches_a_program_that_reads_whole_lines() {
        let (manager, data, exits, _) = manager();
        let script = "process.stdin.setEncoding('utf8');process.stdout.write('ready\\n');\
                      process.stdin.on('data',d=>{process.stdout.write('line '+d.trim()+'\\n');process.exit(0)})";
        manager.create(node("t8", script, &[])).unwrap();
        assert!(wait_for_output(&data, "t8", "ready").await, "{}", output(&data, "t8"));
        assert!(manager.write("t8", "继续写\n"));
        assert!(wait_for_output(&data, "t8", "line 继续写").await, "{}", output(&data, "t8"));
        for _ in 0..400 {
            if let Some((_, exit)) = lock(&exits).iter().find(|(id, _)| id == "t8") {
                assert_eq!(exit.code, Some(0));
                return;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        panic!("no exit notice: {}", output(&data, "t8"));
    }

    #[tokio::test]
    async fn a_terminal_id_runs_once() {
        let (manager, _, _, _) = manager();
        manager.create(node("t3", "setInterval(()=>{},1000)", &[])).unwrap();
        assert!(matches!(manager.create(node("t3", "", &[])), Err(PtyError::Exists)));
        assert!(manager.stop("t3").await.unwrap().stopped);
        assert!(matches!(
            manager.create(PtySpec::new("t4", "s", "af-no-such-program", vec![], std::env::temp_dir())),
            Err(PtyError::Spawn(_))
        ));
    }

    #[tokio::test]
    async fn scrollback_is_bounded() {
        let (manager, _, _, _) = manager();
        manager.create(node("t5", "process.stdout.write('x'.repeat(50000)+'END');setInterval(()=>{},1000)", &[])).unwrap();
        for _ in 0..400 {
            if manager.scrollback("t5").is_some_and(|s| s.ends_with("END")) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        let tail = manager.scrollback("t5").unwrap();
        assert!(tail.ends_with("END"));
        assert!(tail.chars().count() <= SCROLLBACK_CHARS);
        manager.stop("t5").await;
    }

    #[tokio::test]
    async fn the_time_limit_stops_a_terminal() {
        let (manager, _, _, _) = manager();
        let mut spec = node("t6", "setInterval(()=>{},1000)", &[]);
        spec.time_limit = Some(Duration::from_millis(300));
        manager.create(spec).unwrap();
        let exit = manager.wait("t6").await.unwrap();
        assert!(exit.timed_out && !exit.stopped);
    }

    /// Design 7.3: a child that ignores the polite step, with a grandchild that does too, is ended
    /// after the grace period; at the exit both are gone (all platforms).
    #[tokio::test]
    async fn a_stubborn_terminal_child_and_its_grandchild_are_ended_after_the_grace_period() {
        let dir = crate::util::test_dir("pty-stubborn");
        let (manager, _, exits, _) = manager();
        let mut spec = spawner("t7", &dir, "same", true);
        spec.grace = Duration::from_millis(300);
        manager.create(spec).unwrap();
        let pids = dir.join("pids.json");
        assert!(until(Duration::from_secs(30), || read_spawned(&pids).is_some()).await, "the stand-in did not start");
        let spawned = read_spawned(&pids).unwrap();
        let mut all = spawned.writers.clone();
        all.push(spawned.child);
        let tracked = Tracked::take(&all);
        let requested = Instant::now();
        let stopping = {
            let manager = manager.clone();
            tokio::spawn(async move { manager.stop("t7").await })
        };
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(manager.has("t7"), "not released before the exit");
        let exit = stopping.await.unwrap().unwrap();
        let survivors = survivors_at_exit(&tracked).await;
        tracked.end();
        assert!(requested.elapsed() >= Duration::from_millis(250));
        assert!(exit.stopped && !exit.abandoned);
        assert!(!manager.has("t7"));
        assert_eq!(lock(&exits).len(), 1);
        assert!(
            survivors.is_empty(),
            "alive at the exit: {survivors:?} (child {}, writers {:?}); {exit:?}",
            spawned.child,
            spawned.writers
        );
        assert!(stopped_growing(&dir.join("probe.0")).await);
    }

    async fn descendants_are_gone_at_the_exit(id: &str, kinds: &str) {
        let dir = crate::util::test_dir("pty-natural");

        let (manager, _, _, order) = manager();
        let (_, watched) = manager.create_watched(spawner(id, &dir, kinds, false)).unwrap();
        let pids = dir.join("pids.json");
        if !until(Duration::from_secs(30), || read_spawned(&pids).is_some()).await {
            manager.stop(id).await;
            panic!("the stand-in did not start: {}", manager.scrollback(id).unwrap_or_default());
        }
        let spawned = read_spawned(&pids).unwrap();
        let tracked = Tracked::take(&spawned.writers);
        std::fs::write(dir.join("pids.json.go"), "").unwrap();
        let (exit, out) = watched.wait().await;
        let probes: Vec<PathBuf> = (0..spawned.writers.len()).map(|i| dir.join(format!("probe.{i}"))).collect();
        let size = |p: &PathBuf| std::fs::metadata(p).map(|m| m.len()).unwrap_or(0);
        let at_exit: Vec<u64> = probes.iter().map(size).collect();
        let survivors = survivors_at_exit(&tracked).await;
        tracked.end();
        assert_eq!(exit.code, Some(0), "{out}");
        assert!(!exit.abandoned, "confirmed, not abandoned: {exit:?}");
        assert!(survivors.is_empty(), "writers alive at the exit: {survivors:?} of {:?}; {exit:?}", spawned.writers);
        for (i, probe) in probes.iter().enumerate() {
            assert!(stopped_growing(probe).await, "probe {i} still grows");
            assert_eq!(size(probe), at_exit[i], "probe {i} grew after the exit");
        }
        let events: Vec<&str> = lock(&order).iter().filter(|(t, _)| t == id).map(|(_, kind)| *kind).collect();
        assert_eq!(events, ["leader", "exit"]);
    }

    /// Design 0 B, 7.3 "自然退出": a same-group writer that ignores SIGHUP and SIGTERM and outlives
    /// the CLI as an orphan is ended before the exit is reported.
    #[tokio::test]
    async fn a_natural_exit_ends_an_orphaned_writer_before_the_exit() {
        descendants_are_gone_at_the_exit("t9", "same").await;
    }

    /// Design 0 C, 7.3 "setsid 孙进程": a writer in a session of its own (node `detached`) is
    /// ended too (Linux: the shim's subtree; macOS: the token).
    #[cfg(unix)]
    #[tokio::test]
    async fn a_natural_exit_ends_a_setsid_writer_before_the_exit() {
        descendants_are_gone_at_the_exit("t10", "setsid,same").await;
    }

    /// Design 5: pause and resume reach the tree only while the leader runs; never on Windows.
    #[tokio::test]
    async fn pause_and_resume_reach_the_tree_only_while_the_leader_runs() {
        let (manager, data, _, _) = manager();
        let script = "process.stdin.setEncoding('utf8');process.stdout.write('ready\\n');process.stdin.on('data',()=>process.exit(0))";
        let (_, watched) = manager.create_watched(node("t11", script, &[])).unwrap();
        assert!(wait_for_output(&data, "t11", "ready").await, "{}", output(&data, "t11"));
        assert_eq!(manager.pause("t11"), cfg!(unix));
        assert_eq!(manager.resume("t11"), cfg!(unix));
        assert!(manager.write("t11", "go\n"));
        assert!(watched.leader_exited().await.is_some());
        assert!(!manager.pause("t11"), "no pause after the leader exited");
        assert!(!manager.resume("t11"));
        let (exit, _) = watched.wait().await;
        assert_eq!(exit.code, Some(0));
    }

    #[tokio::test]
    async fn stop_all_ends_every_terminal() {
        let (manager, _, _, _) = manager();
        manager.create(node("a", "setInterval(()=>{},1000)", &[])).unwrap();
        manager.create(node("b", "process.on('SIGTERM',()=>{});setInterval(()=>{},1000)", &[])).unwrap();
        assert_eq!(manager.stop_all(Duration::from_secs(10)).await, 0);
    }

    /// Security review: a child started by another thread while a terminal is being opened must
    /// not inherit that terminal's master or slave (portable-pty sets `FD_CLOEXEC` only after
    /// `openpty`). Every spawn takes `containment::spawn_lock`; with it, plain children started
    /// throughout a series of terminal starts see no `/dev/ptmx` and no `/dev/pts/*`.
    #[cfg(target_os = "linux")]
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn a_child_started_while_terminals_open_inherits_no_terminal() {
        use std::process::{Command, Stdio};
        let (manager, _, _, _) = manager();
        let stop = Arc::new(AtomicBool::new(false));
        let plain = {
            let stop = stop.clone();
            std::thread::spawn(move || {
                let (mut runs, mut leaks) = (0, Vec::new());
                while !stop.load(Ordering::SeqCst) || runs < 20 {
                    let child = {
                        let _spawning = containment::spawn_lock();
                        Command::new("/bin/ls")
                            .args(["-l", "/proc/self/fd/"])
                            .stdin(Stdio::null())
                            .stdout(Stdio::piped())
                            .stderr(Stdio::null())
                            .spawn()
                            .unwrap()
                    };
                    let listing = String::from_utf8_lossy(&child.wait_with_output().unwrap().stdout).into_owned();
                    if listing.contains("/dev/ptmx") || listing.contains("/dev/pts/") {
                        leaks.push(listing);
                    }
                    runs += 1;
                }
                (runs, leaks)
            })
        };
        for i in 0..8 {
            let id = format!("fd{i}");
            manager.create(PtySpec::new(&id, "s", "sh", vec!["-c".into(), "exit 0".into()], std::env::temp_dir())).unwrap();
            manager.wait(&id).await;
        }
        stop.store(true, Ordering::SeqCst);
        let (runs, leaks) = plain.join().unwrap();
        assert!(runs >= 20);
        assert!(leaks.is_empty(), "a plain child held a terminal descriptor: {leaks:?}");
    }

    /// The output tap (`worker_tap`) has no exhaustive match: the new leader event reaches the
    /// sockets' sink unchanged.
    #[test]
    fn the_output_tap_passes_the_leader_exit_on() {
        let seen: Arc<Mutex<Vec<String>>> = Arc::default();
        let log = seen.clone();
        let events = crate::orchestrator::worker_tap::wrap(Arc::new(move |event| {
            if let PtyEvent::LeaderExited { id, exit, .. } = event {
                lock(&log).push(format!("{id} {:?}", exit.code));
            }
        }));
        let exit = Arc::new(PtyExit { code: Some(4), ..PtyExit::default() });
        events(PtyEvent::LeaderExited { id: "tap-leader".into(), session_id: "s".into(), exit });
        assert_eq!(*lock(&seen), ["tap-leader Some(4)"]);
    }

    const MINI_KERNEL: &str = "AF_KERNEL_TEST_MINI_KERNEL";

    /// Not a test of its own: the body of the "kernel" that `a_killed_kernel_takes_the_executor_tree_with_it`
    /// kills. Does nothing in a normal run.
    #[test]
    fn mini_kernel_entry() {
        let Some(dir) = std::env::var_os(MINI_KERNEL) else { return };
        let dir = PathBuf::from(dir);
        let runtime = tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap();
        runtime.block_on(async move {
            let manager = PtyManager::new(Arc::new(|_| {}));
            let kinds = if cfg!(windows) { "same" } else { "same,setsid" };
            let (_, watched) = manager.create_watched(spawner("d2", &dir, kinds, true)).unwrap();
            std::fs::write(dir.join("shim.pid"), watched.pid().unwrap().to_string()).unwrap();
            std::future::pending::<()>().await;
        });
    }

    /// Design 7.2 D2 at the cargo level: the kernel is killed while an executor runs with a
    /// same-group and (POSIX) a setsid writer; the whole tree is gone within 10 s (Windows: the
    /// Job's kill-on-close; Linux: the shim sees end of file, kills its subtree and exits).
    #[cfg(any(target_os = "linux", windows))]
    #[tokio::test]
    async fn a_killed_kernel_takes_the_executor_tree_with_it() {
        let dir = crate::util::test_dir("pty-d2");
        let mut command = std::process::Command::new(std::env::current_exe().unwrap());
        command
            .args(["pty::tests::mini_kernel_entry", "--exact", "--nocapture", "--test-threads=1", "-q"])
            .env(MINI_KERNEL, &*dir)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(contain::windows::CREATE_NO_WINDOW);
        }
        let mut kernel = command.spawn().unwrap();
        // Ended through contain (a pinned handle, or pidfd), like every signal of the kernel.
        let mini_kernel = Tracked::take(&[kernel.id()]);
        let (pids, shim_file) = (dir.join("pids.json"), dir.join("shim.pid"));
        let shim_pid = || std::fs::read_to_string(&shim_file).ok().and_then(|t| t.trim().parse::<u32>().ok());
        let ready = until(Duration::from_secs(60), || read_spawned(&pids).is_some() && shim_pid().is_some()).await;
        if !ready {
            mini_kernel.end();
            let _ = kernel.wait();
            panic!("the mini kernel did not start its executor");
        }
        let spawned = read_spawned(&pids).unwrap();
        let mut tree: Vec<u32> = spawned.writers.clone();
        tree.push(spawned.child);
        tree.push(shim_pid().unwrap());
        let tracked = Tracked::take(&tree);
        mini_kernel.end();
        let _ = kernel.wait();
        let gone = until(Duration::from_secs(10), || tracked.alive().is_empty()).await;
        let left = tracked.alive();
        tracked.end();
        assert!(gone, "still alive 10 s after the kernel was killed: {left:?} (tree {tree:?})");
        for i in 0..spawned.writers.len() {
            assert!(stopped_growing(&dir.join(format!("probe.{i}"))).await, "probe {i} still grows");
        }
    }

    #[test]
    fn undrained_release_marks_terminal_abandoned() {
        let (tx, rx) = watch::channel(Confirmation::Confirming);
        assert!(!finalize_confirmation(false, &[], containment::ReleaseOutcome::confirmed(), &tx));
        assert_eq!(*rx.borrow(), Confirmation::Confirmed);

        let (tx, rx) = watch::channel(Confirmation::Confirming);
        assert!(finalize_confirmation(false, &[], containment::ReleaseOutcome::unconfirmed(Some(2)), &tx));
        assert_eq!(
            *rx.borrow(),
            Confirmation::Abandoned {
                reason: format!("{EXIT_UNCONFIRMED}（垫片报告仍有 2 个进程未退出）"), pids: Vec::new()
            }
        );

        let (tx, rx) = watch::channel(Confirmation::Confirming);
        assert!(finalize_confirmation(false, &[], containment::ReleaseOutcome::unconfirmed(None), &tx));
        assert_eq!(*rx.borrow(), Confirmation::Abandoned { reason: EXIT_UNCONFIRMED.into(), pids: Vec::new() });

        // Already abandoned with surviving pids: keep the existing abandoned state intact.
        let existing = Confirmation::Abandoned { reason: STOP_UNCONFIRMED.into(), pids: vec![42] };
        let (tx, rx) = watch::channel(existing.clone());
        assert!(finalize_confirmation(true, &[42], containment::ReleaseOutcome::unconfirmed(Some(1)), &tx));
        assert_eq!(*rx.borrow(), existing);
    }
}
