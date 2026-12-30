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
//!   session; members are its process group, its session and the token. On macOS a guard process
//!   (`contain::macos::TreeGuard`) stands by, which ends the tree if the kernel dies.
//!
//! Kernel-wide (Linux): the kernel is a child subreaper (`init_process`), listens on the control
//! socket, and every 2 s looks at the children it adopted: zombies are reaped with a directed
//! `waitpid`, processes with a token of an attempt that has ended are killed when no terminal
//! runs (and at shutdown), everything else is only reported (2.2, 9.2 #5).

#[cfg(target_os = "linux")]
use std::collections::HashSet;
use std::ffi::OsString;
use std::io;
#[cfg(target_os = "linux")]
use std::sync::LazyLock;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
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
    contain::shim_unix::divert(argv)
}

#[cfg(target_os = "linux")]
static SUBREAPER: std::sync::OnceLock<Result<(), String>> = std::sync::OnceLock::new();

/// Process-wide setup right after the shim check, before the async runtime or any child exists:
/// hardens the current process (Windows DACL/privileges; no-op elsewhere), on Windows ties every
/// child to the life of this process ([`contain::windows::tie_children`]), and on Linux makes the
/// kernel the fallback child subreaper (design 2.2, skipped in `--mcp-stdio` mode, 8.4 #6).
/// Logging is not set up yet, so outcomes are kept for `start`.
pub fn init_process() {
    let _ = contain::harden_current_process(); // outcome kept for contain::hardening_outcome(), to log once logging is up
    #[cfg(windows)]
    let _ = contain::windows::tie_children(); // asked again, and logged, in `start`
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

// ---------------------------------------------------------------------------------------------
// Kernel services.

#[cfg(unix)]
static CONTROL: std::sync::OnceLock<Option<contain::posix::control::ControlServer>> = std::sync::OnceLock::new();

#[cfg(all(unix, not(test)))]
static CONTROL_CLOSED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The control server the Unix shims connect back to (2.2.1, MSH), bound on first use. `None` when
/// no address could be bound or after [`finish`] closed the control server: callers then start
/// without the shim (degraded, logged once).
#[cfg(unix)]
fn control() -> Option<&'static contain::posix::control::ControlServer> {
    use contain::posix::control::{ControlServer, ControlSocket};
    #[cfg(not(test))]
    if CONTROL_CLOSED.load(std::sync::atomic::Ordering::Acquire) {
        return None;
    }
    CONTROL
        .get_or_init(|| match ControlSocket::bind().and_then(ControlServer::start) {
            Ok(server) => Some(server),
            Err(error) => {
                logging::warn(
                    "CONTAIN",
                    "无法监听收容垫片的控制套接字，改为降级启动（只有进程组和令牌）",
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
    #[cfg(windows)]
    if let Err(error) = contain::windows::tie_children() {
        logging::warn(
            "CONTAIN",
            "无法把子进程和内核的生命周期绑定，内核在启动子进程的瞬间被强行结束时可能留下残留进程",
            json!({ "error": error.to_string() }),
        );
    }
    #[cfg(target_os = "linux")]
    linux_start(state);
    #[cfg(target_os = "macos")]
    macos_start();
    #[cfg(not(target_os = "linux"))]
    let _ = state;
}

#[cfg(target_os = "macos")]
fn macos_start() {
    let runtime_dir = std::env::var_os("XDG_RUNTIME_DIR").filter(|d| !d.is_empty()).map(std::path::PathBuf::from);
    let removed = contain::posix::control::clean_stale_sockets(runtime_dir.as_deref(), std::path::Path::new("/tmp"));
    if removed > 0 {
        logging::info("CONTAIN", "已清理遗留的控制套接字", json!({ "count": removed }));
    }
    if control().is_some() {
        logging::info("CONTAIN", "收容垫片控制套接字已就绪", json!({ "kind": "path" }));
    }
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
    let removed = contain::posix::control::clean_stale_sockets(runtime_dir.as_deref(), std::path::Path::new("/tmp"));
    if removed > 0 {
        logging::info("CONTAIN", "已清理遗留的控制套接字", json!({ "count": removed }));
    }
    if let Some(server) = control() {
        logging::info(
            "CONTAIN",
            "收容垫片控制套接字已就绪",
            json!({ "kind": match server.address() {
            contain::posix::control::Address::Abstract(_) => "abstract",
            contain::posix::control::Address::Path { .. } => "path",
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
    // In this order. A child of our own in the table was created before it was read; if its creation is
    // over by now, it is registered.
    let creating = being_created();
    let known = children::known();
    let uid = own_uid();
    for entry in adopted_children(&table, me, &known) {
        let token = if entry.uid == uid && !entry.zombie { read_token(entry.pid).ok().flatten() } else { None };
        let state = token_state(token.as_ref());
        match spare_the_unregistered(judge_adopted(entry.zombie, state, idle), creating) {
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

/// Selects the terminal-release wait cap for [`finish_with_budget`]: the short unconfirmed cap
/// when every remaining terminal is already `Unconfirmed`/`Abandoned`, otherwise the normal cap.
pub(crate) fn finish_wait_cap(pty: &crate::pty::PtyManager) -> Duration {
    if pty.all_unconfirmed() { crate::shutdown::ABANDON_UNCONFIRMED_WAIT } else { crate::shutdown::FINISH_ABANDON_WAIT }
}

/// Shutdown step 6 (design 3.5): terminals still confirming are given up (a last kill, then
/// released), and adopted orphans that carry one of this start's tokens are killed after an
/// identity check; those without a token are left alone. Runs after the database is closed and
/// does not use it.
///
/// Caps the terminal-release wait by `budget.for_finish(...)` (using the short unconfirmed cap
/// when all remaining terminals are already `Unconfirmed`/`Abandoned`), and always executes the
/// non-blocking cleanup (`sweep_adopted` and control-socket removal).
pub async fn finish_with_budget(state: &Shared, budget: crate::shutdown::ShutdownBudget) {
    let cap = finish_wait_cap(&state.pty);
    let left = state.pty.abandon_all(budget.for_finish(cap)).await;
    if left > 0 {
        logging::warn("CONTAIN", "关机时仍有终端未释放", json!({ "terminals": left }));
    }
    #[cfg(target_os = "linux")]
    let _ = tokio::task::spawn_blocking(|| sweep_adopted(true)).await;
    // In unit tests all tests share the process-wide `CONTROL` server, and tests such as MCP
    // `serve_inner` call `finish()` before other tests start shims — leave the socket files intact
    // under `cfg(test)`. In production builds, mark the server closed first so any late caller of
    // `control()` degrades immediately instead of waiting 5 s on a removed socket path.
    #[cfg(all(unix, not(test)))]
    {
        CONTROL_CLOSED.store(true, std::sync::atomic::Ordering::Release);
        if let Some(Some(server)) = CONTROL.get() {
            server.cleanup_socket_files();
        }
    }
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
    /// Who was there before the CLI started.
    #[cfg(target_os = "macos")]
    lineage: contain::macos::Lineage,
    /// Ends the tree if this process dies; `None` when it could not be started (logged).
    #[cfg(target_os = "macos")]
    guard: Option<contain::macos::TreeGuard>,
}

/// Arguments of the test binary that make it run [`tests::shim_entry`] (the kernel binary's
/// `main` is not in a test build); the shim command line travels in [`TEST_SHIM_ARGV`].
#[cfg(test)]
pub(crate) const TEST_SHIM_ARGV: &str = "AF_KERNEL_TEST_SHIM_ARGV";

#[cfg_attr(target_os = "macos", allow(dead_code))]
fn shim_launch(token: Token, program: OsString, args: Vec<OsString>) -> io::Result<ShimLaunch> {
    own_program(ShimArgs { mode: ShimMode::Pty, token, program, args }.to_args())
}

/// This program, started with a hidden command line ([`divert_shim_args`]).
fn own_program(line: Vec<OsString>) -> io::Result<ShimLaunch> {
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

/// Everything the process layer needs to spawn one Unix pipe-mode containment shim
/// (design `stage1-process-containment.md` 2.2, ruling M2, MSH).
#[cfg(unix)]
pub(crate) struct PipeShimPrepared {
    pub program: OsString,
    pub args: Vec<OsString>,
    pub env: Vec<(OsString, OsString)>,
    pub key: contain::common::ShimKey,
    pub token: Token,
    pub server: &'static contain::posix::control::ControlServer,
}

/// Prepares a Unix (Linux / macOS) pipe-mode containment shim for a process-layer AI CLI.
/// Returns `Ok(None)` when the control server could not be bound (caller degrades with a warning).
#[cfg(unix)]
pub(crate) fn prepare_pipe_shim(program: OsString, args: Vec<OsString>) -> io::Result<Option<PipeShimPrepared>> {
    let Some(server) = control_for_start() else { return Ok(None) };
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

/// How long a start waits for the guard to get ready, at most.
#[cfg(target_os = "macos")]
const GUARD_READY_LIMIT: Duration = Duration::from_secs(5);

/// Starts the guard of one terminal, before the CLI.
#[cfg(target_os = "macos")]
fn start_guard(token: &Token) -> io::Result<contain::macos::TreeGuard> {
    use contain::macos::TreeGuard;
    let launch = own_program(TreeGuard::args(token))?;
    let mut command = TreeGuard::command(&launch.program, &launch.args, &launch.env);
    // Known until it is ready, or ended because it is not; from then on `TreeGuard` reaps it.
    let (child, _known) = crate::process::create(&mut command)?;
    TreeGuard::ready(child, GUARD_READY_LIMIT)
}

#[cfg(target_os = "macos")]
fn warn_unguarded(error: &io::Error) {
    logging::warn("CONTAIN", "看护进程不可用：如果内核被强行结束，这名成员启动的进程可能继续运行", json!({ "error": error.to_string() }));
}

/// A Job of its own for one tree.
#[cfg(windows)]
pub(crate) fn new_job() -> io::Result<contain::windows::Job> {
    #[cfg(test)]
    if denied::is_denied() {
        return Err(io::Error::other("denied by the test"));
    }
    contain::windows::Job::new()
}

/// The control server for a start through the shim, if it can have one.
#[cfg(unix)]
fn control_for_start() -> Option<&'static contain::posix::control::ControlServer> {
    #[cfg(test)]
    if denied::is_denied() {
        return None;
    }
    control()
}

/// Decides how one executor terminal starts (`program` and `args` are the CLI's) and issues its
/// token. Never fails for want of containment: when the shim cannot be used the start is
/// degraded and a warning is logged.
pub(crate) fn begin(program: OsString, args: Vec<OsString>) -> io::Result<Start> {
    let token = issue_token()?;
    #[cfg(windows)]
    {
        let job = match new_job() {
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
        let Some(server) = control_for_start() else { return Ok(Start { token, shim: None, key: None }) };
        let key = server.gate().issue()?;
        let mut shim = shim_launch(token, program, args)?;
        shim.env.push((contain::common::SHIM_ADDR_ENV.into(), server.address().to_env().into()));
        shim.env.push((contain::common::SHIM_KEY_ENV.into(), key.to_hex().into()));
        Ok(Start { token, shim: Some(shim), key: Some(key) })
    }
    #[cfg(target_os = "macos")]
    {
        let _ = (program, args);
        let guard = start_guard(&token).inspect_err(warn_unguarded).ok();
        Ok(Start { token, shim: None, lineage: contain::macos::Lineage::before_start(), guard })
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
        #[cfg(target_os = "macos")]
        if let Some(guard) = &self.guard {
            guard.done();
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
                halted: AtomicBool::new(false),
                #[cfg(unix)]
                stopped: Mutex::default(),
                released: AtomicBool::new(false),
                process,
                job: Mutex::new(self.job),
                suspended: Mutex::default(),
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
                    halted: AtomicBool::new(false),
                    #[cfg(unix)]
                    stopped: Mutex::default(),
                    released: AtomicBool::new(false),
                    leader,
                    not_before,
                    key: self.key,
                    link: Mutex::new(LinkState::Pending),
                })
            }
            #[cfg(target_os = "macos")]
            {
                self.lineage.follow(pid);
                if let Some(guard) = &self.guard {
                    let _ = guard.root(pid, not_before).inspect_err(warn_unguarded);
                }
                Ok(Contained {
                    token: self.token,
                    pid,
                    containment: Containment::Group,
                    leader_gone: AtomicBool::new(false),
                    halted: AtomicBool::new(false),
                    #[cfg(unix)]
                    stopped: Mutex::default(),
                    released: AtomicBool::new(false),
                    leader,
                    not_before,
                    lineage: self.lineage,
                    guard: self.guard,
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

#[cfg(unix)]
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
    /// Whether a pause stands, or went only halfway.
    halted: AtomicBool,
    /// Whom a pause stopped, until all of them were let go.
    #[cfg(unix)]
    stopped: Mutex<Vec<contain::common::Identity>>,
    /// The members a pause stopped, to resume just those.
    #[cfg(windows)]
    suspended: Mutex<contain::windows::Suspended>,
    #[cfg(unix)]
    leader: contain::posix::Pinned,
    #[cfg(unix)]
    not_before: Option<StartTime>,
    #[cfg(target_os = "linux")]
    key: Option<contain::common::ShimKey>,
    #[cfg(target_os = "linux")]
    link: Mutex<LinkState>,
    /// Descent from the leader, for members whose environment macOS withholds or has no token.
    #[cfg(target_os = "macos")]
    lineage: contain::macos::Lineage,
    #[cfg(target_os = "macos")]
    guard: Option<contain::macos::TreeGuard>,
}

/// Sends one request over a shim link channel; `None` when the link thread has exited or the
/// request failed.
#[cfg(unix)]
pub(crate) fn ask_sender(
    sender: &std::sync::mpsc::Sender<Request>,
    message: contain::common::protocol::KernelMessage,
) -> Option<contain::common::protocol::ShimMessage> {
    let (reply, answer) = std::sync::mpsc::channel();
    sender.send((message, reply)).ok()?;
    answer.recv().ok()?.ok()
}

/// How long the kernel waits for the shim's answer to one request.
#[cfg(unix)]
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

    /// Whether the leader has exited, asked of the system and not only of `wait_leader`. Never blocks.
    pub(crate) fn leader_left(&self) -> bool {
        if self.leader_gone.load(Ordering::SeqCst) {
            return true;
        }
        #[cfg(windows)]
        {
            self.process.wait(Duration::ZERO)
        }
        #[cfg(unix)]
        {
            matches!(self.leader.try_exit(), Ok(Some(_)))
        }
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
        let mut full = None;
        for line in server.take_log() {
            full = full.or_else(|| crate::open_files::reason(&line));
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
            return LeaderExit { setup_failed: Some(full.unwrap_or_else(|| "收容垫片未连上".into())), ..LeaderExit::default() };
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

    /// The live processes [`Contained::claim`] finds, and whether the list is complete: on macOS a
    /// process that cannot be attributed (no token to be seen, descent unknown) makes it incomplete.
    #[cfg(unix)]
    fn members(&self) -> io::Result<(Vec<contain::common::Member>, bool)> {
        #[cfg(target_os = "macos")]
        return contain::posix::members_with(&self.claim(), &self.lineage);
        #[cfg(not(target_os = "macos"))]
        contain::posix::members(&self.claim())
    }

    /// Ends every one of [`Contained::members`], children before their parents.
    #[cfg(unix)]
    fn kill_members(&self) -> io::Result<()> {
        #[cfg(target_os = "macos")]
        return contain::posix::kill_members_with(&self.claim(), &self.lineage);
        #[cfg(not(target_os = "macos"))]
        contain::posix::kill_members(&self.claim())
    }

    /// Sends a stop step to the whole tree. `false` when nothing was signalled: always on Windows
    /// (the polite step is `\x03` on the terminal, which `pty.rs` writes; the forced step is
    /// [`Contained::kill_tree`]).
    pub(crate) fn signal(&self, signal: TreeSignal) -> bool {
        if self.released.load(Ordering::SeqCst) {
            return false;
        }
        #[cfg(windows)]
        {
            let _ = signal;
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
                // A stopped tree: whoever stands in a group of its own before the leader, whose end would let it go on.
                if self.halted.load(Ordering::SeqCst) {
                    let _ = self.kill_members();
                }
                let _ = self.leader.signal_group(contain::posix::Signal::Kill);
            }
            let _ = self.kill_members();
        }
    }

    /// Whether the tree is gone (design 3.2). A list that could not be made completely is not a
    /// confirmation (3.2 c), and on POSIX neither is a single empty one ([`contain::common::scan::confirmed_gone`]).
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
            let (confirmed, pids) = contain::common::scan::confirmed_gone(|| self.look());
            Check { confirmed, pids }
        }
    }

    /// Who is left of the tree now, and whether that is everybody.
    #[cfg(unix)]
    fn look(&self) -> (Vec<Pid>, bool) {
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
        match self.members() {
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
        (pids, complete)
    }

    /// Ends containment (design 2.0 `release()`): Windows closes the Job (kill-on-close ends
    /// whatever is left); Linux tells the shim `exit` (it kills its subtree, waits for it and
    /// leaves) and reaps it; POSIX reaps the pinned leader (a leader still alive gets `SIGKILL`
    /// and is reaped once it exits). The token's attempt is marked ended.
    ///
    /// On Linux with a shim, returns unconfirmed if `Bye` reports `drained == false` or never
    /// arrives (design 3.2, K1a M1), and logs a warning with `remaining`. Of a degraded start only
    /// the leader's end is known, whatever the checks found. Only the first call can say anything.
    pub(crate) fn release(&self) -> ReleaseOutcome {
        if self.released.swap(true, Ordering::SeqCst) {
            return ReleaseOutcome::unconfirmed(None);
        }
        #[cfg(windows)]
        {
            drop(lock(&self.job).take());
        }
        let outcome = {
            #[cfg(target_os = "linux")]
            {
                if !self.uses_shim() {
                    ReleaseOutcome::leader_only()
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
                if self.containment == Containment::Degraded { ReleaseOutcome::leader_only() } else { ReleaseOutcome::confirmed() }
            }
        };
        if !outcome.confirmed && !outcome.leader_only {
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
        if outcome.leader_only {
            logging::warn("CONTAIN", LEADER_ONLY, json!({ "pid": self.pid, "containment": self.containment }));
        }
        #[cfg(target_os = "macos")]
        {
            self.lineage.stop();
            if let Some(guard) = &self.guard {
                guard.done();
            }
        }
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

#[cfg(unix)]
pub(crate) fn link_loop(
    mut link: contain::posix::control::ShimLink,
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

#[path = "containment_children.rs"]
mod children;
pub(crate) use children::KnownChildGuard;
#[cfg(any(target_os = "linux", test))]
use children::{Adopted, being_created, judge_adopted, spare_the_unregistered};
#[cfg(test)]
pub(crate) use children::{held, is_known_child};
pub use children::{known_children, spawn_lock};
#[cfg(any(unix, test))]
pub use children::{register_child, unregister_child};

#[path = "containment_outcome.rs"]
mod outcome;
#[cfg(test)]
pub(crate) use outcome::denied;
#[cfg(test)]
use outcome::pending_abandon_phase;
pub(crate) use outcome::{Check, LEADER_ONLY, ReleaseOutcome};
#[cfg(any(target_os = "linux", test))]
pub(crate) use outcome::{LinkPhase, advance_link_phase, settle_pending_phase, should_report_setup_failed};
#[cfg(any(unix, test))]
pub(crate) use outcome::{apply_reap_outcome, judge_bye};

#[path = "containment_halt.rs"]
mod halt;
pub(crate) use halt::{Halt, Partly};

#[cfg(test)]
#[path = "containment_tests.rs"]
mod tests;
