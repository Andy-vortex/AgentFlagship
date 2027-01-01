//! The child process layer: the only place in the kernel that starts a program (except the
//! terminal manager in `pty.rs`, which uses the same environment, resolution and stop rules).
//!
//! - No shell, ever: the program is resolved to a file first (`resolve.rs`) and gets its
//!   arguments as an argv array. On Windows an npm `.cmd` shim runs as `node <script>`, any other
//!   batch file through the narrow `cmd.exe` path of `windows_cmd.rs`.
//! - Environment from `env.rs` (the kernel's own variables removed, the call's patch applied).
//! - Every child is contained with everything it starts (`group.rs` over the `contain` crate):
//!   Windows puts it into its own kill-on-close Job before it runs any code; POSIX makes it lead its
//!   own process group and pins it (not reaped until the layer is done with it), so the group id is
//!   never reused under a signal.
//! - Stop = polite step (POSIX `SIGTERM` to the group and to the descendants listed just before;
//!   none on Windows), `grace`, then the forced step (POSIX `SIGKILL` to the same; Windows ends the
//!   Job). When the child has exited — on its own, stopped or timed out — whatever it left is ended
//!   the same way, and `stop()`/`wait()` return only after the tree is seen empty (bounded by
//!   [`TREE_GONE_LIMIT`]; a tree that is still there is logged).
//! - A hard time limit per run stops the child the same way and reports `timed_out`.
//! - Output is bounded (`output.rs`) and decoded as UTF-8 that tolerates split characters.
//! - Pipe errors (writing to a child that closed its input, a read that fails) end that pipe
//!   quietly; they never panic or reach the caller as anything but `false`/end of output.
//! - Every running child is in a `Registry`; kernel shutdown stops them all within its deadline.

pub mod cmdline;
pub mod env;
pub mod git;
pub mod group;
pub mod output;
#[cfg(test)]
pub mod pretend;
pub mod resolve;
pub mod windows_cmd;

use std::collections::HashMap;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use serde_json::json;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::process::ChildStdin;
use tokio::sync::{oneshot, watch};

use crate::logging;
use env::EnvPatch;
use group::{Exit, Tree};
use output::{Capture, Utf8Stream};
use resolve::{Launch, RealFiles, ResolveError, Rules};

/// Wait after the polite signal before the forced kill (`KILL_GRACE_MS` in pty-manager.ts).
pub const KILL_GRACE: Duration = Duration::from_millis(1500);
/// `workerTimeoutSeconds` is kept within 30–7200 s (queries-settings.ts, open-questions item 12).
pub const WORKER_TIMEOUT_MIN_SECS: u64 = 30;
pub const WORKER_TIMEOUT_MAX_SECS: u64 = 7200;
/// Default bound of each captured stream.
pub const DEFAULT_CAPTURE_BYTES: usize = 1024 * 1024;
/// How long output may still arrive after the child exited before the readers are dropped.
const DRAIN_AFTER_EXIT: Duration = Duration::from_secs(2);
/// After the forced step, how long the layer waits to see the whole tree gone before it reports
/// the run anyway (and logs what is left).
pub const TREE_GONE_LIMIT: Duration = Duration::from_secs(5);

/// The worker time limit the TypeScript kernel would use for a stored value.
pub fn clamp_worker_timeout(seconds: f64) -> Duration {
    let seconds = if seconds.is_finite() { seconds.round() } else { WORKER_TIMEOUT_MIN_SECS as f64 };
    Duration::from_secs((seconds.max(WORKER_TIMEOUT_MIN_SECS as f64) as u64).min(WORKER_TIMEOUT_MAX_SECS))
}

/// Where the child's environment comes from.
#[derive(Clone)]
pub enum Env {
    /// The kernel's environment without its own variables, then the patch.
    Worker(EnvPatch),
    /// Exactly these variables and nothing else (checks that must not see the user's setup).
    Exact(Vec<(String, String)>),
}

/// Receives stdout as it arrives, byte for byte.
pub type ByteSink = Arc<dyn Fn(&[u8]) + Send + Sync>;

/// Receives decoded output as it arrives (stdout and stderr interleaved).
pub type OutputSink = Arc<dyn Fn(&str) + Send + Sync>;

#[derive(Clone)]
pub enum Output {
    /// Keep the first `limit` bytes of stdout and of stderr.
    Capture(usize),
    /// Hand every decoded piece to the sink; nothing is kept.
    Stream(OutputSink),
    /// Send stdout and stderr, decoded, into two bounded channels. A full channel holds the
    /// reader (and so the child) back; a dropped receiver makes the rest of that pipe be read and
    /// discarded, so the child never blocks on a pipe nobody reads.
    Channels { stdout: tokio::sync::mpsc::Sender<String>, stderr: tokio::sync::mpsc::Sender<String> },
    /// Hand stdout to the sink undecoded and keep the start of stderr. What is still in the pipe
    /// [`DRAIN_AFTER_EXIT`] after the end is lost, so the sink must know what a whole output is.
    Bytes(ByteSink),
}

/// What to run and how.
#[derive(Clone)]
pub struct Spec {
    pub program: String,
    pub args: Vec<String>,
    pub cwd: Option<PathBuf>,
    pub env: Env,
    /// Keep a pipe to the child's input (`write`); otherwise its input is empty.
    pub stdin: bool,
    pub time_limit: Option<Duration>,
    pub grace: Duration,
    pub output: Output,
    /// Whether this child starts through the pipe-mode containment shim on Unix (Linux and macOS;
    /// design `stage1-process-containment.md` 2.2, ruling M2, MSH). The shim ends the whole subtree
    /// when this kernel dies, also by `SIGKILL`; without it the child then runs on until it ends by
    /// itself, and nobody enforces its time limit any more (PK2).
    ///
    /// So: `true` for everything that runs somebody else's program for as long as it likes (AI CLIs,
    /// checks, setup commands, package installs). `false`, the default, only for git, whose single
    /// commands end by themselves and leave half-written files and locks when they are cut off, and
    /// for the read-only `--version` probes. `tests/killed_parent.rs` holds every caller to this.
    pub contain_subtree: bool,
}

impl Spec {
    pub fn new(program: impl Into<String>, args: impl IntoIterator<Item = impl Into<String>>) -> Spec {
        Spec {
            program: program.into(),
            args: args.into_iter().map(Into::into).collect(),
            cwd: None,
            env: Env::Worker(Vec::new()),
            stdin: false,
            time_limit: None,
            grace: KILL_GRACE,
            output: Output::Capture(DEFAULT_CAPTURE_BYTES),
            contain_subtree: false,
        }
    }

    pub fn cwd(mut self, dir: impl Into<PathBuf>) -> Spec {
        self.cwd = Some(dir.into());
        self
    }

    pub fn env(mut self, env: Env) -> Spec {
        self.env = env;
        self
    }

    pub fn time_limit(mut self, limit: Duration) -> Spec {
        self.time_limit = Some(limit);
        self
    }

    pub fn grace(mut self, grace: Duration) -> Spec {
        self.grace = grace;
        self
    }

    pub fn output(mut self, output: Output) -> Spec {
        self.output = output;
        self
    }

    pub fn with_stdin(mut self) -> Spec {
        self.stdin = true;
        self
    }

    /// Requests full-subtree containment via the Unix pipe-mode shim (no-op on Windows).
    pub fn contain_subtree(mut self) -> Spec {
        self.contain_subtree = true;
        self
    }
}

/// Whether a process-layer spawn should use the Unix pipe-mode containment shim.
#[cfg(any(unix, test))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ShimDecision {
    /// Start directly (not requested, or non-Unix platform).
    Direct,
    /// Start through the Unix pipe-mode containment shim.
    PipeShim,
    /// Requested on Unix, but the control server is unavailable: degrade to process-group
    /// containment with a warning.
    DegradedNoControl,
}

/// Pure decision for whether a process-layer call uses the Unix pipe-mode shim.
#[cfg(any(unix, test))]
pub(crate) fn pipe_shim_decision(is_unix: bool, contain_subtree: bool, control_available: bool) -> ShimDecision {
    if !is_unix || !contain_subtree {
        return ShimDecision::Direct;
    }
    if control_available { ShimDecision::PipeShim } else { ShimDecision::DegradedNoControl }
}

/// Why a Unix pipe-mode shim start fell back to process-group containment.
#[cfg(any(unix, test))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PipeShimFallback {
    NoControlServer,
    PrepareFailed,
    AuthFailed,
}

#[cfg(any(unix, test))]
impl PipeShimFallback {
    pub(crate) fn warn_message(self) -> &'static str {
        match self {
            PipeShimFallback::NoControlServer => "收容垫片控制服务不可用，子进程改为降级启动（进程组方式），内核被强行结束时它可能继续运行",
            PipeShimFallback::PrepareFailed => "准备收容垫片失败，子进程改为降级启动（进程组方式），内核被强行结束时它可能继续运行",
            PipeShimFallback::AuthFailed => "收容垫片认证失败，子进程改为降级启动（进程组方式），内核被强行结束时它可能继续运行",
        }
    }
}

#[derive(Debug)]
pub enum SpawnError {
    Resolve(ResolveError),
    Quote(windows_cmd::QuoteError),
    CommandLineTooLong(cmdline::TooLong),
    Start(std::io::Error),
}

impl std::fmt::Display for SpawnError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SpawnError::Resolve(e) => e.fmt(f),
            SpawnError::Quote(e) => e.fmt(f),
            SpawnError::CommandLineTooLong(t) => f.write_str(&t.measured()),
            SpawnError::Start(e) => match self.no_open_files() {
                Some(reason) => write!(f, "无法启动进程：{reason}"),
                None => write!(f, "无法启动进程: {e}"),
            },
        }
    }
}

impl SpawnError {
    /// The words for the user when it did not start because no file could be opened any more.
    pub fn no_open_files(&self) -> Option<String> {
        match self {
            SpawnError::Start(e) => crate::open_files::reason(&e.to_string()),
            _ => None,
        }
    }
}

/// How a run ended.
#[derive(Debug, Clone, Default)]
pub struct Finished {
    /// Exit code; `None` when the child was ended by a signal or its status could not be read.
    pub code: Option<i32>,
    /// POSIX signal that ended the child.
    pub signal: Option<i32>,
    /// The time limit ended it.
    pub timed_out: bool,
    /// `stop()` (or kernel shutdown) ended it.
    pub stopped: bool,
    pub stdout: String,
    pub stderr: String,
    /// Some output was cut to the capture limit.
    pub truncated: bool,
    /// It was started without the containment that knows every descendant: the child has ended, whether
    /// everything it started has cannot be told.
    pub degraded: bool,
    /// Affirmative signal that the whole process tree was confirmed empty before this result was returned.
    /// Defaults to `false` (unconfirmed); only `true` when containment was non-degraded, `wait_empty`
    /// succeeded within `TREE_GONE_LIMIT`, AND `release()` returned `confirmed == true`:
    /// - Windows: `true` when the child ran in its own kill-on-close Job Object and `Job::is_empty`
    ///   confirmed zero active processes (false on degraded snapshot mode or wait timeout).
    /// - Unix with pipe-mode containment shim (`contain_subtree == true`): `true` only when the shim
    ///   reported `Bye { drained: true, remaining: 0, unseen: false }` and was reaped.
    /// - Unix without pipe-mode shim (`contain_subtree == false`, including git): ALWAYS `false`,
    ///   because `group::wait_empty` only checks `pgid == leader` plus descendants seen before exit
    ///   (invisible to `setsid`/re-grouped escapees) and `Tree::release` returns `leader_only`.
    pub tree_confirmed_empty: bool,
}

impl Finished {
    pub fn success(&self) -> bool {
        self.code == Some(0) && !self.timed_out && !self.stopped
    }
}

/// The running children, so shutdown can stop them all.
#[derive(Default)]
pub struct Registry {
    running: Mutex<HashMap<u64, Running>>,
    next: AtomicU64,
}

impl Registry {
    /// The kernel's registry.
    pub fn global() -> &'static Arc<Registry> {
        static GLOBAL: OnceLock<Arc<Registry>> = OnceLock::new();
        GLOBAL.get_or_init(|| Arc::new(Registry::default()))
    }

    pub fn count(&self) -> usize {
        self.running.lock().unwrap_or_else(|p| p.into_inner()).len()
    }

    /// Stops every running child; returns how many were still running when `deadline` passed.
    /// Signals every child first so even `deadline == Duration::ZERO` still delivers the stop.
    pub async fn stop_all(&self, deadline: Duration) -> usize {
        let all: Vec<Running> = self.running.lock().unwrap_or_else(|p| p.into_inner()).values().cloned().collect();
        for running in &all {
            running.signal_stop();
        }
        if !all.is_empty() && !deadline.is_zero() {
            let waits = all.iter().map(|r| r.wait());
            let _ = tokio::time::timeout(deadline, futures_util::future::join_all(waits)).await;
        }
        self.count()
    }

    #[cfg(test)]
    pub(crate) async fn stop_in(&self, dir: &std::path::Path, deadline: Duration) -> usize {
        let target = std::fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf());
        let matched: Vec<Running> = self
            .running
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .values()
            .filter(|r| r.control.cwd.as_deref().is_some_and(|c| std::fs::canonicalize(c).unwrap_or_else(|_| c.to_path_buf()) == target))
            .cloned()
            .collect();
        for running in &matched {
            running.signal_stop();
        }
        let start = tokio::time::Instant::now();
        let mut left = 0;
        for running in matched {
            let wait = deadline.saturating_sub(start.elapsed());
            if tokio::time::timeout(wait, running.wait()).await.is_err() {
                left += 1;
            }
        }
        left
    }

    fn add(&self, running: &Running) -> u64 {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        self.running.lock().unwrap_or_else(|p| p.into_inner()).insert(id, running.clone());
        id
    }

    fn remove(&self, id: u64) {
        self.running.lock().unwrap_or_else(|p| p.into_inner()).remove(&id);
    }
}

struct Control {
    pid: Option<u32>,
    #[cfg(test)]
    cwd: Option<PathBuf>,
    tree: Arc<Tree>,
    stop: Mutex<Option<oneshot::Sender<()>>>,
    stdin: tokio::sync::Mutex<Option<ChildStdin>>,
    /// Set once the child has exited: nobody reads its input any more (see [`write_until_over`]).
    input_over: watch::Sender<bool>,
    input_closed_logged: AtomicBool,
    paused: AtomicBool,
    done: watch::Receiver<Option<Arc<Finished>>>,
}

/// Writes all of `data`, or gives up when `over` says that the reader has exited. A process that
/// outlived the child may still hold the reading end: the pipe is then full and never breaks.
async fn write_until_over(pipe: &mut (impl AsyncWrite + Unpin), data: &[u8], over: &mut watch::Receiver<bool>) -> std::io::Result<()> {
    let write = async {
        pipe.write_all(data).await?;
        pipe.flush().await
    };
    tokio::select! {
        biased;
        _ = over.wait_for(|over| *over) => Err(std::io::Error::new(std::io::ErrorKind::BrokenPipe, "子进程已结束")),
        written = write => written,
    }
}

/// A started child. Cloning shares the same child.
#[derive(Clone)]
pub struct Running {
    control: Arc<Control>,
}

impl Running {
    pub fn pid(&self) -> Option<u32> {
        self.control.pid
    }

    #[cfg(test)]
    pub(crate) fn containment(&self) -> contain::common::Containment {
        self.control.tree.containment()
    }

    /// Whether it runs without the containment that knows every descendant ([`Finished::degraded`]).
    pub fn is_degraded(&self) -> bool {
        self.control.tree.containment() == contain::common::Containment::Degraded
    }

    /// Writes to the child's input. `false` when there is no input pipe or it is closed; the
    /// first failure is logged, later ones are silent (pty-manager.ts, stdin `error` handler).
    pub async fn write(&self, data: &[u8]) -> bool {
        let mut stdin = self.control.stdin.lock().await;
        let Some(pipe) = stdin.as_mut() else { return false };
        if let Err(error) = write_until_over(pipe, data, &mut self.control.input_over.subscribe()).await {
            *stdin = None;
            if !self.control.input_closed_logged.swap(true, Ordering::SeqCst) {
                logging::warn(
                    "PROC",
                    "子进程的输入已关闭，后续输入不再写入",
                    json!({ "pid": self.control.pid, "error": error.to_string() }),
                );
            }
            return false;
        }
        true
    }

    /// Closes the child's input (end of file for the child).
    pub async fn close_input(&self) {
        self.control.stdin.lock().await.take();
    }

    /// Delivers the stop signal without waiting for exit.
    fn signal_stop(&self) {
        if let Some(sender) = self.control.stop.lock().unwrap_or_else(|p| p.into_inner()).take() {
            let _ = sender.send(());
        }
    }

    /// Asks the child to stop (polite step, grace, forced step for the whole tree) and returns
    /// once it has exited and its tree was ended.
    pub async fn stop(&self) -> Arc<Finished> {
        self.signal_stop();
        self.wait().await
    }

    /// Waits until the child has exited, its tree was ended and its output is collected.
    pub async fn wait(&self) -> Arc<Finished> {
        let mut done = self.control.done.clone();
        loop {
            if let Some(finished) = done.borrow().clone() {
                return finished;
            }
            if done.changed().await.is_err() {
                return done.borrow().clone().unwrap_or_default();
            }
        }
    }

    pub fn finished(&self) -> Option<Arc<Finished>> {
        self.control.done.borrow().clone()
    }

    /// POSIX: `SIGSTOP` to the group while the child is pinned. Windows: nothing (platforms.md
    /// item 16); returns `false`.
    pub fn pause(&self) -> bool {
        if self.finished().is_some() {
            return false;
        }
        let paused = self.control.tree.pause(true);
        self.control.paused.store(paused, Ordering::SeqCst);
        paused
    }

    pub fn resume(&self) -> bool {
        if self.finished().is_some() {
            return false;
        }
        self.control.paused.store(false, Ordering::SeqCst);
        self.control.tree.pause(false)
    }
}

/// Ends the tree if the task that owns the child goes away before the child was dealt with
/// (runtime shutdown), the way `kill_on_drop` did for the bare child.
struct KillOnDrop(Option<Arc<Tree>>);

impl KillOnDrop {
    fn disarm(&mut self) {
        self.0 = None;
    }
}

impl Drop for KillOnDrop {
    fn drop(&mut self) {
        if let Some(tree) = self.0.take() {
            abandon(tree);
        }
    }
}

/// Polite step, grace, forced step; returns the child's exit once it is gone. Windows has no
/// polite step, so the forced step comes at once, as it does for a paused tree: that one does not run again. Tree operations run on tokio's blocking pool so
/// Linux shim control requests never block an async worker thread.
async fn terminate(tree: &Arc<Tree>, exited: &mut oneshot::Receiver<Exit>, grace: Duration, paused: bool) -> Exit {
    let polite_tree = tree.clone();
    let polite = !paused && tokio::task::spawn_blocking(move || polite_tree.polite()).await.unwrap_or_else(|_| tree.polite());
    if polite && let Ok(exit) = tokio::time::timeout(grace, &mut *exited).await {
        return exit.unwrap_or_default();
    }
    let kill_tree = tree.clone();
    if tokio::task::spawn_blocking(move || kill_tree.kill_all()).await.is_err() {
        tree.kill_all();
    }
    exited.await.unwrap_or_default()
}

enum Reader {
    Capture(tokio::task::JoinHandle<(String, bool)>),
    Stream(tokio::task::JoinHandle<()>),
}

#[cfg(test)]
const TEST_SHIM_HEADER: &[u8] = b"\nrunning 1 test\n";

#[cfg(test)]
#[derive(Clone, Copy)]
enum HeaderState {
    Matching { filled: usize },
    Draining { pos: usize, len: usize },
    Passthrough,
}

/// Strips libtest's `\nrunning 1 test\n` banner from a Linux `#[cfg(test)]` pipe-mode containment
/// shim's stdout so unit tests observe the same unpolluted child stdout as production binaries.
#[cfg(test)]
struct StripTestShimHeader<R> {
    inner: R,
    buf: [u8; TEST_SHIM_HEADER.len()],
    state: HeaderState,
}

#[cfg(test)]
impl<R> StripTestShimHeader<R> {
    fn new(inner: R) -> Self {
        Self { inner, buf: [0u8; TEST_SHIM_HEADER.len()], state: HeaderState::Matching { filled: 0 } }
    }
}

#[cfg(test)]
impl<R: AsyncRead + Unpin> AsyncRead for StripTestShimHeader<R> {
    fn poll_read(
        self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &mut tokio::io::ReadBuf<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        let this = self.get_mut();
        loop {
            match this.state {
                HeaderState::Matching { filled } => {
                    let mut tmp = tokio::io::ReadBuf::new(&mut this.buf[filled..TEST_SHIM_HEADER.len()]);
                    std::task::ready!(std::pin::Pin::new(&mut this.inner).poll_read(cx, &mut tmp))?;
                    let n = tmp.filled().len();
                    if n == 0 {
                        if filled == 0 {
                            this.state = HeaderState::Passthrough;
                            return std::task::Poll::Ready(Ok(()));
                        }
                        this.state = HeaderState::Draining { pos: 0, len: filled };
                        continue;
                    }
                    let next = filled + n;
                    if !TEST_SHIM_HEADER.starts_with(&this.buf[..next]) {
                        this.state = HeaderState::Draining { pos: 0, len: next };
                    } else if next == TEST_SHIM_HEADER.len() {
                        this.state = HeaderState::Passthrough;
                    } else {
                        this.state = HeaderState::Matching { filled: next };
                    }
                }
                HeaderState::Draining { pos, len } => {
                    let take = (len - pos).min(buf.remaining());
                    buf.put_slice(&this.buf[pos..pos + take]);
                    let next = pos + take;
                    this.state = if next == len { HeaderState::Passthrough } else { HeaderState::Draining { pos: next, len } };
                    return std::task::Poll::Ready(Ok(()));
                }
                HeaderState::Passthrough => {
                    return std::pin::Pin::new(&mut this.inner).poll_read(cx, buf);
                }
            }
        }
    }
}

fn read_pipe<R: AsyncRead + Unpin + Send + 'static>(pipe: Option<R>, output: &Output, is_stderr: bool) -> Option<Reader> {
    let mut pipe = pipe?;
    Some(match output {
        Output::Channels { stdout, stderr } => {
            let sender = if is_stderr { stderr.clone() } else { stdout.clone() };
            Reader::Stream(tokio::spawn(async move {
                let mut decoder = Utf8Stream::default();
                let mut buffer = vec![0u8; 16 * 1024];
                let mut open = true;
                while let Ok(n) = pipe.read(&mut buffer).await {
                    if n == 0 {
                        break;
                    }
                    let text = decoder.push(&buffer[..n]);
                    if open && !text.is_empty() && sender.send(text).await.is_err() {
                        open = false;
                    }
                }
                let rest = decoder.finish();
                if open && !rest.is_empty() {
                    let _ = sender.send(rest).await;
                }
            }))
        }
        Output::Bytes(sink) if !is_stderr => {
            let sink = sink.clone();
            Reader::Stream(tokio::spawn(async move {
                let mut buffer = vec![0u8; 64 * 1024];
                while let Ok(n) = pipe.read(&mut buffer).await {
                    if n == 0 {
                        break;
                    }
                    sink(&buffer[..n]);
                }
            }))
        }
        Output::Capture(_) | Output::Bytes(_) => {
            let limit = if let Output::Capture(limit) = output { *limit } else { DEFAULT_CAPTURE_BYTES };
            Reader::Capture(tokio::spawn(async move {
                let mut capture = Capture::new(limit);
                let mut buffer = vec![0u8; 16 * 1024];
                // A read error ends this pipe; the run itself goes on.
                while let Ok(n) = pipe.read(&mut buffer).await {
                    if n == 0 {
                        break;
                    }
                    capture.push(&buffer[..n]);
                }
                capture.finish()
            }))
        }
        Output::Stream(sink) => {
            let sink = sink.clone();
            Reader::Stream(tokio::spawn(async move {
                let mut decoder = Utf8Stream::default();
                let mut buffer = vec![0u8; 16 * 1024];
                while let Ok(n) = pipe.read(&mut buffer).await {
                    if n == 0 {
                        break;
                    }
                    let text = decoder.push(&buffer[..n]);
                    if !text.is_empty() {
                        sink(&text);
                    }
                }
                let rest = decoder.finish();
                if !rest.is_empty() {
                    sink(&rest);
                }
            }))
        }
    })
}

async fn collect(reader: Option<Reader>) -> (String, bool) {
    let Some(reader) = reader else { return (String::new(), false) };
    match reader {
        Reader::Capture(mut task) => match tokio::time::timeout(DRAIN_AFTER_EXIT, &mut task).await {
            Ok(Ok(result)) => result,
            _ => {
                task.abort();
                (String::new(), true)
            }
        },
        Reader::Stream(mut task) => {
            if tokio::time::timeout(DRAIN_AFTER_EXIT, &mut task).await.is_err() {
                task.abort();
            }
            (String::new(), false)
        }
    }
}

/// Builds the command for a resolved launch.
fn command_for(
    launch: Launch,
    args: &[String],
    env: &[(std::ffi::OsString, std::ffi::OsString)],
) -> Result<std::process::Command, SpawnError> {
    let command = match launch {
        Launch::Direct(path) => {
            let mut command = std::process::Command::new(path);
            command.args(args);
            command
        }
        Launch::Node { node, script } => {
            let mut command = std::process::Command::new(node);
            command.arg(script).args(args);
            command
        }
        Launch::Batch(path) => batch_command(path, args, env)?,
    };
    Ok(command)
}

#[cfg(windows)]
fn batch_command(
    path: PathBuf,
    args: &[String],
    env: &[(std::ffi::OsString, std::ffi::OsString)],
) -> Result<std::process::Command, SpawnError> {
    use std::os::windows::process::CommandExt;
    let line = windows_cmd::command_line(&path.to_string_lossy(), args).map_err(SpawnError::Quote)?;
    let mut command = std::process::Command::new(windows_cmd::cmd_exe(env::lookup(env, "SystemRoot", true)));
    command.raw_arg(line);
    Ok(command)
}

#[cfg(not(windows))]
fn batch_command(
    path: PathBuf,
    _args: &[String],
    _env: &[(std::ffi::OsString, std::ffi::OsString)],
) -> Result<std::process::Command, SpawnError> {
    // Resolution only chooses the batch path on Windows.
    Err(SpawnError::Resolve(ResolveError::Unsupported(path)))
}

/// The environment a spec gives its child. Every program the kernel starts, terminals included,
/// gets its environment here, so none inherits the variables that tie git to one repository
/// ([`git::LOCAL_VARS`]): an AI CLI that runs git in its work tree would change the repository
/// they name instead.
pub fn child_env(spec_env: &Env) -> Vec<(std::ffi::OsString, std::ffi::OsString)> {
    match &git::without_local_vars(spec_env.clone()) {
        Env::Worker(patch) => env::from_kernel(patch),
        Env::Exact(list) => list.iter().map(|(k, v)| (k.into(), v.into())).collect(),
    }
}

/// How `program` would start with this environment (resolution only, nothing runs).
pub fn launch_for(program: &str, child_env: &[(std::ffi::OsString, std::ffi::OsString)]) -> Result<Launch, ResolveError> {
    let windows = cfg!(windows);
    let rules = Rules::from_env(env::lookup(child_env, "PATH", windows), env::lookup(child_env, "PATHEXT", windows));
    resolve::resolve(program, &rules, &RealFiles)
}

/// Process ids of the kernel's children that are started and not released yet (POSIX: not reaped).
/// Whoever reaps the kernel's children by id (the kernel as subreaper, design 2.2) must leave these
/// alone: the layer pins them until it is done with their tree.
pub fn child_pids() -> Vec<u32> {
    crate::containment::known_children()
}

/// Creates the child under the kernel-wide spawn lock and registers it. The lock is free again when this
/// returns, also with an error: whoever then starts something else instead takes it again, and a thread
/// that still held it would wait for itself, and every later start for that thread.
pub(crate) fn create(command: &mut std::process::Command) -> std::io::Result<(std::process::Child, crate::containment::KnownChildGuard)> {
    let _spawning = crate::containment::spawn_lock();
    let child = command.spawn()?;
    #[cfg(test)]
    tests::killed_parent::hold_after_creation(child.id());
    let guard = crate::containment::KnownChildGuard::register(child.id());
    Ok((child, guard))
}

/// Starts the command contained (see `group.rs`): Windows suspended, into its own Job, resumed;
/// POSIX as the pinned leader of its own process group.
///
/// This process may be killed at any point in here, also right after the child was created. Windows:
/// `tie_children` makes the system create the child in a Job that ends with this process, so a child
/// that is not in its own Job yet, and still suspended, ends too. POSIX: the child is never stopped;
/// it is in its own group before it runs the program and needs nothing more from this process.
#[cfg(windows)]
fn start_contained(mut command: std::process::Command) -> Result<(std::process::Child, Tree), SpawnError> {
    use std::os::windows::process::CommandExt;
    // `init_process` did this already and `containment::start` logs a failure; asked here because the
    // suspended child below depends on it. Without it the child is as safe as its own Job makes it.
    let _ = contain::windows::tie_children();
    let job = match crate::containment::new_job() {
        Ok(job) => Some(job),
        Err(error) => {
            logging::warn("PROC", "无法创建作业对象，子进程退回快照方式收容", json!({ "error": error.to_string() }));
            None
        }
    };
    // CREATE_NEW_PROCESS_GROUP keeps the kernel console's Ctrl+C away from the child.
    let mut flags = contain::windows::CREATE_NO_WINDOW | 0x0000_0200;
    if job.is_some() {
        flags |= contain::windows::CREATE_SUSPENDED;
    }
    command.creation_flags(flags);
    let (mut child, known_guard) = create(&mut command).map_err(SpawnError::Start)?;
    match Tree::adopt(&child, job, known_guard) {
        Ok(tree) => Ok((child, tree)),
        Err((error, known_guard)) => {
            // The child never ran (still suspended) or its Job was ended; end it through the
            // handle `std` holds and wait, so nothing is left behind, then drop `known_guard`.
            let _ = child.kill();
            let _ = child.wait();
            drop(known_guard);
            Err(SpawnError::Start(error))
        }
    }
}

#[cfg(unix)]
fn start_contained(command: std::process::Command) -> Result<(std::process::Child, Tree), SpawnError> {
    start_contained_direct(command, contain::common::Containment::Group)
}

/// The system's answer to a start. `E2BIG` is the one limit [`cmdline`] cannot check beforehand on
/// Unix: all arguments and the environment together.
#[cfg(unix)]
fn start_error(error: std::io::Error) -> SpawnError {
    if error.raw_os_error() == Some(nix::libc::E2BIG) {
        return SpawnError::CommandLineTooLong(cmdline::TooLong { units: 0, limit: 0 });
    }
    SpawnError::Start(error)
}

#[cfg(unix)]
fn start_contained_direct(
    mut command: std::process::Command,
    containment: contain::common::Containment,
) -> Result<(std::process::Child, Tree), SpawnError> {
    use std::os::unix::process::CommandExt;
    command.process_group(0);
    let (mut child, known_guard) = create(&mut command).map_err(start_error)?;
    let pid = child.id();
    match contain::posix::Pinned::group_leader(pid) {
        Ok(pinned) => Ok((child, Tree::from_pinned(pinned, containment, known_guard))),
        Err(error) => {
            let _ = child.kill();
            let _ = child.wait();
            drop(known_guard);
            Err(SpawnError::Start(error))
        }
    }
}

#[cfg(unix)]
fn launch_target_argv(launch: &Launch, args: &[String]) -> Result<(std::ffi::OsString, Vec<std::ffi::OsString>), SpawnError> {
    match launch {
        Launch::Direct(path) => Ok((path.as_os_str().to_os_string(), args.iter().map(Into::into).collect())),
        Launch::Node { node, script } => {
            let mut full = Vec::with_capacity(args.len() + 1);
            full.push(script.as_os_str().to_os_string());
            full.extend(args.iter().map(Into::into));
            Ok((node.as_os_str().to_os_string(), full))
        }
        Launch::Batch(path) => Err(SpawnError::Resolve(ResolveError::Unsupported(path.clone()))),
    }
}

#[cfg(unix)]
fn wait_pipe_shim_auth(
    server: &contain::posix::control::ControlServer,
    pinned: &contain::posix::Pinned,
    pid: u32,
) -> Result<contain::posix::control::ShimLink, String> {
    let deadline = std::time::Instant::now() + contain::common::SHIM_AUTH_LIMIT;
    loop {
        match server.wait_for(pid, Duration::from_millis(50)) {
            Ok(link) => return Ok(link),
            Err(e) if e.kind() == std::io::ErrorKind::TimedOut => {}
            Err(e) => return Err(e.to_string()),
        }
        if matches!(pinned.try_exit(), Ok(Some(_))) {
            return Err("垫片在完成认证前已退出".into());
        }
        if std::time::Instant::now() >= deadline {
            return Err("垫片认证超时".into());
        }
    }
}

/// Starts a process-layer child on Unix (Linux and macOS) through the pipe-mode containment shim,
/// degrading to process-group containment with a warning if the control service is unavailable or
/// the shim cannot authenticate (design 2.2, ruling M2, MSH).
#[cfg(unix)]
fn start_pipe_shim_or_degrade(
    spec: &Spec,
    launch: Launch,
    child_env: &[(std::ffi::OsString, std::ffi::OsString)],
    prepared: std::io::Result<Option<crate::containment::PipeShimPrepared>>,
) -> Result<(std::process::Child, Tree), SpawnError> {
    use std::os::unix::process::CommandExt;

    let fallback = |reason: PipeShimFallback, detail: Option<String>, launch: Launch| -> Result<(std::process::Child, Tree), SpawnError> {
        match detail {
            Some(detail) => logging::warn("PROC", reason.warn_message(), json!({ "program": spec.program, "detail": detail })),
            None => logging::warn("PROC", reason.warn_message(), json!({ "program": spec.program })),
        }
        let mut command = command_for(launch, &spec.args, child_env)?;
        configure_command(&mut command, spec, child_env);
        start_contained_direct(command, contain::common::Containment::Degraded)
    };

    let prepared = match prepared {
        Ok(maybe) => match pipe_shim_decision(true, spec.contain_subtree, maybe.is_some()) {
            ShimDecision::PipeShim => maybe.expect("control_available is true"),
            ShimDecision::DegradedNoControl => return fallback(PipeShimFallback::NoControlServer, None, launch),
            ShimDecision::Direct => {
                let mut command = command_for(launch, &spec.args, child_env)?;
                configure_command(&mut command, spec, child_env);
                return start_contained_direct(command, contain::common::Containment::Group);
            }
        },
        Err(error) => return fallback(PipeShimFallback::PrepareFailed, Some(error.to_string()), launch),
    };

    let mut shim_cmd = std::process::Command::new(&prepared.program);
    shim_cmd.args(&prepared.args);
    configure_command(&mut shim_cmd, spec, child_env);
    // Append shim control variables after `env_clear().envs(child_env)` (design 2.0.1 / KM-B2 #4);
    // the shim removes SHIM_ADDR_ENV and SHIM_KEY_ENV before spawning the CLI.
    shim_cmd.envs(prepared.env.iter().map(|(k, v)| (k, v)));
    shim_cmd.process_group(0);

    let (mut child, known_guard) = match create(&mut shim_cmd) {
        Ok(created) => created,
        Err(error) => {
            prepared.server.gate().revoke(&prepared.key);
            crate::containment::attempt_ended(&prepared.token);
            return fallback(PipeShimFallback::PrepareFailed, Some(error.to_string()), launch);
        }
    };

    let pid = child.id();
    prepared.server.gate().bind_pid(&prepared.key, pid);
    let pinned = match contain::posix::Pinned::group_leader(pid) {
        Ok(pinned) => pinned,
        Err(error) => {
            let _ = child.kill();
            let _ = child.wait();
            drop(known_guard);
            prepared.server.gate().revoke(&prepared.key);
            crate::containment::attempt_ended(&prepared.token);
            return Err(SpawnError::Start(error));
        }
    };

    // Wait for shim authentication outside `spawn_lock()`.
    let auth = wait_pipe_shim_auth(prepared.server, &pinned, pid);
    prepared.server.gate().revoke(&prepared.key);
    for line in prepared.server.take_log() {
        logging::warn("CONTAIN", "收容垫片控制连接", json!({ "detail": line }));
    }

    match auth {
        Ok(link) => Ok((child, Tree::with_pipe_shim(pinned, link, prepared.token, known_guard))),
        Err(reason) => {
            let _ = pinned.signal_group(contain::posix::Signal::Kill);
            if crate::containment::wait_exit_bounded(&pinned, crate::containment::REAP_WAIT_LIMIT) {
                let _ = pinned.reap();
            } else {
                logging::warn("PROC", "收容垫片认证失败，发送 SIGKILL 后仍未在时限内退出，无法回收", json!({ "pid": pid }));
            }
            drop(known_guard);
            crate::containment::attempt_ended(&prepared.token);
            drop(child);
            fallback(PipeShimFallback::AuthFailed, Some(reason), launch)
        }
    }
}

fn configure_command(command: &mut std::process::Command, spec: &Spec, child_env: &[(std::ffi::OsString, std::ffi::OsString)]) {
    command
        .env_clear()
        .envs(child_env.iter().map(|(k, v)| (k, v)))
        .stdin(if spec.stdin { Stdio::piped() } else { Stdio::null() })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(cwd) = &spec.cwd {
        command.current_dir(cwd);
    }
}

/// Takes the child's pipes into the async runtime.
fn async_pipes(
    child: &mut std::process::Child,
) -> std::io::Result<(Option<ChildStdin>, Option<tokio::process::ChildStdout>, Option<tokio::process::ChildStderr>)> {
    Ok((
        child.stdin.take().map(ChildStdin::from_std).transpose()?,
        child.stdout.take().map(tokio::process::ChildStdout::from_std).transpose()?,
        child.stderr.take().map(tokio::process::ChildStderr::from_std).transpose()?,
    ))
}

/// Ends a tree whose run could not be set up (or whose task was cancelled), and releases it once
/// the child is gone. Runs on a dedicated reaper thread so `KillOnDrop::drop` never blocks a tokio
/// worker on Linux shim control requests; falls back to the current thread only if spawning fails.
/// `Tree`'s `KnownChildGuard` guarantees unregistration from `KNOWN` even on fallback.
fn abandon(tree: Arc<Tree>) {
    let fallback = tree.clone();
    let spawned = std::thread::Builder::new().name("af-process-reap".into()).spawn(move || {
        tree.kill_all();
        tree.wait_exit();
        let _ = tree.release();
    });
    if spawned.is_err() {
        fallback.kill_all();
        let _ = fallback.release();
    }
}

fn start_child(spec: &Spec) -> Result<(std::process::Child, Tree), SpawnError> {
    let child_env = child_env(&spec.env);
    let launch = launch_for(&spec.program, &child_env).map_err(SpawnError::Resolve)?;
    #[cfg(windows)]
    match &launch {
        Launch::Direct(path) => {
            let program = path.to_string_lossy();
            let args: Vec<&str> = spec.args.iter().map(String::as_str).collect();
            cmdline::check_windows_std(&program, &args).map_err(SpawnError::CommandLineTooLong)?;
        }
        Launch::Node { node, script } => {
            let program = node.to_string_lossy();
            let script_str = script.to_string_lossy();
            let mut args = Vec::with_capacity(spec.args.len() + 1);
            args.push(script_str.as_ref());
            args.extend(spec.args.iter().map(String::as_str));
            cmdline::check_windows_std(&program, &args).map_err(SpawnError::CommandLineTooLong)?;
        }
        // `Launch::Batch` goes through `windows_cmd::command_line` which refuses line breaks and
        // shell metacharacters (`windows_cmd.rs:26-38`), so prompt-bearing CLI calls never reach it.
        Launch::Batch(_) => {}
    }
    #[cfg(target_os = "linux")]
    {
        let (program, args) = launch_target_argv(&launch, &spec.args)?;
        cmdline::check_linux(std::iter::once(&program).chain(&args).map(|a| a.len())).map_err(SpawnError::CommandLineTooLong)?;
    }
    #[cfg(unix)]
    if spec.contain_subtree {
        let (target_program, target_args) = launch_target_argv(&launch, &spec.args)?;
        let prepared = crate::containment::prepare_pipe_shim(target_program, target_args);
        return start_pipe_shim_or_degrade(spec, launch, &child_env, prepared);
    }
    let mut command = command_for(launch, &spec.args, &child_env)?;
    configure_command(&mut command, spec, &child_env);
    start_contained(command)
}

/// Starts a child in the kernel's registry (synchronous; prefer [`spawn_async`] from async tasks
/// when `spec.contain_subtree` is set so Linux shim authentication runs off tokio workers).
pub fn spawn(spec: Spec) -> Result<Running, SpawnError> {
    spawn_in(spec, Registry::global())
}

pub fn spawn_in(spec: Spec, registry: &Arc<Registry>) -> Result<Running, SpawnError> {
    let (child, tree) = start_child(&spec)?;
    spawn_from_started(child, tree, spec, registry)
}

/// Starts a child in the kernel's registry, running blocking spawn and Linux pipe-shim
/// authentication on tokio's blocking pool so async worker threads are never stalled.
pub async fn spawn_async(spec: Spec) -> Result<Running, SpawnError> {
    spawn_in_async(spec, Registry::global()).await
}

struct CancelOnDrop {
    flag: Arc<AtomicBool>,
    armed: bool,
}

impl CancelOnDrop {
    fn new(flag: Arc<AtomicBool>) -> Self {
        Self { flag, armed: true }
    }

    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        if self.armed {
            self.flag.store(true, Ordering::SeqCst);
        }
    }
}

/// Ensures a child started inside `spawn_blocking` is abandoned (killed, reaped, and unregistered
/// from `KNOWN`) if `spawn_in_async` is cancelled before `spawn_from_started` takes ownership.
struct StartedChild(Option<(std::process::Child, Tree)>);

impl StartedChild {
    fn new(child: std::process::Child, tree: Tree) -> Self {
        Self(Some((child, tree)))
    }

    fn take(&mut self) -> (std::process::Child, Tree) {
        self.0.take().expect("StartedChild taken once")
    }
}

impl Drop for StartedChild {
    fn drop(&mut self) {
        if let Some((child, tree)) = self.0.take() {
            abandon(Arc::new(tree));
            drop(child);
        }
    }
}

async fn spawn_in_async_with<F>(spec: Spec, registry: &Arc<Registry>, starter: F) -> Result<Running, SpawnError>
where
    F: FnOnce(&Spec) -> Result<(std::process::Child, Tree), SpawnError> + Send + 'static,
{
    let spec_for_start = spec.clone();
    let cancelled = Arc::new(AtomicBool::new(false));
    let mut cancel_guard = CancelOnDrop::new(cancelled.clone());
    #[cfg(test)]
    let denied = crate::containment::denied::is_denied();
    let mut started = tokio::task::spawn_blocking(move || {
        #[cfg(test)]
        let _denied = denied.then(crate::containment::denied::deny);
        let (child, tree) = starter(&spec_for_start)?;
        let started = StartedChild::new(child, tree);
        if cancelled.load(Ordering::SeqCst) {
            drop(started);
            return Err(SpawnError::Start(std::io::Error::new(std::io::ErrorKind::Interrupted, "spawn cancelled")));
        }
        Ok(started)
    })
    .await
    .map_err(|error| SpawnError::Start(std::io::Error::other(error.to_string())))??;
    cancel_guard.disarm();
    let (child, tree) = started.take();
    spawn_from_started(child, tree, spec, registry)
}

pub async fn spawn_in_async(spec: Spec, registry: &Arc<Registry>) -> Result<Running, SpawnError> {
    spawn_in_async_with(spec, registry, start_child).await
}

#[cfg(all(test, unix))]
pub(crate) fn spawn_in_with_pipe_shim(
    spec: Spec,
    registry: &Arc<Registry>,
    prepared: std::io::Result<Option<crate::containment::PipeShimPrepared>>,
) -> Result<Running, SpawnError> {
    let child_env = child_env(&spec.env);
    let launch = launch_for(&spec.program, &child_env).map_err(SpawnError::Resolve)?;
    let (child, tree) = start_pipe_shim_or_degrade(&spec, launch, &child_env, prepared)?;
    spawn_from_started(child, tree, spec, registry)
}

fn spawn_from_started(mut child: std::process::Child, tree: Tree, spec: Spec, registry: &Arc<Registry>) -> Result<Running, SpawnError> {
    let tree = Arc::new(tree);
    let pid = tree.pid();
    let (stdin, stdout, stderr) = match async_pipes(&mut child) {
        Ok(pipes) => pipes,
        Err(error) => {
            abandon(tree);
            return Err(SpawnError::Start(error));
        }
    };
    // The child's exit is observed on a thread of its own (POSIX `waitid` without reaping, Windows
    // a wait on the pinned handle), not on the runtime's blocking pool, so a child that never
    // ends cannot hold up the runtime's shutdown.
    let (exit_sender, mut exited) = oneshot::channel::<Exit>();
    let waiter = {
        let tree = tree.clone();
        std::thread::Builder::new().name("af-process-wait".into()).spawn(move || {
            let _ = exit_sender.send(tree.wait_exit());
        })
    };
    if let Err(error) = waiter {
        abandon(tree);
        return Err(SpawnError::Start(error));
    }
    // `std`'s child value neither waits for nor ends the process when dropped; the tree owns it now.
    drop(child);

    #[cfg(all(test, unix))]
    let stdout = if tree.is_pipe_shim() {
        read_pipe(stdout.map(StripTestShimHeader::new), &spec.output, false)
    } else {
        read_pipe(stdout, &spec.output, false)
    };
    #[cfg(not(all(test, unix)))]
    let stdout = read_pipe(stdout, &spec.output, false);
    let stderr = read_pipe(stderr, &spec.output, true);
    let (stop_sender, stop_receiver) = oneshot::channel::<()>();
    let (done_sender, done) = watch::channel(None);
    let running = Running {
        control: Arc::new(Control {
            pid: Some(pid),
            #[cfg(test)]
            cwd: spec.cwd.clone(),
            tree: tree.clone(),
            stop: Mutex::new(Some(stop_sender)),
            stdin: tokio::sync::Mutex::new(stdin),
            input_over: watch::channel(false).0,
            input_closed_logged: AtomicBool::new(false),
            paused: AtomicBool::new(false),
            done,
        }),
    };
    let id = registry.add(&running);
    let registry = registry.clone();
    let control = running.control.clone();
    let (grace, limit) = (spec.grace, spec.time_limit);
    #[cfg(test)]
    let spec_cwd = spec.cwd.clone();
    let mut guard = KillOnDrop(Some(tree.clone()));
    tokio::spawn(async move {
        let deadline = async {
            match limit {
                Some(limit) => tokio::time::sleep(limit).await,
                None => std::future::pending().await,
            }
        };
        let paused = || control.paused.load(Ordering::SeqCst);
        // `Err(true)`: stop requested; `Err(false)`: time limit reached.
        let ended = tokio::select! {
            exit = &mut exited => Ok(exit.unwrap_or_default()),
            _ = stop_receiver => Err(true),
            _ = deadline => Err(false),
        };
        let (exit, stopped, timed_out) = match ended {
            Ok(exit) => (exit, false, false),
            Err(stopped) => (terminate(&tree, &mut exited, grace, paused()).await, stopped, !stopped),
        };
        // The child is gone (and still pinned): end whatever it left, then make sure it is all
        // gone before the run is reported and the child released.
        let kill_tree = tree.clone();
        if tokio::task::spawn_blocking(move || kill_tree.kill_all()).await.is_err() {
            tree.kill_all();
        }
        #[cfg(test)]
        let forced_timeout = spec_cwd.as_deref().is_some_and(test_wait_empty_timeout::is_forced);
        #[cfg(not(test))]
        let forced_timeout = false;
        let waited_empty = if forced_timeout { false } else { group::wait_empty(&tree, TREE_GONE_LIMIT).await };
        if !waited_empty {
            logging::warn(
                "PROC",
                "子进程退出后，它启动的进程未能在时限内全部结束",
                json!({ "pid": pid, "containment": tree.containment() }),
            );
        }
        #[cfg(test)]
        let forced_degraded = spec_cwd.as_deref().is_some_and(test_force_degraded::is_forced);
        #[cfg(not(test))]
        let forced_degraded = false;
        let degraded = forced_degraded || tree.containment() == contain::common::Containment::Degraded;
        let release_tree = tree.clone();
        let released = match tokio::task::spawn_blocking(move || release_tree.release()).await {
            Ok(released) => released,
            Err(_) => tree.release(),
        };
        #[cfg(test)]
        let released = if spec_cwd.as_deref().is_some_and(test_force_release_unconfirmed::is_forced) {
            crate::containment::ReleaseOutcome::leader_only()
        } else {
            released
        };
        if degraded && released.leader_only {
            logging::warn("PROC", crate::containment::LEADER_ONLY, json!({ "pid": pid, "containment": tree.containment() }));
        }
        let tree_confirmed_empty = !degraded && waited_empty && released.confirmed;
        guard.disarm();
        // Never waits for a writer: one that is still at it may only go on once this run is reported.
        control.input_over.send_replace(true);
        if let Ok(mut input) = control.stdin.try_lock() {
            input.take();
        }
        let (stdout, cut_out) = collect(stdout).await;
        let (stderr, cut_err) = collect(stderr).await;
        let finished = Finished {
            code: exit.code,
            signal: exit.signal,
            timed_out,
            stopped,
            stdout,
            stderr,
            truncated: cut_out || cut_err,
            degraded,
            tree_confirmed_empty,
        };
        registry.remove(id);
        let _ = done_sender.send(Some(Arc::new(finished)));
    });
    Ok(running)
}

/// Test-only seam to simulate degraded containment for commands run in a specific directory,
/// without affecting concurrent tests in the same process.
#[cfg(test)]
pub(crate) mod test_force_degraded {
    use std::collections::HashSet;
    use std::path::{Path, PathBuf};
    use std::sync::{LazyLock, Mutex};

    static FORCED: LazyLock<Mutex<HashSet<PathBuf>>> = LazyLock::new(Mutex::default);

    pub(crate) struct Guard(PathBuf);

    impl Drop for Guard {
        fn drop(&mut self) {
            FORCED.lock().unwrap_or_else(|p| p.into_inner()).remove(&self.0);
        }
    }

    fn key(path: &Path) -> PathBuf {
        std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
    }

    pub(crate) fn force_for(dir: &Path) -> Guard {
        let k = key(dir);
        FORCED.lock().unwrap_or_else(|p| p.into_inner()).insert(k.clone());
        Guard(k)
    }

    pub(super) fn is_forced(dir: &Path) -> bool {
        let k = key(dir);
        FORCED.lock().unwrap_or_else(|p| p.into_inner()).contains(&k)
    }
}

/// Test-only seam to simulate `group::wait_empty` timing out for commands run in a specific directory.
#[cfg(test)]
pub(crate) mod test_wait_empty_timeout {
    use std::collections::HashSet;
    use std::path::{Path, PathBuf};
    use std::sync::{LazyLock, Mutex};

    static FORCED: LazyLock<Mutex<HashSet<PathBuf>>> = LazyLock::new(Mutex::default);

    pub(crate) struct Guard(PathBuf);

    impl Drop for Guard {
        fn drop(&mut self) {
            FORCED.lock().unwrap_or_else(|p| p.into_inner()).remove(&self.0);
        }
    }

    fn key(path: &Path) -> PathBuf {
        std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
    }

    pub(crate) fn force_for(dir: &Path) -> Guard {
        let k = key(dir);
        FORCED.lock().unwrap_or_else(|p| p.into_inner()).insert(k.clone());
        Guard(k)
    }

    pub(super) fn is_forced(dir: &Path) -> bool {
        let k = key(dir);
        FORCED.lock().unwrap_or_else(|p| p.into_inner()).contains(&k)
    }
}

/// Test-only seam to simulate `Tree::release()` returning `leader_only` (unconfirmed) even when
/// `degraded == false` and `waited_empty == true` (AM13).
#[cfg(test)]
pub(crate) mod test_force_release_unconfirmed {
    use std::collections::HashSet;
    use std::path::{Path, PathBuf};
    use std::sync::{LazyLock, Mutex};

    static FORCED: LazyLock<Mutex<HashSet<PathBuf>>> = LazyLock::new(Mutex::default);

    pub(crate) struct Guard(PathBuf);

    impl Drop for Guard {
        fn drop(&mut self) {
            FORCED.lock().unwrap_or_else(|p| p.into_inner()).remove(&self.0);
        }
    }

    fn key(path: &Path) -> PathBuf {
        std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
    }

    pub(crate) fn force_for(dir: &Path) -> Guard {
        let k = key(dir);
        FORCED.lock().unwrap_or_else(|p| p.into_inner()).insert(k.clone());
        Guard(k)
    }

    pub(super) fn is_forced(dir: &Path) -> bool {
        let k = key(dir);
        FORCED.lock().unwrap_or_else(|p| p.into_inner()).contains(&k)
    }
}

/// Starts a child and waits for it.
pub async fn run(spec: Spec) -> Result<Arc<Finished>, SpawnError> {
    #[cfg(test)]
    if let Some(end) = pretend::ending(&spec) {
        return end;
    }
    Ok(spawn_async(spec).await?.wait().await)
}

#[cfg(test)]
pub(crate) mod tests;
