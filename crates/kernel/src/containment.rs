//! The kernel side of process-tree containment (design `stage1-process-containment.md` 2.0, 2.1,
//! 2.2, 2.2.1, 2.3, 3.5, 5, 6). Owned by K4.
//!
//! Order in `main`: `divert_shim_args` first, then `init_process`; `start` once the app state
//! exists; `finish` as the last shutdown step, after the database is closed.
//!
//! Per terminal (`pty.rs`): [`begin`] decides how the executor starts (through the shim on Windows
//! and Linux, directly on macOS or when the shim cannot be used) and issues the attempt's token;
//! after portable-pty has started the process, [`Start::adopt`] turns it into a [`Contained`]:
//!
//! - Windows: the shim's creator handle goes into a fresh kill-on-close Job right away; the shim
//!   starts the CLI only once it is alone in that Job. Stop and confirm through the Job.
//! - Linux: the shim is pinned (`waitid … WNOWAIT`) and connects back to the kernel's control
//!   socket; the CLI's exit, the member list, signals and the subtree kill go over that link.
//!   Processes adopted by the kernel count only by token.
//! - macOS (and Linux without a control socket): the CLI itself is pinned and leads its own
//!   session; members are its process group, its session and the token.
//!
//! Kernel-wide (Linux): the kernel is a child subreaper (`init_process`), listens on the control
//! socket, and every 2 s looks at the children it adopted: zombies are reaped with a directed
//! `waitpid`, processes with a token of an attempt that has ended are killed when no terminal
//! runs (and at shutdown), everything else is only reported (2.2, 9.2 #5).

use std::collections::HashSet;
use std::ffi::OsString;
use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{LazyLock, Mutex};
use std::time::Duration;

#[cfg(unix)]
use contain::common::StartTime;
use contain::common::protocol::TreeSignal;
use contain::common::{Containment, Pid, ShimArgs, ShimMode, TOKEN_ENV, Token};

use crate::logging;
use crate::server::Shared;
use serde_json::json;

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|p| p.into_inner())
}

/// Runs the containment shim when the kernel was started as one
/// (`agentflagship-kernel --contain-shim <mode> <token> -- <program> <args…>`, design 2.0) and
/// returns its exit code; `None` for a normal start. `main` calls it before anything else is set
/// up: no runtime, no data folder, no database, no panic hook. `argv` excludes the program name
/// and is read without UTF-8 conversion, so the CLI's own arguments pass through unchanged.
pub fn divert_shim_args(argv: &[OsString]) -> Option<i32> {
    if argv.first().is_none_or(|first| first != contain::common::SHIM_FLAG) {
        return None;
    }
    platform_divert(argv)
}

#[cfg(windows)]
fn platform_divert(argv: &[OsString]) -> Option<i32> {
    contain::shim_windows::divert(argv)
}

#[cfg(unix)]
fn platform_divert(argv: &[OsString]) -> Option<i32> {
    // On macOS this reports that there is no shim and returns 125 (design 2.3).
    contain::shim_unix::divert(argv)
}

#[cfg(target_os = "linux")]
static SUBREAPER: std::sync::OnceLock<Result<(), String>> = std::sync::OnceLock::new();

/// Process-wide setup right after the shim check, before the async runtime or any child exists:
/// hardens the current process (Windows DACL/privileges; no-op elsewhere), and on Linux makes the
/// kernel the fallback child subreaper (design 2.2, skipped in `--mcp-stdio` mode, 8.4 #6).
/// Logging is not set up yet, so outcomes are kept for `start`.
pub fn init_process() {
    let _ = contain::harden_current_process(); // outcome kept for contain::hardening_outcome(), to log once logging is up
    #[cfg(target_os = "linux")]
    if !std::env::args_os().skip(1).any(|a| a == "--mcp-stdio") {
        let _ = SUBREAPER.set(contain::linux::set_child_subreaper().map_err(|e| e.to_string()));
    }
}

// ---------------------------------------------------------------------------------------------
// Tokens and known children.

struct Issued {
    token: Token,
    running: bool,
}

/// Every token this kernel start issued (design 2.0: "内核在内存里保存本次启动发出过的所有令牌").
static ISSUED: Mutex<Vec<Issued>> = Mutex::new(Vec::new());

/// A fresh token for one executor attempt, recorded as running.
pub(crate) fn issue_token() -> io::Result<Token> {
    let token = Token::generate()?;
    lock(&ISSUED).push(Issued { token, running: true });
    Ok(token)
}

/// The attempt that carried `token` has ended (its terminal was released).
pub(crate) fn attempt_ended(token: &Token) {
    if let Some(issued) = lock(&ISSUED).iter_mut().find(|i| i.token == *token) {
        issued.running = false;
    }
}

/// How a token found in a process's environment relates to this kernel start.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(crate) enum TokenState {
    /// No token in the environment (or it could not be read).
    Absent,
    /// A token this kernel start never issued.
    Foreign,
    /// The token of an attempt that still runs.
    Running,
    /// The token of an attempt that has ended.
    Ended,
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(crate) fn token_state(token: Option<&Token>) -> TokenState {
    let Some(token) = token else { return TokenState::Absent };
    match lock(&ISSUED).iter().find(|i| i.token == *token) {
        None => TokenState::Foreign,
        Some(i) if i.running => TokenState::Running,
        Some(_) => TokenState::Ended,
    }
}

static SPAWN: Mutex<()> = Mutex::new(());

/// The kernel-wide lock around starting a child process. Hold the guard across every spawn
/// (`Command::spawn`, tokio's or std's, and the terminal's `openpty` → `spawn_command`).
///
/// Why (POSIX): portable-pty 0.9.0 calls `libc::openpty` and only afterwards sets `FD_CLOEXEC`
/// on the two descriptors (`unix.rs:22-66`); a child forked by another thread in between keeps
/// the master or slave of another executor's terminal for life (it could type into that
/// executor's CLI or read its output, and an inherited slave keeps the pseudoterminal from
/// closing). With every spawn under this lock no fork can fall into that window. portable-pty's
/// own child closes every inherited descriptor above 2 (`close_random_fds`), so only children
/// started some other way are at risk, but the lock is taken for all.
///
/// Windows needs no lock (std and tokio serialise their spawns internally, portable-pty creates
/// the pseudoconsole's pipes not inheritable and calls `CreateProcessW` with
/// `bInheritHandles = FALSE`); the lock is the same there, merely unneeded.
///
/// Never spawn while holding it from a thread that waits for another spawn, and keep the section
/// short: no waiting for the child.
pub fn spawn_lock() -> std::sync::MutexGuard<'static, ()> {
    lock(&SPAWN)
}

/// Children the kernel started itself and waits for (pinned terminal leaders and process-layer
/// children). The adopted-children sweep never touches them (design 2.2: "已知表来自 process/pty
/// 的登记").
static KNOWN: LazyLock<Mutex<HashSet<Pid>>> = LazyLock::new(Mutex::default);

/// Records a child this process started and will reap itself.
pub fn register_child(pid: Pid) {
    lock(&KNOWN).insert(pid);
}

/// Forgets a child recorded with [`register_child`], once it has been reaped.
pub fn unregister_child(pid: Pid) {
    lock(&KNOWN).remove(&pid);
}

/// RAII guard that registers a child PID in `KNOWN` on creation and unregisters it automatically
/// on [`KnownChildGuard::unregister`] or [`Drop`].
pub(crate) struct KnownChildGuard {
    pid: Pid,
    active: AtomicBool,
}

impl KnownChildGuard {
    pub(crate) fn register(pid: Pid) -> Self {
        register_child(pid);
        Self { pid, active: AtomicBool::new(true) }
    }

    pub(crate) fn unregister(&self) {
        if self.active.swap(false, Ordering::SeqCst) {
            unregister_child(self.pid);
        }
    }
}

impl Drop for KnownChildGuard {
    fn drop(&mut self) {
        self.unregister();
    }
}

/// Snapshot of all currently registered child process ids.
pub fn known_children() -> Vec<Pid> {
    lock(&KNOWN).iter().copied().collect()
}

#[cfg(test)]
pub(crate) fn is_known_child(pid: Pid) -> bool {
    lock(&KNOWN).contains(&pid)
}

/// What to do with one process the kernel adopted as subreaper (design 2.2, 6, 9.2 #5).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(crate) enum Adopted {
    /// A zombie: reap it with a directed `waitpid`.
    Reap,
    /// Carries the token of a running attempt: that executor's confirmation handles it.
    Leave,
    /// Carries the token of an ended attempt, but executors run: kill it later.
    Wait,
    /// Carries the token of an ended attempt and nothing runs (or the kernel shuts down): kill it.
    Kill,
    /// No token of ours: only report it, never signal it.
    Report,
}

/// The rules of 2.2 for one adopted process. `idle` is true when no executor terminal runs, or
/// at shutdown.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(crate) fn judge_adopted(zombie: bool, token: TokenState, idle: bool) -> Adopted {
    if zombie {
        return Adopted::Reap;
    }
    match token {
        TokenState::Running => Adopted::Leave,
        TokenState::Ended if idle => Adopted::Kill,
        TokenState::Ended => Adopted::Wait,
        TokenState::Absent | TokenState::Foreign => Adopted::Report,
    }
}

// ---------------------------------------------------------------------------------------------
// Kernel services.

#[cfg(target_os = "linux")]
static CONTROL: std::sync::OnceLock<Option<contain::linux::control::ControlServer>> = std::sync::OnceLock::new();

/// The control server the Linux shims connect back to (2.2.1), bound on first use. `None` when no
/// address could be bound: executors then start without the shim (degraded, logged once).
#[cfg(target_os = "linux")]
fn control() -> Option<&'static contain::linux::control::ControlServer> {
    use contain::linux::control::{ControlServer, ControlSocket};
    CONTROL
        .get_or_init(|| match ControlSocket::bind().and_then(ControlServer::start) {
            Ok(server) => Some(server),
            Err(error) => {
                logging::warn(
                    "CONTAIN",
                    "无法监听收容垫片的控制套接字，执行成员改为降级启动（只有进程组和令牌）",
                    json!({ "error": error.to_string() }),
                );
                None
            }
        })
        .as_ref()
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum HardeningLog {
    Info(&'static str),
    Warn { message: &'static str, error: Option<String> },
}

/// Maps [`contain::hardening_outcome`] to the log entry [`start`] emits.
/// `active_platform` is true only on platforms where hardening actually does work (Windows), so
/// other platforms never emit a misleading "enabled" line.
fn hardening_log(active_platform: bool, outcome: Option<&Result<(), String>>) -> Option<HardeningLog> {
    match outcome {
        Some(Ok(())) if active_platform => Some(HardeningLog::Info("内核进程加固已启用")),
        Some(Ok(())) => None,
        Some(Err(error)) => Some(HardeningLog::Warn { message: "内核进程加固失败", error: Some(error.clone()) }),
        None => Some(HardeningLog::Warn { message: "内核进程加固尚未执行（init_process 未调用）", error: None }),
    }
}

fn log_hardening_outcome() {
    match hardening_log(cfg!(windows), contain::hardening_outcome()) {
        Some(HardeningLog::Info(message)) => logging::info("CONTAIN", message, json!({})),
        Some(HardeningLog::Warn { message, error: Some(error) }) => logging::warn("CONTAIN", message, json!({ "error": error })),
        Some(HardeningLog::Warn { message, error: None }) => logging::warn("CONTAIN", message, json!({})),
        None => {}
    }
}

/// Kernel-side containment services of the HTTP kernel, started once the app state exists and
/// before any worker terminal can start: logs the process-hardening outcome, and on Linux starts
/// the control socket (falls back to degraded mode with a warning, never fails the start), the
/// subreaper and cgroup reports, and the sweep of adopted children.
pub async fn start(state: &Shared) {
    log_hardening_outcome();
    #[cfg(target_os = "linux")]
    linux_start(state);
    #[cfg(not(target_os = "linux"))]
    let _ = state;
}

#[cfg(target_os = "linux")]
fn linux_start(state: &Shared) {
    match SUBREAPER.get() {
        Some(Ok(())) => logging::info("CONTAIN", "内核已设为子进程收割者（subreaper）", json!({})),
        Some(Err(error)) => logging::warn("CONTAIN", "无法把内核设为子进程收割者", json!({ "error": error })),
        None => {}
    }
    let cgroup = contain::linux::probe_cgroup();
    logging::info(
        "CONTAIN",
        "cgroup v2 检测（本批只检测不启用）",
        json!({ "path": cgroup.path, "hasKill": cgroup.has_kill, "writable": cgroup.writable, "usable": cgroup.usable() }),
    );
    let runtime_dir = std::env::var_os("XDG_RUNTIME_DIR").filter(|d| !d.is_empty()).map(std::path::PathBuf::from);
    let removed = contain::linux::control::clean_stale_sockets(runtime_dir.as_deref(), std::path::Path::new("/tmp"));
    if removed > 0 {
        logging::info("CONTAIN", "已清理遗留的控制套接字", json!({ "count": removed }));
    }
    if let Some(server) = control() {
        logging::info(
            "CONTAIN",
            "收容垫片控制套接字已就绪",
            json!({ "kind": match server.address() {
            contain::linux::control::Address::Abstract(_) => "abstract",
            contain::linux::control::Address::Path { .. } => "path",
        } }),
        );
    }
    let weak = std::sync::Arc::downgrade(state);
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(SWEEP_EVERY).await;
            let Some(state) = weak.upgrade() else { break };
            let idle = state.pty.running() == 0;
            drop(state);
            let _ = tokio::task::spawn_blocking(move || sweep_adopted(idle)).await;
        }
    });
}

#[cfg(target_os = "linux")]
const SWEEP_EVERY: Duration = Duration::from_secs(2);

/// Adopted processes already reported, so each is logged once.
#[cfg(target_os = "linux")]
static REPORTED: LazyLock<Mutex<HashSet<contain::common::Identity>>> = LazyLock::new(Mutex::default);

/// Selects direct children of `me` that are not in `known` (i.e. adopted orphans).
#[cfg(target_os = "linux")]
fn adopted_children<'a>(table: &'a contain::posix::ProcTable, me: Pid, known: &HashSet<Pid>) -> Vec<&'a contain::posix::ProcEntry> {
    table.entries.iter().filter(|e| e.ppid == me && e.pid != me && !known.contains(&e.pid)).collect()
}

/// One pass over the children the kernel adopted (design 2.2). Children the kernel started itself
/// (both terminals and the process layer) are registered with [`register_child`] and skipped here.
#[cfg(target_os = "linux")]
fn sweep_adopted(idle: bool) {
    use contain::posix::{Signal, Verified, own_pid, own_uid, process_table, read_token};
    // Only a subreaper adopts anything; the MCP process (`--mcp-stdio`) is not one.
    if !matches!(SUBREAPER.get(), Some(Ok(()))) {
        return;
    }
    let me = own_pid();
    let Ok(table) = process_table() else { return };
    let known = lock(&KNOWN).clone();
    let uid = own_uid();
    for entry in adopted_children(&table, me, &known) {
        let token = if entry.uid == uid && !entry.zombie { read_token(entry.pid).ok().flatten() } else { None };
        let state = token_state(token.as_ref());
        match judge_adopted(entry.zombie, state, idle) {
            Adopted::Reap => {
                let _ = contain::linux::reap_adopted(entry);
                lock(&REPORTED).remove(&entry.identity());
            }
            Adopted::Leave | Adopted::Wait => {}
            Adopted::Kill => {
                let killed = Verified::open(&entry.identity()).ok().flatten().is_some_and(|v| v.signal(Signal::Kill).unwrap_or(false));
                logging::info("CONTAIN", "已结束带本次令牌、过继给内核的遗留进程", json!({ "pid": entry.pid, "killed": killed }));
            }
            Adopted::Report => {
                if lock(&REPORTED).insert(entry.identity()) {
                    logging::info(
                        "CONTAIN",
                        "发现过继给内核的进程（不带本次令牌，只报告、不发信号）",
                        json!({ "pid": entry.pid, "pgid": entry.pgid, "sid": entry.sid, "foreignToken": state == TokenState::Foreign }),
                    );
                }
            }
        }
    }
}

/// Shutdown step 6 (design 3.5): terminals still confirming are given up (a last kill, then
/// released), and adopted orphans that carry one of this start's tokens are killed after an
/// identity check; those without a token are left alone. Runs after the database is closed and
/// does not use it.
pub async fn finish(state: &Shared) {
    let left = state.pty.abandon_all(Duration::from_secs(3)).await;
    if left > 0 {
        logging::warn("CONTAIN", "关机时仍有终端未释放", json!({ "terminals": left }));
    }
    #[cfg(target_os = "linux")]
    let _ = tokio::task::spawn_blocking(|| sweep_adopted(true)).await;
}

// ---------------------------------------------------------------------------------------------
// One terminal.
//
// Everything below is per process and needs none of the services above: the Windows Job is the
// terminal's own, and the Linux control socket is bound on first use ([`control`]) at an address
// made of this process's pid and a random name. So any process that starts terminals with
// `pty::PtyManager` contains them the same way, the MCP process (`--mcp-stdio`, `dispatch_worker`)
// included, and two kernel processes on one machine (the HTTP kernel and an MCP process) never
// share or contest a socket, a Job or a token: each serves only the shims it started. What only
// the HTTP kernel does is the subreaper and its sweep of adopted children (skipped in
// `--mcp-stdio` mode, 8.4 #6); there a shim killed from outside leaves its subtree to init, as
// before. When the MCP process ends, its Jobs close (Windows kill-on-close) and its shims see end
// of file (Linux), so no worker tree outlives it unmanaged; `finish` releases what is left first.

/// How the terminal's process is started when it goes through the shim: this program with these
/// arguments, plus these environment entries.
pub(crate) struct ShimLaunch {
    pub program: OsString,
    pub args: Vec<OsString>,
    pub env: Vec<(OsString, OsString)>,
}

/// The decision [`begin`] made for one terminal, until the process exists.
pub(crate) struct Start {
    token: Token,
    shim: Option<ShimLaunch>,
    #[cfg(windows)]
    job: Option<contain::windows::Job>,
    #[cfg(target_os = "linux")]
    key: Option<contain::common::ShimKey>,
}

/// Arguments of the test binary that make it run [`tests::shim_entry`] (the kernel binary's
/// `main` is not in a test build); the shim command line travels in [`TEST_SHIM_ARGV`].
#[cfg(test)]
pub(crate) const TEST_SHIM_ARGV: &str = "AF_KERNEL_TEST_SHIM_ARGV";

#[cfg_attr(target_os = "macos", allow(dead_code))]
fn shim_launch(token: Token, program: OsString, args: Vec<OsString>) -> io::Result<ShimLaunch> {
    let line = ShimArgs { mode: ShimMode::Pty, token, program, args }.to_args();
    let exe = std::env::current_exe()?.into_os_string();
    #[cfg(not(test))]
    {
        Ok(ShimLaunch { program: exe, args: line, env: Vec::new() })
    }
    #[cfg(test)]
    {
        let line: Vec<String> = line.iter().map(|a| a.to_string_lossy().into_owned()).collect();
        let json = serde_json::to_string(&line).map_err(io::Error::other)?;
        let args = ["containment::tests::shim_entry", "--exact", "--nocapture", "--test-threads=1", "-q"].map(OsString::from).to_vec();
        Ok(ShimLaunch { program: exe, args, env: vec![(TEST_SHIM_ARGV.into(), json.into())] })
    }
}

/// Everything the process layer needs to spawn one Linux pipe-mode containment shim
/// (design `stage1-process-containment.md` 2.2, ruling M2).
#[cfg(target_os = "linux")]
pub(crate) struct PipeShimPrepared {
    pub program: OsString,
    pub args: Vec<OsString>,
    pub env: Vec<(OsString, OsString)>,
    pub key: contain::common::ShimKey,
    pub token: Token,
    pub server: &'static contain::linux::control::ControlServer,
}

/// Prepares a Linux pipe-mode containment shim for a process-layer AI CLI.
/// Returns `Ok(None)` when the control server could not be bound (caller degrades with a warning).
#[cfg(target_os = "linux")]
pub(crate) fn prepare_pipe_shim(program: OsString, args: Vec<OsString>) -> io::Result<Option<PipeShimPrepared>> {
    let Some(server) = control() else { return Ok(None) };
    let token = issue_token()?;
    let prepared = match server.prepare_shim(contain::common::ShimStdio::Pipes, token, program, args) {
        Ok(prepared) => prepared,
        Err(error) => {
            attempt_ended(&token);
            return Err(error);
        }
    };
    let exe = match std::env::current_exe() {
        Ok(exe) => exe.into_os_string(),
        Err(error) => {
            server.gate().revoke(&prepared.key);
            attempt_ended(&token);
            return Err(error);
        }
    };
    #[cfg(not(test))]
    let (shim_program, shim_args, shim_env) = (exe, prepared.args, prepared.env);
    #[cfg(test)]
    let (shim_program, shim_args, shim_env) = {
        let line: Vec<String> = prepared.args.iter().map(|a| a.to_string_lossy().into_owned()).collect();
        let json = match serde_json::to_string(&line) {
            Ok(json) => json,
            Err(error) => {
                server.gate().revoke(&prepared.key);
                attempt_ended(&token);
                return Err(io::Error::other(error));
            }
        };
        let args = ["containment::tests::shim_entry", "--exact", "--nocapture", "--test-threads=1", "-q"].map(OsString::from).to_vec();
        let mut env = prepared.env;
        env.push((TEST_SHIM_ARGV.into(), json.into()));
        (exe, args, env)
    };
    Ok(Some(PipeShimPrepared { program: shim_program, args: shim_args, env: shim_env, key: prepared.key, token, server }))
}

/// Decides how one executor terminal starts (`program` and `args` are the CLI's) and issues its
/// token. Never fails for want of containment: when the shim cannot be used the start is
/// degraded and a warning is logged.
pub(crate) fn begin(program: OsString, args: Vec<OsString>) -> io::Result<Start> {
    let token = issue_token()?;
    #[cfg(windows)]
    {
        let job = match contain::windows::Job::new() {
            Ok(job) => Some(job),
            Err(error) => {
                logging::warn("CONTAIN", "无法创建收容 Job，执行成员改为降级启动", json!({ "error": error.to_string() }));
                None
            }
        };
        let shim = match &job {
            Some(_) => Some(shim_launch(token, program, args)?),
            None => None,
        };
        Ok(Start { token, shim, job })
    }
    #[cfg(target_os = "linux")]
    {
        let Some(server) = control() else { return Ok(Start { token, shim: None, key: None }) };
        let key = server.gate().issue()?;
        let mut shim = shim_launch(token, program, args)?;
        shim.env.push((contain::common::SHIM_ADDR_ENV.into(), server.address().to_env().into()));
        shim.env.push((contain::common::SHIM_KEY_ENV.into(), key.to_hex().into()));
        Ok(Start { token, shim: Some(shim), key: Some(key) })
    }
    #[cfg(target_os = "macos")]
    {
        let _ = (program, args);
        Ok(Start { token, shim: None })
    }
}

impl Start {
    /// The command to start instead of the CLI, when the shim is used.
    pub(crate) fn shim(&self) -> Option<&ShimLaunch> {
        self.shim.as_ref()
    }

    /// The token's environment entry; set on the started process in every mode.
    pub(crate) fn token_env(&self) -> (OsString, OsString) {
        (TOKEN_ENV.into(), self.token.to_hex().into())
    }

    /// Forgets the decision when the process could not be started.
    pub(crate) fn abandon(self) {
        #[cfg(target_os = "linux")]
        if let (Some(key), Some(server)) = (&self.key, control()) {
            server.gate().revoke(key);
        }
        attempt_ended(&self.token);
    }

    /// Takes the started process (`child`, from portable-pty) into containment. Called right
    /// after the spawn, before anything could reap it. On error the process has been ended where
    /// that was possible.
    pub(crate) fn adopt(self, child: &dyn portable_pty::Child) -> io::Result<Contained> {
        let pid = child.process_id().ok_or_else(|| io::Error::other("the terminal's process has no id"))?;
        #[cfg(windows)]
        {
            let raw = child.as_raw_handle().ok_or_else(|| io::Error::other("the terminal's process has no handle"))?;
            let process = contain::windows::Process::from_raw_pinned(raw, pid)?;
            let containment = match &self.job {
                Some(job) => {
                    if let Err(error) = job.assign(&process) {
                        let _ = process.terminate(contain::windows::TERMINATED_EXIT_CODE);
                        attempt_ended(&self.token);
                        return Err(error);
                    }
                    Containment::Job
                }
                None => Containment::Degraded,
            };
            Ok(Contained {
                token: self.token,
                pid,
                containment,
                leader_gone: AtomicBool::new(false),
                released: AtomicBool::new(false),
                process,
                job: Mutex::new(self.job),
            })
        }
        #[cfg(unix)]
        {
            let leader = match contain::posix::Pinned::group_leader(pid) {
                Ok(leader) => leader,
                Err(error) => {
                    attempt_ended(&self.token);
                    return Err(error);
                }
            };
            register_child(pid);
            let not_before = contain::posix::start_time(pid).ok().flatten();
            #[cfg(target_os = "linux")]
            {
                let containment = match (&self.key, control()) {
                    (Some(key), Some(server)) => {
                        server.gate().bind_pid(key, pid);
                        Containment::Subreaper
                    }
                    _ => Containment::Degraded,
                };
                Ok(Contained {
                    token: self.token,
                    pid,
                    containment,
                    leader_gone: AtomicBool::new(false),
                    released: AtomicBool::new(false),
                    leader,
                    not_before,
                    key: self.key,
                    link: Mutex::new(LinkState::Pending),
                })
            }
            #[cfg(target_os = "macos")]
            {
                Ok(Contained {
                    token: self.token,
                    pid,
                    containment: Containment::Group,
                    leader_gone: AtomicBool::new(false),
                    released: AtomicBool::new(false),
                    leader,
                    not_before,
                })
            }
        }
    }
}

/// How the terminal's leader ended (design 3.3 step 1: the shim's report of the CLI on Linux, the
/// shim's exit on Windows, the pinned CLI's exit on macOS).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct LeaderExit {
    pub code: Option<u32>,
    pub signal: Option<String>,
    /// Set when the shim never let the CLI start (Linux: it did not authenticate in time).
    pub setup_failed: Option<String>,
}

#[cfg(unix)]
fn leader_exit(code: Option<i32>, signal: Option<i32>) -> LeaderExit {
    LeaderExit { code: code.map(|c| c as u32), signal: signal.map(contain::posix::signal_name), setup_failed: None }
}

/// The result of one confirmation check (design 3.2): `confirmed` when no member is left and the
/// list was complete; `pids` are the members still seen (for reporting).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Check {
    pub confirmed: bool,
    pub pids: Vec<Pid>,
}

/// Outcome of [`Contained::release`]: whether the shim (on Linux) confirmed its subtree was
/// drained before leaving (design 3.2, K1a M1). On platforms without a control-linked shim
/// (Windows, macOS) or when no shim ran, `confirmed` is `true`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ReleaseOutcome {
    pub confirmed: bool,
    pub remaining: Option<u32>,
}

impl ReleaseOutcome {
    pub(crate) fn confirmed() -> Self {
        Self { confirmed: true, remaining: None }
    }

    pub(crate) fn unconfirmed(remaining: Option<u32>) -> Self {
        Self { confirmed: false, remaining }
    }
}

/// How long the kernel waits for a pinned child to exit (both before and after `SIGKILL`).
#[cfg(unix)]
pub(crate) const REAP_WAIT_LIMIT: Duration = Duration::from_secs(2);

/// Polls `pinned.try_exit()` until the process exits or `limit` passes. Returns `true` if the
/// process exited and can be reaped, `false` on timeout or error.
#[cfg(unix)]
pub(crate) fn wait_exit_bounded(pinned: &contain::posix::Pinned, limit: Duration) -> bool {
    let deadline = std::time::Instant::now() + limit;
    loop {
        match pinned.try_exit() {
            Ok(Some(_)) => return true,
            Err(_) => return false,
            Ok(None) => {
                if std::time::Instant::now() >= deadline {
                    return false;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
        }
    }
}

/// Combines a release outcome with whether the pinned process was actually reaped within the
/// bounded wait: an unreaped process can never be reported as confirmed.
#[cfg(any(unix, test))]
pub(crate) fn apply_reap_outcome(outcome: ReleaseOutcome, reaped: bool) -> ReleaseOutcome {
    if reaped { outcome } else { ReleaseOutcome::unconfirmed(outcome.remaining) }
}

/// Evaluates the shim's reply to `KernelMessage::Exit` (design 3.2, K1a M1): only
/// `Bye { drained: true, .. }` counts as confirmed; `drained: false` or a missing/unexpected reply
/// is unconfirmed.
#[cfg(any(target_os = "linux", test))]
pub(crate) fn judge_bye(answer: Option<&contain::common::protocol::ShimMessage>) -> ReleaseOutcome {
    match answer {
        Some(contain::common::protocol::ShimMessage::Bye { drained: true, .. }) => ReleaseOutcome::confirmed(),
        Some(contain::common::protocol::ShimMessage::Bye { drained: false, remaining, .. }) => {
            ReleaseOutcome::unconfirmed(Some(*remaining))
        }
        _ => ReleaseOutcome::unconfirmed(None),
    }
}

#[cfg(any(target_os = "linux", test))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LinkPhase {
    Pending,
    Up,
    NeverUp,
    Gone,
}

/// Monotonic transition rule for the Linux shim link state: once settled into a terminal state
/// (`NeverUp` or `Gone`), later writers cannot overwrite it (e.g. `wait_leader_inner` cannot
/// flip `Gone` or `NeverUp` back to `Up`).
#[cfg(any(target_os = "linux", test))]
pub(crate) fn advance_link_phase(current: LinkPhase, next: LinkPhase) -> LinkPhase {
    match (current, next) {
        (LinkPhase::Pending, target) => target,
        (LinkPhase::Up, LinkPhase::Gone) => LinkPhase::Gone,
        (stable, _) => stable,
    }
}

/// Outcome of abandoning or releasing a shim while still in `Pending`: if its one-time gate key
/// was revoked while still unused, the shim never authenticated and therefore never spawned the
/// CLI (`NeverUp`); otherwise the CLI may have started (`Gone`, unconfirmed).
#[cfg(any(target_os = "linux", test))]
pub(crate) fn pending_abandon_phase(key_was_unused: bool) -> LinkPhase {
    if key_was_unused { LinkPhase::NeverUp } else { LinkPhase::Gone }
}

/// Settles `Pending` into `NeverUp` or `Gone` via `revoke_unused`, leaving any non-`Pending`
/// phase untouched (without calling `revoke_unused`).
#[cfg(any(target_os = "linux", test))]
pub(crate) fn settle_pending_phase(current: LinkPhase, revoke_unused: impl FnOnce() -> bool) -> LinkPhase {
    if current != LinkPhase::Pending {
        return current;
    }
    advance_link_phase(current, pending_abandon_phase(revoke_unused()))
}

/// Whether `wait_leader_inner` (when exiting without a `ShimLink`) should report `setup_failed`
/// ("执行器没有启动"): only when settlement confirmed [`LinkPhase::NeverUp`].
#[cfg(any(target_os = "linux", test))]
pub(crate) fn should_report_setup_failed(settled: LinkPhase) -> bool {
    settled == LinkPhase::NeverUp
}

#[cfg(target_os = "linux")]
pub(crate) type Request =
    (contain::common::protocol::KernelMessage, std::sync::mpsc::Sender<io::Result<contain::common::protocol::ShimMessage>>);

#[cfg(target_os = "linux")]
#[derive(Clone)]
enum LinkState {
    /// Not authenticated yet (or never: degraded).
    Pending,
    /// Requests go to the thread that owns the link.
    Up(std::sync::mpsc::Sender<Request>),
    /// The shim failed to authenticate before starting any CLI (`setup_failed` or abandoned before
    /// auth). Terminal state.
    NeverUp,
    /// The link ended after having been up (or after `release` when auth may have succeeded).
    /// Terminal state.
    Gone,
}

#[cfg(target_os = "linux")]
impl LinkState {
    fn phase(&self) -> LinkPhase {
        match self {
            LinkState::Pending => LinkPhase::Pending,
            LinkState::Up(_) => LinkPhase::Up,
            LinkState::NeverUp => LinkPhase::NeverUp,
            LinkState::Gone => LinkPhase::Gone,
        }
    }

    fn try_set_up(&mut self, sender: std::sync::mpsc::Sender<Request>) -> bool {
        if advance_link_phase(self.phase(), LinkPhase::Up) == LinkPhase::Up {
            *self = LinkState::Up(sender);
            true
        } else {
            false
        }
    }

    fn set_never_up(&mut self) {
        if advance_link_phase(self.phase(), LinkPhase::NeverUp) == LinkPhase::NeverUp {
            *self = LinkState::NeverUp;
        }
    }

    fn set_gone(&mut self) {
        if advance_link_phase(self.phase(), LinkPhase::Gone) == LinkPhase::Gone {
            *self = LinkState::Gone;
        }
    }
}

/// One executor's containment. All methods block (signals, process scans, requests to the shim):
/// call them from a blocking thread.
pub(crate) struct Contained {
    token: Token,
    pid: Pid,
    containment: Containment,
    /// The leader's exit was observed (pause and resume are refused from then on, design 5).
    leader_gone: AtomicBool,
    released: AtomicBool,
    #[cfg(windows)]
    process: contain::windows::Process,
    #[cfg(windows)]
    job: Mutex<Option<contain::windows::Job>>,
    #[cfg(unix)]
    leader: contain::posix::Pinned,
    #[cfg(unix)]
    not_before: Option<StartTime>,
    #[cfg(target_os = "linux")]
    key: Option<contain::common::ShimKey>,
    #[cfg(target_os = "linux")]
    link: Mutex<LinkState>,
}

/// Sends one request over a shim link channel; `None` when the link thread has exited or the
/// request failed.
#[cfg(target_os = "linux")]
pub(crate) fn ask_sender(
    sender: &std::sync::mpsc::Sender<Request>,
    message: contain::common::protocol::KernelMessage,
) -> Option<contain::common::protocol::ShimMessage> {
    let (reply, answer) = std::sync::mpsc::channel();
    sender.send((message, reply)).ok()?;
    answer.recv().ok()?.ok()
}

/// How long the kernel waits for the shim's answer to one request.
#[cfg(target_os = "linux")]
const REQUEST_LIMIT: Duration = Duration::from_secs(3);

impl Contained {
    /// The pid of the started process (the shim on Windows and Linux).
    pub(crate) fn pid(&self) -> Pid {
        self.pid
    }

    /// The containment this executor runs under (`exitConfirmation.containment`, 4.2).
    pub(crate) fn containment(&self) -> Containment {
        self.containment
    }

    #[cfg(target_os = "linux")]
    fn uses_shim(&self) -> bool {
        self.key.is_some()
    }

    /// Blocks until the leader has exited and returns how. Call once.
    pub(crate) fn wait_leader(&self) -> LeaderExit {
        let exit = self.wait_leader_inner();
        self.leader_gone.store(true, Ordering::SeqCst);
        exit
    }

    #[cfg(windows)]
    fn wait_leader_inner(&self) -> LeaderExit {
        while !self.process.wait(Duration::from_secs(3600)) {}
        LeaderExit { code: self.process.exit_code().ok().flatten(), ..LeaderExit::default() }
    }

    #[cfg(unix)]
    fn wait_direct(&self) -> LeaderExit {
        match self.leader.wait_exit() {
            Ok(exit) => leader_exit(exit.code, exit.signal),
            Err(_) => LeaderExit::default(),
        }
    }

    #[cfg(target_os = "macos")]
    fn wait_leader_inner(&self) -> LeaderExit {
        self.wait_direct()
    }

    #[cfg(target_os = "linux")]
    fn settle_pending(&self, state: &mut LinkState) {
        let settled = settle_pending_phase(state.phase(), || {
            self.key.as_ref().zip(control()).is_some_and(|(key, server)| server.gate().revoke_unused(key))
        });
        match settled {
            LinkPhase::NeverUp => state.set_never_up(),
            LinkPhase::Gone => state.set_gone(),
            LinkPhase::Pending | LinkPhase::Up => {}
        }
    }

    #[cfg(target_os = "linux")]
    fn wait_leader_inner(&self) -> LeaderExit {
        let (Some(key), Some(server)) = (&self.key, control()) else { return self.wait_direct() };
        let deadline = std::time::Instant::now() + contain::common::SHIM_AUTH_LIMIT;
        let link = loop {
            match server.wait_for(self.pid, Duration::from_millis(100)) {
                Ok(link) => break Some(link),
                Err(e) if e.kind() == io::ErrorKind::TimedOut => {}
                Err(_) => break None,
            }
            if self.released.load(Ordering::SeqCst)
                || !matches!(*lock(&self.link), LinkState::Pending)
                || std::time::Instant::now() >= deadline
                || matches!(self.leader.try_exit(), Ok(Some(_)))
            {
                break None;
            }
        };
        for line in server.take_log() {
            logging::warn("CONTAIN", "收容垫片控制连接", json!({ "detail": line }));
        }
        let Some(link) = link else {
            let phase = {
                let mut guard = lock(&self.link);
                self.settle_pending(&mut guard);
                guard.phase()
            };
            server.gate().revoke(key);
            if !should_report_setup_failed(phase) {
                return match self.leader.try_exit() {
                    Ok(Some(exit)) => leader_exit(exit.code, exit.signal),
                    _ => LeaderExit::default(),
                };
            }
            logging::warn("CONTAIN", "收容垫片未连上，执行器没有启动", json!({ "pid": self.pid }));
            let _ = self.leader.signal_group(contain::posix::Signal::Kill);
            if !wait_exit_bounded(&self.leader, REAP_WAIT_LIMIT) {
                logging::warn("CONTAIN", "收容垫片未连上，发送 SIGKILL 后仍未在时限内退出", json!({ "pid": self.pid }));
            }
            return LeaderExit { setup_failed: Some("收容垫片未连上".into()), ..LeaderExit::default() };
        };
        server.gate().revoke(key);
        let (requests, inbox) = std::sync::mpsc::channel::<Request>();
        let (report, reported) = std::sync::mpsc::channel();
        let installed = lock(&self.link).try_set_up(requests);
        if !installed {
            // `kill_tree` or `release` already settled the state while we were waiting; do not
            // overwrite it or leak a link thread.
            link.close();
            return match self.leader.try_exit() {
                Ok(Some(exit)) => leader_exit(exit.code, exit.signal),
                _ => LeaderExit::default(),
            };
        }
        let started = std::thread::Builder::new().name("af-shim-link".into()).spawn(move || link_loop(link, inbox, report));
        if started.is_err() {
            lock(&self.link).set_gone();
        }
        match reported.recv() {
            Ok(Some((code, signal))) => leader_exit(code, signal),
            // The link ended without a report: the shim died or closed it. Its own exit, when known.
            _ => {
                lock(&self.link).set_gone();
                match self.leader.try_exit() {
                    Ok(Some(exit)) => leader_exit(exit.code, exit.signal),
                    _ => LeaderExit::default(),
                }
            }
        }
    }

    /// Sends one request to the shim; `None` when the link is not (or no longer) up.
    #[cfg(target_os = "linux")]
    fn ask(&self, message: contain::common::protocol::KernelMessage) -> Option<contain::common::protocol::ShimMessage> {
        let sender = match &*lock(&self.link) {
            LinkState::Up(sender) => sender.clone(),
            _ => return None,
        };
        ask_sender(&sender, message)
    }

    /// The claim of design 6 for scans of the process table: the token (not before the leader
    /// started), the pinned leader's group and session while the leader is the CLI itself, and on
    /// Linux nothing adopted by the kernel through group or session.
    #[cfg(unix)]
    fn claim(&self) -> contain::posix::Claim {
        let me = contain::posix::own_pid();
        #[cfg(target_os = "linux")]
        let (group, skip, adopted_by) = {
            let link_up = matches!(*lock(&self.link), LinkState::Up(_));
            if self.uses_shim() && link_up {
                // The shim's subtree comes from the shim; skip the shim itself.
                (None, vec![me, self.pid], Some(me))
            } else {
                // Direct start, or the link is not (or no longer) up: the pinned process's own
                // group (a live shim counts as a member then).
                ((!self.leader.is_reaped()).then_some(self.pid), vec![me], Some(me))
            }
        };
        #[cfg(target_os = "macos")]
        let (group, skip, adopted_by) = ((!self.leader.is_reaped()).then_some(self.pid), vec![me], None);
        contain::posix::Claim {
            subtree: None,
            group,
            adopted_by,
            tokens: vec![self.token],
            not_before: self.not_before,
            uid: Some(contain::posix::own_uid()),
            skip,
        }
    }

    /// Sends a stop step, pause or resume to the whole tree. `false` when nothing was signalled:
    /// always on Windows (the polite step is `\x03` on the terminal, which `pty.rs` writes; the
    /// forced step is [`Contained::kill_tree`]; there is no pause, platforms.md 16), and for pause
    /// and resume once the leader has exited (design 5).
    pub(crate) fn signal(&self, signal: TreeSignal) -> bool {
        if self.released.load(Ordering::SeqCst) {
            return false;
        }
        if matches!(signal, TreeSignal::Pause | TreeSignal::Resume) && self.leader_gone.load(Ordering::SeqCst) {
            return false;
        }
        #[cfg(windows)]
        {
            false
        }
        #[cfg(unix)]
        {
            #[cfg(target_os = "linux")]
            if self.uses_shim() {
                use contain::common::protocol::{KernelMessage, ShimMessage};
                if let Some(ShimMessage::Signalled { signalled, .. }) = self.ask(KernelMessage::Signal { signal }) {
                    return signalled > 0;
                }
            }
            self.leader.signal_group(contain::posix::Signal::from(signal)).unwrap_or(false)
        }
    }

    /// The forced step for the whole tree (design 3.2 "强杀"): Windows `TerminateJobObject` (or,
    /// degraded, the snapshot tree kill); Linux the shim's `kill-tree`; POSIX `killpg` through the
    /// pinned leader; and everywhere on POSIX every process claimed by token, through pidfd or a
    /// start-time check.
    pub(crate) fn kill_tree(&self) {
        if self.released.load(Ordering::SeqCst) {
            return;
        }
        #[cfg(windows)]
        {
            match &*lock(&self.job) {
                Some(job) => {
                    let _ = job.terminate(contain::windows::TERMINATED_EXIT_CODE);
                }
                None => {
                    let _ = contain::windows::degraded::kill_tree(&self.process);
                }
            }
        }
        #[cfg(unix)]
        {
            #[cfg(target_os = "linux")]
            if self.uses_shim() {
                let mut guard = lock(&self.link);
                self.settle_pending(&mut guard);
            }
            #[cfg(target_os = "linux")]
            let through_shim = self.uses_shim() && self.ask(contain::common::protocol::KernelMessage::KillTree).is_some();
            #[cfg(not(target_os = "linux"))]
            let through_shim = false;
            if !through_shim {
                let _ = self.leader.signal_group(contain::posix::Signal::Kill);
            }
            if let Ok((members, _)) = contain::posix::members(&self.claim()) {
                let ids: Vec<_> = members.iter().map(|m| m.id).collect();
                contain::posix::signal_all(&ids, contain::posix::Signal::Kill);
            }
        }
    }

    /// Whether the tree is gone (design 3.2). A list that could not be made completely is not a
    /// confirmation (3.2 c).
    pub(crate) fn check(&self) -> Check {
        #[cfg(windows)]
        {
            match &*lock(&self.job) {
                Some(job) => match job.active_processes() {
                    Ok(0) => Check { confirmed: true, pids: Vec::new() },
                    Ok(_) => Check { confirmed: false, pids: job.process_ids().unwrap_or_default() },
                    Err(_) => Check { confirmed: false, pids: Vec::new() },
                },
                // Degraded (2.1): the snapshot kill is best effort; only the root can be checked.
                None => {
                    let running = self.process.is_running();
                    Check { confirmed: !running, pids: if running { vec![self.pid] } else { Vec::new() } }
                }
            }
        }
        #[cfg(unix)]
        {
            let mut pids: Vec<Pid> = Vec::new();
            let mut complete = true;
            #[cfg(target_os = "linux")]
            if self.uses_shim() {
                let link_state = lock(&self.link).clone();
                match link_state {
                    LinkState::Up(sender) => {
                        use contain::common::protocol::{KernelMessage, ShimMessage};
                        match ask_sender(&sender, KernelMessage::List) {
                            Some(ShimMessage::Members { members, complete: whole }) => {
                                pids.extend(members.iter().map(|m| m.pid));
                                complete &= whole;
                            }
                            _ => complete = false,
                        }
                    }
                    LinkState::Pending | LinkState::Gone => {
                        // Pending: auth outcome is not settled yet (CLI may have just spawned).
                        // Gone: control link dropped after the CLI may have started.
                        // In neither case can we confirm the subtree is empty (design 2.2.1, 3.2).
                        complete = false;
                    }
                    LinkState::NeverUp => {
                        // The shim never authenticated and never spawned the CLI; when just sent
                        // SIGKILL (e.g. on abandon), wait up to `REAP_WAIT_LIMIT` for it to exit so
                        // the scan below does not catch the dying shim itself and falsely abandon.
                        let _ = wait_exit_bounded(&self.leader, REAP_WAIT_LIMIT);
                    }
                }
            }
            match contain::posix::members(&self.claim()) {
                Ok((members, whole)) => {
                    complete &= whole;
                    for member in members {
                        if !pids.contains(&member.id.pid) {
                            pids.push(member.id.pid);
                        }
                    }
                }
                Err(_) => complete = false,
            }
            Check { confirmed: complete && pids.is_empty(), pids }
        }
    }

    /// Ends containment (design 2.0 `release()`): Windows closes the Job (kill-on-close ends
    /// whatever is left); Linux tells the shim `exit` (it kills its subtree, waits for it and
    /// leaves) and reaps it; POSIX reaps the pinned leader (a leader still alive gets `SIGKILL`
    /// and is reaped once it exits). The token's attempt is marked ended.
    ///
    /// On Linux with a shim, returns unconfirmed if `Bye` reports `drained == false` or never
    /// arrives (design 3.2, K1a M1), and logs a warning with `remaining`.
    pub(crate) fn release(&self) -> ReleaseOutcome {
        if self.released.swap(true, Ordering::SeqCst) {
            return ReleaseOutcome::confirmed();
        }
        #[cfg(windows)]
        {
            drop(lock(&self.job).take());
        }
        let outcome = {
            #[cfg(target_os = "linux")]
            {
                if !self.uses_shim() {
                    ReleaseOutcome::confirmed()
                } else {
                    let state = {
                        let mut guard = lock(&self.link);
                        self.settle_pending(&mut guard);
                        guard.clone()
                    };
                    if let (Some(key), Some(server)) = (&self.key, control()) {
                        server.gate().revoke(key);
                    }
                    match state {
                        LinkState::NeverUp => {
                            let _ = self.leader.signal_group(contain::posix::Signal::Kill);
                            ReleaseOutcome::confirmed()
                        }
                        LinkState::Up(sender) => {
                            let answer = ask_sender(&sender, contain::common::protocol::KernelMessage::Exit);
                            lock(&self.link).set_gone();
                            if answer.is_none() {
                                let _ = self.leader.signal_group(contain::posix::Signal::Kill);
                            }
                            judge_bye(answer.as_ref())
                        }
                        LinkState::Gone | LinkState::Pending => {
                            let _ = self.leader.signal_group(contain::posix::Signal::Kill);
                            ReleaseOutcome::unconfirmed(None)
                        }
                    }
                }
            }
            #[cfg(not(target_os = "linux"))]
            {
                ReleaseOutcome::confirmed()
            }
        };
        if !outcome.confirmed {
            match outcome.remaining {
                Some(remaining) => {
                    logging::warn(
                        "CONTAIN",
                        "收容垫片退出时子树未清空，视为退出未确认",
                        json!({ "pid": self.pid, "remaining": remaining }),
                    );
                }
                None => {
                    logging::warn("CONTAIN", "收容垫片未返回退出确认（Bye），视为退出未确认", json!({ "pid": self.pid }));
                }
            }
        }
        #[cfg(unix)]
        let outcome = apply_reap_outcome(outcome, self.reap_leader());
        attempt_ended(&self.token);
        outcome
    }

    #[cfg(unix)]
    fn reap_leader(&self) -> bool {
        // A Linux shim told to `exit` leaves right after its `bye`; give it a moment of its own.
        if wait_exit_bounded(&self.leader, REAP_WAIT_LIMIT) {
            let _ = self.leader.reap();
            unregister_child(self.pid);
            return true;
        }
        let _ = self.leader.signal_group(contain::posix::Signal::Kill);
        if wait_exit_bounded(&self.leader, REAP_WAIT_LIMIT) {
            let _ = self.leader.reap();
            unregister_child(self.pid);
            return true;
        }
        // We are giving up on `self.leader` (nothing will call `reap()` on it again). Unregister
        // from `KNOWN` so `sweep_adopted` can reap the zombie once it eventually exits; the OS
        // cannot reuse this PID until we reap it.
        unregister_child(self.pid);
        logging::warn("CONTAIN", "发送 SIGKILL 后进程仍未在时限内退出，无法回收，视为退出未确认", json!({ "pid": self.pid }));
        false
    }
}

impl Drop for Contained {
    fn drop(&mut self) {
        if self.released.swap(true, Ordering::SeqCst) {
            return;
        }
        #[cfg(target_os = "linux")]
        {
            lock(&self.link).set_gone();
            if let (Some(key), Some(server)) = (&self.key, control()) {
                server.gate().revoke(key);
            }
        }
        #[cfg(unix)]
        {
            if !self.leader.is_reaped() && matches!(self.leader.try_exit(), Ok(Some(_))) {
                let _ = self.leader.reap();
            }
            unregister_child(self.pid);
        }
        attempt_ended(&self.token);
    }
}

#[cfg(target_os = "linux")]
pub(crate) fn link_loop(
    mut link: contain::linux::control::ShimLink,
    inbox: std::sync::mpsc::Receiver<Request>,
    report: std::sync::mpsc::Sender<Option<(Option<i32>, Option<i32>)>>,
) {
    use contain::common::protocol::KernelMessage;
    use std::sync::mpsc::TryRecvError;
    let mut reported = false;
    loop {
        match inbox.try_recv() {
            Ok((message, reply)) => {
                let leaving = matches!(message, KernelMessage::Exit);
                let limit = if leaving { contain::common::SHIM_DRAIN_LIMIT + REQUEST_LIMIT } else { REQUEST_LIMIT };
                let answer = link.request(&message, limit);
                let failed = answer.is_err();
                let _ = reply.send(answer);
                if failed || leaving {
                    break;
                }
            }
            Err(TryRecvError::Disconnected) => break,
            Err(TryRecvError::Empty) => match link.recv(Some(std::time::Instant::now() + Duration::from_millis(20))) {
                Ok(Some(contain::common::protocol::ShimMessage::Bye { .. })) => break,
                Ok(Some(_)) => {}
                Ok(None) => break,
                Err(e) if e.kind() == io::ErrorKind::TimedOut => {}
                Err(_) => break,
            },
        }
        if !reported && let Some(exit) = link.cli_exit() {
            reported = true;
            let _ = report.send(Some(exit));
        }
    }
    if !reported {
        let _ = report.send(link.cli_exit());
    }
    link.close();
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Not a test of its own: when the kernel's unit tests start a terminal, the "shim" is this test
    /// binary running only this function (see `shim_launch`). Does nothing in a normal run.
    #[test]
    fn shim_entry() {
        let Some(spec) = std::env::var_os(TEST_SHIM_ARGV) else { return };
        let argv: Vec<String> = serde_json::from_str(&spec.to_string_lossy()).expect("shim argv");
        let argv: Vec<OsString> = argv.into_iter().map(OsString::from).collect();
        std::process::exit(divert_shim_args(&argv).unwrap_or(99));
    }

    #[test]
    fn only_a_shim_command_line_is_diverted() {
        assert_eq!(divert_shim_args(&[]), None);
        assert_eq!(divert_shim_args(&["--mcp-stdio".into()]), None);
        assert_eq!(divert_shim_args(&["--ready-file".into(), contain::common::SHIM_FLAG.into()]), None);
        // A malformed shim command line is the shim's setup failure, not a kernel start.
        assert_eq!(divert_shim_args(&[contain::common::SHIM_FLAG.into()]), Some(contain::common::SHIM_SETUP_FAILED));
    }

    #[test]
    fn tokens_are_remembered_with_their_attempt() {
        let token = issue_token().unwrap();
        assert_eq!(token_state(Some(&token)), TokenState::Running);
        attempt_ended(&token);
        assert_eq!(token_state(Some(&token)), TokenState::Ended);
        assert_eq!(token_state(Some(&Token::generate().unwrap())), TokenState::Foreign);
        assert_eq!(token_state(None), TokenState::Absent);
    }

    #[test]
    fn adopted_processes_follow_the_token_rules() {
        // Zombies are only reaped, whoever they are.
        for token in [TokenState::Absent, TokenState::Foreign, TokenState::Running, TokenState::Ended] {
            assert_eq!(judge_adopted(true, token, false), Adopted::Reap);
        }
        // Without one of our tokens: report only, never a signal, even when idle (9.2 #5).
        assert_eq!(judge_adopted(false, TokenState::Absent, true), Adopted::Report);
        assert_eq!(judge_adopted(false, TokenState::Foreign, true), Adopted::Report);
        // A running attempt's process is that executor's member.
        assert_eq!(judge_adopted(false, TokenState::Running, true), Adopted::Leave);
        // An ended attempt's process is killed only when nothing runs (or at shutdown).
        assert_eq!(judge_adopted(false, TokenState::Ended, false), Adopted::Wait);
        assert_eq!(judge_adopted(false, TokenState::Ended, true), Adopted::Kill);
    }

    #[test]
    fn known_children_are_registered_and_forgotten() {
        register_child(4_000_000_001);
        assert!(is_known_child(4_000_000_001));
        unregister_child(4_000_000_001);
        assert!(!is_known_child(4_000_000_001));
    }

    #[test]
    fn known_child_guard_unregisters_on_drop_and_unwind() {
        let pid_drop = 4_000_000_011;
        {
            let _guard = KnownChildGuard::register(pid_drop);
            assert!(is_known_child(pid_drop));
        }
        assert!(!is_known_child(pid_drop));

        let pid_unwind = 4_000_000_012;
        let _ = std::panic::catch_unwind(|| {
            let _guard = KnownChildGuard::register(pid_unwind);
            assert!(is_known_child(pid_unwind));
            panic!("simulated unwind");
        });
        assert!(!is_known_child(pid_unwind));
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn sweep_adopted_skips_running_process_layer_children() {
        let registry = std::sync::Arc::new(crate::process::Registry::default());
        let spec = crate::process::Spec::new("sleep", ["30"]);
        let running = crate::process::spawn_in(spec, &registry).unwrap();
        let pid = running.pid().unwrap();
        assert!(is_known_child(pid));

        let me = contain::posix::own_pid();
        let table = contain::posix::process_table().unwrap();
        assert!(table.entries.iter().any(|e| e.pid == pid && e.ppid == me));
        let known = lock(&KNOWN).clone();
        assert!(adopted_children(&table, me, &known).iter().all(|e| e.pid != pid));

        let _ = running.stop().await;
        assert!(!is_known_child(pid));
    }

    #[test]
    fn hardening_outcome_maps_to_expected_log_level_and_message() {
        let ok: Result<(), String> = Ok(());
        let err: Result<(), String> = Err("access denied".into());

        assert_eq!(hardening_log(true, Some(&ok)), Some(HardeningLog::Info("内核进程加固已启用")));
        assert_eq!(hardening_log(false, Some(&ok)), None);

        assert_eq!(
            hardening_log(true, Some(&err)),
            Some(HardeningLog::Warn { message: "内核进程加固失败", error: Some("access denied".into()) })
        );
        assert_eq!(
            hardening_log(false, Some(&err)),
            Some(HardeningLog::Warn { message: "内核进程加固失败", error: Some("access denied".into()) })
        );

        assert_eq!(
            hardening_log(true, None),
            Some(HardeningLog::Warn { message: "内核进程加固尚未执行（init_process 未调用）", error: None })
        );
        assert_eq!(
            hardening_log(false, None),
            Some(HardeningLog::Warn { message: "内核进程加固尚未执行（init_process 未调用）", error: None })
        );
    }

    #[test]
    fn bye_outcome_requires_drained_true() {
        use contain::common::protocol::ShimMessage;

        assert_eq!(judge_bye(Some(&ShimMessage::Bye { code: 0, drained: true, remaining: 0 })), ReleaseOutcome::confirmed());
        assert_eq!(judge_bye(Some(&ShimMessage::Bye { code: 0, drained: false, remaining: 3 })), ReleaseOutcome::unconfirmed(Some(3)));
        assert_eq!(judge_bye(None), ReleaseOutcome::unconfirmed(None));
        assert_eq!(judge_bye(Some(&ShimMessage::Members { members: Vec::new(), complete: true })), ReleaseOutcome::unconfirmed(None));
    }

    #[test]
    fn link_phase_transitions_are_monotonic_and_never_overwrite_terminal_states() {
        // From Pending, any target is allowed.
        assert_eq!(advance_link_phase(LinkPhase::Pending, LinkPhase::Up), LinkPhase::Up);
        assert_eq!(advance_link_phase(LinkPhase::Pending, LinkPhase::NeverUp), LinkPhase::NeverUp);
        assert_eq!(advance_link_phase(LinkPhase::Pending, LinkPhase::Gone), LinkPhase::Gone);

        // From Up, only Gone is allowed; NeverUp/Pending cannot downgrade it.
        assert_eq!(advance_link_phase(LinkPhase::Up, LinkPhase::Gone), LinkPhase::Gone);
        assert_eq!(advance_link_phase(LinkPhase::Up, LinkPhase::NeverUp), LinkPhase::Up);
        assert_eq!(advance_link_phase(LinkPhase::Up, LinkPhase::Pending), LinkPhase::Up);

        // Terminal states (NeverUp, Gone) can never be overwritten (e.g. by a late wait_leader_inner).
        for next in [LinkPhase::Pending, LinkPhase::Up, LinkPhase::NeverUp, LinkPhase::Gone] {
            assert_eq!(advance_link_phase(LinkPhase::NeverUp, next), LinkPhase::NeverUp);
            assert_eq!(advance_link_phase(LinkPhase::Gone, next), LinkPhase::Gone);
        }

        // Pending abandon/release decides NeverUp iff the one-time gate key was still unused.
        assert_eq!(pending_abandon_phase(true), LinkPhase::NeverUp);
        assert_eq!(pending_abandon_phase(false), LinkPhase::Gone);
    }

    #[test]
    fn missing_link_only_reports_setup_failed_when_settled_never_up() {
        // Pending + key still unused -> NeverUp, safe to report setup_failed.
        let settled = settle_pending_phase(LinkPhase::Pending, || true);
        assert_eq!(settled, LinkPhase::NeverUp);
        assert!(should_report_setup_failed(settled));

        // Pending + key already accepted by shim -> Gone, must not claim executor never started.
        let settled = settle_pending_phase(LinkPhase::Pending, || false);
        assert_eq!(settled, LinkPhase::Gone);
        assert!(!should_report_setup_failed(settled));

        // Already settled to Gone (e.g. by release()) -> never downgraded to NeverUp, never calls revoke_unused.
        let settled = settle_pending_phase(LinkPhase::Gone, || panic!("must not re-check key once settled"));
        assert_eq!(settled, LinkPhase::Gone);
        assert!(!should_report_setup_failed(settled));

        // Already settled to NeverUp -> keeps NeverUp without re-checking key.
        let settled = settle_pending_phase(LinkPhase::NeverUp, || panic!("must not re-check key once settled"));
        assert_eq!(settled, LinkPhase::NeverUp);
        assert!(should_report_setup_failed(settled));
    }

    #[test]
    fn unreaped_process_downgrades_release_outcome_to_unconfirmed() {
        assert_eq!(apply_reap_outcome(ReleaseOutcome::confirmed(), true), ReleaseOutcome::confirmed());
        assert_eq!(apply_reap_outcome(ReleaseOutcome::confirmed(), false), ReleaseOutcome::unconfirmed(None));
        assert_eq!(apply_reap_outcome(ReleaseOutcome::unconfirmed(Some(2)), false), ReleaseOutcome::unconfirmed(Some(2)));
        assert_eq!(apply_reap_outcome(ReleaseOutcome::unconfirmed(Some(2)), true), ReleaseOutcome::unconfirmed(Some(2)));
    }
}
