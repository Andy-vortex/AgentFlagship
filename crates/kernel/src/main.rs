//! AgentFlagship kernel in Rust (stage 2 skeleton). Process contract: docs/kernel-contract/process.md.
//!
//! Starts the HTTP and WebSocket server on 127.0.0.1, publishes the ready message, and stops on
//! SIGINT/SIGTERM (Ctrl-C/Ctrl-Break on Windows) or, with `--exit-when-stdin-closes`, when its
//! standard input reaches end of file. A panic anywhere is fatal: it is logged with secrets
//! masked, the close steps get at most 5 s, and the process exits with code 1.

#![forbid(unsafe_code)]

mod access;
mod accounting;
mod cli;
mod cli_configs;
mod code_index;
// The approved-command runner is called by managed runs, a later kernel stage.
#[allow(dead_code)]
mod consent;
mod containment;
mod db;
mod error;
mod external_read;
mod fsutil;
mod git_version;
mod history;
mod install;
mod instance_lock;
mod logging;
mod mcp;
mod net;
mod numbers;
mod open_files;
mod orchestrator;
mod plan_routes;
mod provider_retry;
mod provider_routes;
mod providers;
mod quota;
mod relays;
mod run_routes;
// Parts of the process API are only used by later kernel stages (workers, runs).
#[allow(dead_code)]
mod process;
#[allow(dead_code)]
mod pty;
mod repo;
mod routes;
mod secret;
mod server;
mod settings_routes;
mod shutdown;
mod skills;
mod sources;
mod ui;
mod uploads;
mod util;
mod workbench;
mod workspace_files;
mod world;
// Work trees are prepared by worker runs, a later kernel stage.
#[allow(dead_code)]
mod worktree;
mod worktree_quarantine;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock, RwLock};
use std::time::Duration;

use serde_json::json;
use tokio::sync::mpsc;

const DEFAULT_PORT: u16 = 3001;
const FATAL_CLOSE_DEADLINE: Duration = Duration::from_secs(5);

// Test-only fault injection for `tests/fatal_exit.rs`. Must never be enabled in release builds or
// packaged binaries; without `fault-injection`, none of the hook code is compiled in.
#[cfg(all(not(debug_assertions), feature = "fault-injection"))]
compile_error!("`fault-injection` feature must never be enabled in release builds");

#[cfg(feature = "fault-injection")]
fn fault_inject_mode() -> Option<String> {
    std::env::var("AF_TEST_FAULT_INJECT").ok().filter(|v| !v.is_empty())
}

#[cfg(feature = "fault-injection")]
fn maybe_inject_after_ready(token: String) {
    if let Some(mode) = fault_inject_mode()
        && matches!(mode.as_str(), "panic" | "hang-on-close" | "double-panic")
    {
        tokio::spawn(async move {
            panic!("injected fatal panic ({mode}) token={token} Bearer {token}");
        });
    }
}

#[cfg(feature = "fault-injection")]
async fn maybe_inject_on_close() {
    match fault_inject_mode().as_deref() {
        Some("double-panic") => panic!("injected second fatal panic during close"),
        Some("hang-on-close") => std::future::pending::<()>().await,
        _ => {}
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stop {
    Signal,
    StdinClosed,
    Fatal,
}

static STOP: OnceLock<mpsc::UnboundedSender<Stop>> = OnceLock::new();
static FATAL: AtomicBool = AtomicBool::new(false);

#[derive(Debug, Default, PartialEq, Eq)]
struct Args {
    version: bool,
    ready_file: Option<PathBuf>,
    dev_ui: bool,
    mcp_stdio: bool,
    exit_when_stdin_closes: bool,
}

/// Reads the arguments the way index.ts and ready-file.ts do; unknown ones are ignored.
fn parse_args(argv: &[String]) -> Args {
    let mut args = Args::default();
    let mut i = 0;
    while i < argv.len() {
        let arg = argv[i].as_str();
        if arg == "--version" {
            args.version = true;
        } else if let Some(value) = arg.strip_prefix("--ready-file=") {
            if args.ready_file.is_none() && !value.is_empty() {
                args.ready_file = Some(PathBuf::from(value));
            }
        } else if arg == "--ready-file" {
            if args.ready_file.is_none()
                && let Some(next) = argv.get(i + 1).filter(|n| !n.starts_with("--"))
            {
                args.ready_file = Some(PathBuf::from(next));
                i += 1;
            }
        } else if arg == "--dev-ui" {
            args.dev_ui = true;
        } else if arg == "--mcp-stdio" {
            args.mcp_stdio = true;
        } else if arg == "--exit-when-stdin-closes" {
            args.exit_when_stdin_closes = true;
        }
        i += 1;
    }
    args
}

fn log_start_failure(message: &str) -> i32 {
    let message = &start_failure(message);
    logging::error("KERNEL", "内核启动失败", json!({ "error": message }));
    eprintln!("[AgentFlagship Kernel] 启动失败: {message}");
    1
}

fn fail_start(message: &str) -> ! {
    std::process::exit(log_start_failure(message));
}

/// Why the kernel does not start; SQLite only says that it could not open the database when no file could be opened.
fn start_failure(message: &str) -> String {
    match open_files::reason_now(message) {
        Some(reason) => format!("{message}。{reason}"),
        None => message.to_string(),
    }
}

/// `PORT`: unset or empty is 3001, `0` picks a free port.
fn port_from_env() -> Result<u16, String> {
    match std::env::var("PORT") {
        Err(_) => Ok(DEFAULT_PORT),
        Ok(value) if value.trim().is_empty() => Ok(DEFAULT_PORT),
        Ok(value) => value.trim().parse::<u16>().map_err(|_| format!("PORT 不是有效的端口号: {value}")),
    }
}

/// `HOST` and `AGENT_OFFICE_HOST` may only name the loopback address.
fn check_host_env() -> Result<(), String> {
    for name in ["HOST", "AGENT_OFFICE_HOST"] {
        if let Ok(value) = std::env::var(name)
            && !value.is_empty()
            && value != "127.0.0.1"
            && value != "localhost"
        {
            return Err("内核只允许本机回环监听".into());
        }
    }
    Ok(())
}

fn workspace_from_env() -> String {
    for name in ["AGENT_OFFICE_WORKSPACE", "INIT_CWD"] {
        if let Ok(value) = std::env::var(name)
            && !value.is_empty()
        {
            return value;
        }
    }
    std::env::current_dir().map(|d| d.to_string_lossy().into_owned()).unwrap_or_else(|_| ".".into())
}

/// Temporary `af-dev-*/session` directory for `--dev-ui`, removed when dropped.
struct DevSessionDir(PathBuf);

impl Drop for DevSessionDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Creates a new owner-only `af-dev-*/session` file under `base_tmp` holding only the token.
fn create_dev_session_file(base_tmp: &Path, token: &str) -> std::io::Result<(DevSessionDir, PathBuf)> {
    for _ in 0..32 {
        let dir = base_tmp.join(format!("af-dev-{}", util::hex(&util::random_bytes::<6>())));
        #[cfg(unix)]
        let created = {
            use std::os::unix::fs::DirBuilderExt;
            std::fs::DirBuilder::new().mode(fsutil::PRIVATE_DIR_MODE).create(&dir)
        };
        #[cfg(not(unix))]
        let created = std::fs::DirBuilder::new().create(&dir);
        match created {
            Ok(()) => {
                let guard = DevSessionDir(dir);
                let file = guard.0.join("session");
                fsutil::write_new_private_file(&file, token.as_bytes())?;
                return Ok((guard, file));
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        }
    }
    Err(std::io::Error::new(std::io::ErrorKind::AlreadyExists, "无法生成唯一的开发凭据目录"))
}

/// Writes the ready message next to `file` (owner-only) and renames it into place.
fn write_ready_file(file: &Path, port: u16, token: &str) -> std::io::Result<()> {
    let message = json!({ "type": "kernel-ready", "port": port, "token": token }).to_string();
    let mut temp = file.as_os_str().to_owned();
    temp.push(format!(".{}.tmp", util::hex(&util::random_bytes::<6>())));
    let temp = PathBuf::from(temp);
    let result = fsutil::write_new_private_file(&temp, message.as_bytes()).and_then(|_| std::fs::rename(&temp, file));
    if result.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    result
}

fn request_stop(reason: Stop) {
    if let Some(stop) = STOP.get() {
        let _ = stop.send(reason);
    }
}

/// Panics are fatal everywhere, including inside tasks the runtime would otherwise survive.
fn install_panic_hook() {
    std::panic::set_hook(Box::new(|info| {
        let location = info.location().map(|l| format!("{}:{}", l.file(), l.line())).unwrap_or_default();
        let payload = info
            .payload()
            .downcast_ref::<&str>()
            .map(|s| s.to_string())
            .or_else(|| info.payload().downcast_ref::<String>().cloned())
            .unwrap_or_else(|| "panic".into());
        logging::error("KERNEL", "内核内部错误，正在退出", json!({ "panic": payload, "at": location }));
        eprintln!("[AgentFlagship Kernel] 内核内部错误，正在退出（详情见 kernel.log）");
        if FATAL.swap(true, Ordering::SeqCst) {
            // A second fatal error while closing ends the process at once.
            std::process::exit(1);
        }
        std::thread::spawn(|| {
            std::thread::sleep(FATAL_CLOSE_DEADLINE);
            std::process::exit(1);
        });
        request_stop(Stop::Fatal);
    }));
}

async fn wait_for_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        let (Ok(mut interrupt), Ok(mut terminate)) = (signal(SignalKind::interrupt()), signal(SignalKind::terminate())) else {
            logging::warn("KERNEL", "无法监听退出信号", json!({}));
            return std::future::pending().await;
        };
        tokio::select! {
            _ = interrupt.recv() => {}
            _ = terminate.recv() => {}
        }
    }
    #[cfg(windows)]
    {
        use tokio::signal::windows;
        let (Ok(mut c), Ok(mut b), Ok(mut close)) = (windows::ctrl_c(), windows::ctrl_break(), windows::ctrl_close()) else {
            logging::warn("KERNEL", "无法监听退出信号", json!({}));
            return std::future::pending().await;
        };
        tokio::select! {
            _ = c.recv() => {}
            _ = b.recv() => {}
            _ = close.recv() => {}
        }
    }
}

fn watch_stdin() {
    let started = std::thread::Builder::new().name("af-stdin".into()).spawn(|| {
        use std::io::Read;
        let mut buffer = [0u8; 4096];
        let mut stdin = std::io::stdin();
        while let Ok(n) = stdin.read(&mut buffer) {
            if n == 0 {
                break;
            }
        }
        request_stop(Stop::StdinClosed);
    });
    if started.is_err() {
        logging::warn("KERNEL", "无法监听标准输入", json!({}));
    }
}

fn main() {
    // Before anything else: `--mcp-stdio` ends when its parent dies, judged against this reading.
    mcp::remember_parent();
    // A containment shim (`--contain-shim …`) runs before anything else is set up.
    if let Some(code) = containment::divert_shim_args(&std::env::args_os().skip(1).collect::<Vec<_>>()) {
        std::process::exit(code);
    }
    containment::init_process();
    let argv: Vec<String> = std::env::args().skip(1).collect();
    let args = parse_args(&argv);
    if args.version {
        println!("agentflagship-kernel {}", env!("CARGO_PKG_VERSION"));
        return;
    }
    install_panic_hook();

    let home = fsutil::home_dir();
    let data_dir = fsutil::data_dir(&home);
    if let Err(error) = fsutil::ensure_private_dir(&data_dir) {
        eprintln!("[AgentFlagship Kernel] 无法创建数据目录: {error}");
        std::process::exit(1);
    }
    logging::init(&data_dir);
    let instance_lock = if args.mcp_stdio {
        None
    } else {
        match instance_lock::acquire(&data_dir) {
            Ok(lock) => Some(lock),
            Err(instance_lock::AcquireError::AlreadyRunning { data_dir, holder }) => {
                let message = instance_lock::already_running_message(&data_dir, &holder);
                logging::error(
                    "KERNEL",
                    "数据目录已有内核在运行，本次未启动",
                    json!({
                        "dataDir": data_dir.to_string_lossy(),
                        "holderPid": holder.pid,
                        "holderPort": holder.port,
                        "exitCode": instance_lock::EXIT_ALREADY_RUNNING,
                        "error": message,
                    }),
                );
                eprintln!("[AgentFlagship Kernel] 启动失败: {message}");
                std::process::exit(instance_lock::EXIT_ALREADY_RUNNING);
            }
            Err(instance_lock::AcquireError::Io(error)) => {
                fail_start(&format!("无法锁定数据目录: {error}"));
            }
        }
    };
    fsutil::tighten_data_dir(&data_dir, &mut |message| logging::warn("FS", &message, json!({})));

    // Before the runtime and the database, the first to need more than a few. Also with `--mcp-stdio`: that process
    // opens the same database, looks for the CLIs, and `dispatch_worker` starts members in it, which inherit the limit.
    open_files::raise_at_start();

    let runtime = match tokio::runtime::Builder::new_multi_thread().enable_all().build() {
        Ok(runtime) => runtime,
        Err(error) => fail_start(&format!("无法启动异步运行时: {error}")),
    };
    let code = if args.mcp_stdio {
        // All other arguments are ignored in this mode (process.md).
        runtime.block_on(mcp::serve(home, data_dir, workspace_from_env()))
    } else {
        runtime.block_on(run(args, home, data_dir, instance_lock.as_ref()))
    };
    runtime.shutdown_timeout(Duration::from_secs(1));
    drop(instance_lock);
    std::process::exit(code);
}

async fn run(args: Args, home: PathBuf, data_dir: PathBuf, instance_lock: Option<&instance_lock::InstanceLock>) -> i32 {
    let (stop_sender, mut stop) = mpsc::unbounded_channel();
    let _ = STOP.set(stop_sender);

    if let Err(error) = check_host_env() {
        return log_start_failure(&error);
    }
    let port = match port_from_env() {
        Ok(port) => port,
        Err(error) => return log_start_failure(&error),
    };
    // The built-in world catalog is checked once; a catalog that fails its checks stops the start.
    if let Err(error) = world::catalog::load() {
        return log_start_failure(&format!("内置商品目录无效: {error}"));
    }
    let workspace = workspace_from_env();

    let dir = data_dir.clone();
    let opened = match tokio::task::spawn_blocking(move || db::open_database(&dir)).await {
        Ok(Ok(opened)) => opened,
        Ok(Err(error)) => return log_start_failure(&error.to_string()),
        Err(error) => return log_start_failure(&format!("数据库线程异常: {error}")),
    };
    if !opened.applied.is_empty() {
        logging::info(
            "DB",
            "数据库已升级",
            json!({ "from": opened.previous_version, "applied": opened.applied, "backup": opened.backup.as_ref().map(|p| p.to_string_lossy().into_owned()) }),
        );
    }
    let database = db::Db::start(opened.conn);
    let secrets = Arc::new(secret::SecretBox::new(data_dir.join("secret.key")));
    {
        let secrets_for_db = secrets.clone();
        match database.call(move |conn| repo::seal_legacy_keys(conn, &secrets_for_db)).await {
            Ok(n) => {
                if n > 0 {
                    logging::info("DB", "已加密旧版明文 API Key", json!({ "count": n }));
                }
                let (dir, secrets) = (data_dir.clone(), secrets.clone());
                if let Ok(files) = tokio::task::spawn_blocking(move || repo::seal_backups(&dir, &secrets)).await
                    && files > 0
                {
                    logging::info("DB", "已加密升级前备份中的旧版明文 API Key", json!({ "files": files }));
                }
            }
            Err(_) => logging::warn("DB", "旧版明文 API Key 加密失败，下次启动重试", json!({})),
        }
    }

    let listener = match tokio::net::TcpListener::bind(("127.0.0.1", port)).await {
        Ok(listener) => listener,
        Err(error) => return log_start_failure(&format!("无法监听 127.0.0.1:{port}: {error}")),
    };
    let port = listener.local_addr().map(|a| a.port()).unwrap_or(port);
    if let Some(lock) = instance_lock {
        lock.record_port(port);
    }
    let access = access::Access::new(port, args.dev_ui);
    logging::add_secret(access.token());

    if let Err(error) = mcp::write_supervisor_config(&data_dir) {
        logging::warn("MCP", "无法写入主控 MCP 配置文件", json!({ "error": error.to_string() }));
    }
    let cli_store = cli::scan(&home).await;
    let first_installed_cli =
        cli_store.iter().find(|c| c["installed"] == true).and_then(|c| c["id"].as_str()).unwrap_or("claude").to_string();
    {
        let (workspace, first) = (workspace.clone(), first_installed_cli.clone());
        if let Err(error) = database.call(move |conn| repo::ensure_default_session(conn, &workspace, &first)).await {
            return log_start_failure(&format!("无法创建默认会话: {}", error.message));
        }
    }
    // Runs that were active when the kernel stopped are dealt with before anyone connects.
    let late = match orchestrator::late::at_start(&data_dir, &database).await {
        Ok(late) => late,
        Err(error) => return log_start_failure(&format!("无法核对中断的运行: {}", error.message)),
    };
    let runs_left = late.runs_left().to_vec();
    // Candidate folders of runs whose repository is out of reach, and that no run names, go on the list of leftovers.
    // Nobody waits for it.
    let references = database.call(|conn| orchestrator::orphans::referenced(conn)).await;
    let owner = orchestrator::orphans::owner_of(&data_dir);
    let candidates = tokio::task::spawn_blocking(move || {
        let references = references.map_err(|e| e.message)?;
        let temp = std::env::temp_dir();
        let mut all = orchestrator::orphans::unaccounted(&temp, owner, &references).map_err(|e| e.to_string())?;
        all.iter_mut().for_each(|kept| kept.path.push("checkout"));
        Ok(all)
    });
    let ui = std::env::var_os("AGENT_OFFICE_UI_DIST").filter(|v| !v.is_empty()).and_then(|dir| ui::Ui::load(Path::new(&dir)));

    let hub = Arc::new(server::Hub::default());
    let pty = pty::PtyManager::new(orchestrator::worker_tap::wrap(server::pty_events(hub.clone())));
    let state = Arc::new(server::AppState {
        access,
        db: database,
        secrets,
        hub,
        pty,
        installs: install::Installs::default(),
        home,
        data_dir: data_dir.clone(),
        workspace,
        ui,
        cli_store: RwLock::new(cli_store),
        first_installed_cli,
        orchestrator: orchestrator::Orchestrator::default(),
        quotas: quota::Tracker::load(&data_dir),
        skills: skills::Library::open(&data_dir),
        relays: relays::Cache::default(),
        code_index: code_index::Indexer::default(),
    });
    // What the database could not take yet goes in after this kernel's next write.
    late.go_on(&state);
    // Salaries written inside other jobs reach sockets as LEDGER_APPENDED once committed.
    world::events::start(&state);
    // Small world, still before anyone connects: balances are checked against the ledger and
    // missed salaries are paid; a check that cannot run is retried in the background. Nothing
    // here stops the kernel; until a check finds the ledger sound only the money routes wait.
    world::check_at_start(&state).await;
    orchestrator::worker_tap::bind(&state);
    containment::start(&state).await;
    // In the background, the folders of members that no conversation uses any more are put on a list. Nothing is deleted.
    worktree::unused::list_on_start(&state, worktree::Worktrees::new(&data_dir), candidates);
    // The model of each CLI is read now; provider balances arrive in the background.
    quota::refresh_cli(&state).await;
    tokio::spawn(quota::refresh_providers_logged(state.clone()));
    // Results that already landed get their missing feedback; nothing is started or merged.
    orchestrator::recovery_ops::reconcile(&state).await;
    tokio::spawn(orchestrator::take_back::note_places(state.clone()));
    // Scheduled tasks: what was missed is noted and cut-off turns are settled first, before
    // orphan working sessions are put back and before any connection or due task can start work.
    if schedule::tick::settle_at_start(&state).await {
        let reset = match state
            .db
            .call(move |conn| orchestrator::runs::put_back_working_sessions(conn, |id| !runs_left.iter().any(|r| r == id)))
            .await
        {
            Ok(reset) => reset,
            Err(error) => fail_start(&format!("无法放回没有在做的会话状态: {}", error.message)),
        };
        if reset > 0 {
            logging::info("SESSION", "已放回没有在做的会话状态", json!({ "count": reset }));
        }
    }
    schedule::tick::start_loop(&state);
    local::cleanup::start(&state);
    let app = server::router(state.clone());

    let (shutdown_sender, shutdown) = tokio::sync::oneshot::channel::<()>();
    let serve = tokio::spawn(async move {
        axum::serve(listener, app)
            .with_graceful_shutdown(async {
                let _ = shutdown.await;
            })
            .await
    });

    let dev_session = if args.dev_ui {
        match create_dev_session_file(&std::env::temp_dir(), state.access.token()) {
            Ok((guard, file)) => {
                println!("[AgentFlagship] 本机开发凭据文件（请勿分享）: {}", file.display());
                let _ = std::io::Write::flush(&mut std::io::stdout());
                Some(guard)
            }
            Err(error) => fail_start(&format!("无法创建本机开发凭据文件: {error}")),
        }
    } else {
        None
    };

    if let Some(file) = &args.ready_file
        && let Err(error) = write_ready_file(file, port, state.access.token())
    {
        drop(dev_session);
        fail_start(&format!("无法写入就绪文件: {error}"));
    }
    logging::info("KERNEL", "内核已启动", json!({ "port": port }));
    #[cfg(feature = "fault-injection")]
    maybe_inject_after_ready(state.access.token().to_string());
    if args.exit_when_stdin_closes {
        watch_stdin();
    }

    let reason = tokio::select! {
        _ = wait_for_signal() => Stop::Signal,
        reason = stop.recv() => reason.unwrap_or(Stop::Signal),
    };
    logging::info("KERNEL", "内核正在退出", json!({ "reason": format!("{reason:?}") }));
    #[cfg(feature = "fault-injection")]
    maybe_inject_on_close().await;

    shutdown::run_http_shutdown(&state, shutdown_sender, serve).await;
    drop(dev_session);
    if reason == Stop::Fatal || FATAL.load(Ordering::SeqCst) { 1 } else { 0 }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn argv(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn arguments_are_read_like_the_typescript_kernel() {
        assert_eq!(parse_args(&argv(&["--ready-file", "/r.json"])).ready_file, Some(PathBuf::from("/r.json")));
        assert_eq!(parse_args(&argv(&["--ready-file=/r.json"])).ready_file, Some(PathBuf::from("/r.json")));
        assert_eq!(parse_args(&argv(&["--ready-file", "--dev-ui"])), Args { ready_file: None, dev_ui: true, ..Default::default() });
        assert!(parse_args(&argv(&["--exit-when-stdin-closes", "--unknown"])).exit_when_stdin_closes);
        assert!(parse_args(&argv(&["--mcp-stdio"])).mcp_stdio);
        assert!(parse_args(&argv(&["--version"])).version);
    }

    #[test]
    fn ready_file_is_private_and_complete() {
        let dir = util::test_dir("ready");
        let file = dir.join("ready.json");
        write_ready_file(&file, 4321, "t".repeat(43).as_str()).unwrap();
        let text = std::fs::read_to_string(&file).unwrap();
        assert_eq!(text, format!("{{\"type\":\"kernel-ready\",\"port\":4321,\"token\":\"{}\"}}", "t".repeat(43)));
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1, "no temporary file is left");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o600);
        }
    }

    #[test]
    fn dev_session_file_is_private_and_removed_on_drop() {
        let root = util::test_dir("dev-session");
        let token = "t".repeat(43);
        let (guard, file) = create_dev_session_file(&root, &token).unwrap();
        let dir = guard.0.clone();
        assert!(dir.file_name().unwrap().to_string_lossy().starts_with("af-dev-"));
        assert_eq!(file, dir.join("session"));
        assert_eq!(std::fs::read_to_string(&file).unwrap(), token);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777, 0o700);
            assert_eq!(std::fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o600);
        }
        drop(guard);
        assert!(!file.exists());
        assert!(!dir.exists());
    }

    #[cfg(not(feature = "fault-injection"))]
    #[test]
    fn fault_injection_is_disabled_by_default() {
        const { assert!(!cfg!(feature = "fault-injection")) };
    }

    // TS: ready-file.test.ts — ready file: --ready-file <path> is read from argv, other forms are ignored
    #[test]
    fn ready_file_flag_without_value_or_empty_argv_yields_none() {
        assert_eq!(parse_args(&argv(&[])).ready_file, None);
        assert_eq!(parse_args(&argv(&["--ready-file"])).ready_file, None);
    }

    // TS: ready-file.test.ts — ready file: written whole through a rename, owner-only, replacing an old file
    #[test]
    fn ready_file_replaces_stale_content_and_errors_on_missing_parent() {
        let dir = util::test_dir("ready-replace");
        let file = dir.join("ready.json");
        std::fs::write(&file, "stale").unwrap();
        let token = "t".repeat(43);
        write_ready_file(&file, 4321, &token).unwrap();
        let text = std::fs::read_to_string(&file).unwrap();
        assert_eq!(text, format!("{{\"type\":\"kernel-ready\",\"port\":4321,\"token\":\"{token}\"}}"));
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1, "only ready.json must remain after atomic replace");

        let missing_dir = dir.join("missing");
        let missing_file = missing_dir.join("ready.json");
        assert!(write_ready_file(&missing_file, 4321, &token).is_err());
        assert!(!missing_dir.exists(), "missing parent must not be created or left with temp files");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1, "no temporary file left on failure");
    }
}

// Folders that are not Git repositories. The `allow` is for what only the tests or one system use.
#[allow(dead_code)]
mod local;

// Scheduled tasks: sentences the user wrote, said for them when they fall due.
mod schedule;

mod org;
