//! The child process layer: the only place in the kernel that starts a program (except the
//! terminal manager in `pty.rs`, which uses the same environment, resolution and stop rules).
//!
//! - No shell, ever: the program is resolved to a file first (`resolve.rs`) and gets its
//!   arguments as an argv array. On Windows an npm `.cmd` shim runs as `node <script>`, any other
//!   batch file through the narrow `cmd.exe` path of `windows_cmd.rs`.
//! - Environment from `env.rs` (the kernel's own variables removed, the call's patch applied).
//! - Every child leads its own process group (POSIX) so a stop reaches what it started.
//! - Stop = polite signal to the group, `grace`, then a forced kill of the group. `stop()` and
//!   `wait()` return only after the child has exited; a stopped run is then swept once more with
//!   a forced kill of the group so no grandchild survives (mirrors `PtyManager.kill`/`reap`).
//! - A hard time limit per run stops the child the same way and reports `timed_out`.
//! - Output is bounded (`output.rs`) and decoded as UTF-8 that tolerates split characters.
//! - Pipe errors (writing to a child that closed its input, a read that fails) end that pipe
//!   quietly; they never panic or reach the caller as anything but `false`/end of output.
//! - Every running child is in a `Registry`; kernel shutdown stops them all within its deadline.

pub mod env;
pub mod group;
pub mod output;
pub mod resolve;
pub mod windows_cmd;

use std::collections::HashMap;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use serde_json::json;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::process::{Child, ChildStdin};
use tokio::sync::{oneshot, watch};

use crate::logging;
use env::EnvPatch;
use group::Sig;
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
    /// After the child exits on its own, also end whatever is left in its process group.
    pub reap_group_after_exit: bool,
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
            reap_group_after_exit: true,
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
}

#[derive(Debug)]
pub enum SpawnError {
    Resolve(ResolveError),
    Quote(windows_cmd::QuoteError),
    Start(std::io::Error),
}

impl std::fmt::Display for SpawnError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SpawnError::Resolve(e) => e.fmt(f),
            SpawnError::Quote(e) => e.fmt(f),
            SpawnError::Start(e) => write!(f, "无法启动进程: {e}"),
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
    pub async fn stop_all(&self, deadline: Duration) -> usize {
        let all: Vec<Running> = self.running.lock().unwrap_or_else(|p| p.into_inner()).values().cloned().collect();
        let stops = all.iter().map(|r| r.stop());
        let _ = tokio::time::timeout(deadline, futures_util::future::join_all(stops)).await;
        self.count()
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
    stop: Mutex<Option<oneshot::Sender<()>>>,
    stdin: tokio::sync::Mutex<Option<ChildStdin>>,
    input_closed_logged: AtomicBool,
    paused: AtomicBool,
    done: watch::Receiver<Option<Arc<Finished>>>,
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

    /// Writes to the child's input. `false` when there is no input pipe or it is closed; the
    /// first failure is logged, later ones are silent (pty-manager.ts, stdin `error` handler).
    pub async fn write(&self, data: &[u8]) -> bool {
        let mut stdin = self.control.stdin.lock().await;
        let Some(pipe) = stdin.as_mut() else { return false };
        let result = match pipe.write_all(data).await {
            Ok(()) => pipe.flush().await,
            Err(error) => Err(error),
        };
        if let Err(error) = result {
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

    /// Asks the child to stop (polite signal, grace, forced kill of the group) and returns once
    /// it has exited.
    pub async fn stop(&self) -> Arc<Finished> {
        if let Some(sender) = self.control.stop.lock().unwrap_or_else(|p| p.into_inner()).take() {
            let _ = sender.send(());
        }
        self.wait().await
    }

    /// Waits until the child has exited and its output is collected.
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

    /// POSIX: `SIGSTOP` to the group. Windows: nothing (platforms.md item 16); returns `false`.
    pub fn pause(&self) -> bool {
        let Some(pid) = self.control.pid else { return false };
        if self.finished().is_some() || !cfg!(unix) {
            return false;
        }
        let paused = group::signal(pid, Sig::Pause, true);
        self.control.paused.store(paused, Ordering::SeqCst);
        paused
    }

    pub fn resume(&self) -> bool {
        let Some(pid) = self.control.pid else { return false };
        if self.finished().is_some() || !cfg!(unix) {
            return false;
        }
        self.control.paused.store(false, Ordering::SeqCst);
        group::signal(pid, Sig::Resume, true)
    }
}

/// Sends a signal without blocking the async runtime (Windows starts `taskkill`).
async fn signal_group(pid: u32, sig: Sig, fallback: bool) {
    if cfg!(windows) {
        let _ = tokio::task::spawn_blocking(move || group::signal(pid, sig, fallback)).await;
    } else {
        group::signal(pid, sig, fallback);
    }
}

/// Polite signal, grace, forced kill; returns the exit status once the child is gone.
async fn terminate(child: &mut Child, pid: Option<u32>, grace: Duration, paused: bool) -> std::io::Result<std::process::ExitStatus> {
    let Some(pid) = pid else {
        let _ = child.start_kill();
        return child.wait().await;
    };
    if paused {
        signal_group(pid, Sig::Resume, true).await;
    }
    signal_group(pid, Sig::Terminate, true).await;
    match tokio::time::timeout(grace, child.wait()).await {
        Ok(status) => status,
        Err(_) => {
            signal_group(pid, Sig::Kill, true).await;
            let _ = child.start_kill();
            child.wait().await
        }
    }
}

fn exit_parts(status: &std::io::Result<std::process::ExitStatus>) -> (Option<i32>, Option<i32>) {
    let Ok(status) = status else { return (None, None) };
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        (status.code(), status.signal())
    }
    #[cfg(not(unix))]
    (status.code(), None)
}

enum Reader {
    Capture(tokio::task::JoinHandle<(String, bool)>),
    Stream(tokio::task::JoinHandle<()>),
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
        Output::Capture(limit) => {
            let limit = *limit;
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
) -> Result<tokio::process::Command, SpawnError> {
    let command = match launch {
        Launch::Direct(path) => {
            let mut command = tokio::process::Command::new(path);
            command.args(args);
            command
        }
        Launch::Node { node, script } => {
            let mut command = tokio::process::Command::new(node);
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
) -> Result<tokio::process::Command, SpawnError> {
    let line = windows_cmd::command_line(&path.to_string_lossy(), args).map_err(SpawnError::Quote)?;
    let mut command = tokio::process::Command::new(windows_cmd::cmd_exe(env::lookup(env, "SystemRoot", true)));
    command.raw_arg(line);
    Ok(command)
}

#[cfg(not(windows))]
fn batch_command(
    path: PathBuf,
    _args: &[String],
    _env: &[(std::ffi::OsString, std::ffi::OsString)],
) -> Result<tokio::process::Command, SpawnError> {
    // Resolution only chooses the batch path on Windows.
    Err(SpawnError::Resolve(ResolveError::Unsupported(path)))
}

/// The environment a spec gives its child.
pub fn child_env(spec_env: &Env) -> Vec<(std::ffi::OsString, std::ffi::OsString)> {
    match spec_env {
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

/// Starts a child in the kernel's registry.
pub fn spawn(spec: Spec) -> Result<Running, SpawnError> {
    spawn_in(spec, Registry::global())
}

pub fn spawn_in(spec: Spec, registry: &Arc<Registry>) -> Result<Running, SpawnError> {
    let child_env = child_env(&spec.env);
    let launch = launch_for(&spec.program, &child_env).map_err(SpawnError::Resolve)?;
    let mut command = command_for(launch, &spec.args, &child_env)?;
    command
        .env_clear()
        .envs(child_env.iter().map(|(k, v)| (k, v)))
        .stdin(if spec.stdin { Stdio::piped() } else { Stdio::null() })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    if let Some(cwd) = &spec.cwd {
        command.current_dir(cwd);
    }
    #[cfg(unix)]
    command.process_group(0);
    #[cfg(windows)]
    command.creation_flags(0x0800_0000 | 0x0000_0200); // CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP
    let mut child = command.spawn().map_err(SpawnError::Start)?;

    let pid = child.id();
    let stdout = read_pipe(child.stdout.take(), &spec.output, false);
    let stderr = read_pipe(child.stderr.take(), &spec.output, true);
    let (stop_sender, stop_receiver) = oneshot::channel::<()>();
    let (done_sender, done) = watch::channel(None);
    let running = Running {
        control: Arc::new(Control {
            pid,
            stop: Mutex::new(Some(stop_sender)),
            stdin: tokio::sync::Mutex::new(child.stdin.take()),
            input_closed_logged: AtomicBool::new(false),
            paused: AtomicBool::new(false),
            done,
        }),
    };
    let id = registry.add(&running);
    let registry = registry.clone();
    let control = running.control.clone();
    let (grace, limit, reap) = (spec.grace, spec.time_limit, spec.reap_group_after_exit);
    tokio::spawn(async move {
        let deadline = async {
            match limit {
                Some(limit) => tokio::time::sleep(limit).await,
                None => std::future::pending().await,
            }
        };
        let paused = || control.paused.load(Ordering::SeqCst);
        let (status, stopped, timed_out) = tokio::select! {
            status = child.wait() => (status, false, false),
            _ = stop_receiver => (terminate(&mut child, pid, grace, paused()).await, true, false),
            _ = deadline => (terminate(&mut child, pid, grace, paused()).await, false, true),
        };
        // The leader is gone; end anything it left in its group (only the group, never a pid
        // that may already belong to another program).
        if (stopped || timed_out || reap)
            && let Some(pid) = pid
        {
            signal_group(pid, Sig::Kill, false).await;
        }
        control.stdin.lock().await.take();
        let (code, signal) = exit_parts(&status);
        let (stdout, cut_out) = collect(stdout).await;
        let (stderr, cut_err) = collect(stderr).await;
        let finished = Finished { code, signal, timed_out, stopped, stdout, stderr, truncated: cut_out || cut_err };
        registry.remove(id);
        let _ = done_sender.send(Some(Arc::new(finished)));
    });
    Ok(running)
}

/// Starts a child and waits for it.
pub async fn run(spec: Spec) -> Result<Arc<Finished>, SpawnError> {
    Ok(spawn(spec)?.wait().await)
}

#[cfg(test)]
mod tests;
