//! `--mcp-stdio`: the MCP server that supervisor CLIs start (process.md, "MCP stdio mode";
//! `runStdioMcpMode` of index.ts and the `@modelcontextprotocol/sdk` stdio transport).
//!
//! Newline-delimited JSON-RPC 2.0 on stdin and stdout. Only MCP frames go to stdout; the log goes
//! to `<data>/logs` as in HTTP mode. Rules:
//! - a line is read up to 10 MiB (the SDK's buffer size); a longer line is dropped up to its
//!   newline without an answer, and reading goes on;
//! - a line that is not JSON or not a JSON-RPC message is dropped without an answer, as the SDK
//!   does; nothing in a frame can make the process panic or exit;
//! - `tools/call` runs concurrently with later frames; answers are written whole, one per line;
//! - end of stdin ends the process once the calls in flight have answered (at most 30 s) and the
//!   runs `dispatch_worker` started have nothing left in progress; SIGINT/SIGTERM end it at once
//!   (runs aborted and workers stopped as in `main`), and so does the death of the parent process
//!   (POSIX: the parent process id changes; a parent that dies closes stdin as well unless
//!   another process holds the pipe, which this covers; Windows relies on the end of stdin).
//!
//! This process shares the database with a running kernel, so it marks no runs and starts no
//! background work of its own; the only work it starts is the run of a `dispatch_worker` call,
//! whose events reach no socket (the app reads its state from the database).

mod schema;
pub(crate) mod tools;

use std::io::{BufRead, Write};
use std::path::PathBuf;
use std::sync::{Arc, RwLock};
use std::time::Duration;

use serde_json::{Value, json};
use tokio::sync::mpsc;

use crate::{access, cli, code_index, db, install, logging, orchestrator, pty, quota, relays, secret, server, skills};

/// The SDK's `STDIO_DEFAULT_MAX_BUFFER_SIZE`.
const MAX_LINE: usize = 10 * 1024 * 1024;
const DRAIN_DEADLINE: Duration = Duration::from_secs(30);
const PROTOCOL_VERSIONS: [&str; 5] = ["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05", "2024-10-07"];

enum Input {
    Line(Vec<u8>),
    End,
}

/// Reads stdin on its own thread, line by line, with the length bound.
fn read_stdin(lines: mpsc::UnboundedSender<Input>) {
    let started = std::thread::Builder::new().name("af-mcp-stdin".into()).spawn(move || {
        let stdin = std::io::stdin();
        let mut reader = stdin.lock();
        let mut line: Vec<u8> = Vec::new();
        let mut dropping = false;
        loop {
            let chunk = match reader.fill_buf() {
                Ok([]) | Err(_) => break,
                Ok(chunk) => chunk,
            };
            let (part, newline) = match chunk.iter().position(|b| *b == b'\n') {
                Some(i) => (&chunk[..i], true),
                None => (chunk, false),
            };
            if !dropping {
                if line.len() + part.len() > MAX_LINE {
                    line.clear();
                    dropping = true;
                    logging::warn("MCP", "MCP 输入行过长，已丢弃", json!({ "limit": MAX_LINE }));
                } else {
                    line.extend_from_slice(part);
                }
            }
            let used = part.len() + usize::from(newline);
            reader.consume(used);
            if newline {
                if !dropping && lines.send(Input::Line(std::mem::take(&mut line))).is_err() {
                    return;
                }
                line.clear();
                dropping = false;
            }
        }
        if !dropping && !line.is_empty() {
            // A last line without a newline is incomplete, as in the SDK: it is not read.
            logging::warn("MCP", "MCP 输入在行中结束", json!({}));
        }
        let _ = lines.send(Input::End);
    });
    if started.is_err() {
        logging::error("MCP", "无法读取标准输入", json!({}));
    }
}

/// Writes frames to stdout, one per line, in the order they are queued.
fn write_stdout(mut frames: mpsc::UnboundedReceiver<Value>) -> tokio::task::JoinHandle<()> {
    tokio::task::spawn_blocking(move || {
        let stdout = std::io::stdout();
        while let Some(frame) = frames.blocking_recv() {
            let mut out = stdout.lock();
            let text = frame.to_string();
            if out.write_all(text.as_bytes()).and_then(|_| out.write_all(b"\n")).and_then(|_| out.flush()).is_err() {
                return;
            }
        }
    })
}

fn result(id: &Value, result: Value) -> Value {
    json!({"result": result, "jsonrpc": "2.0", "id": id})
}

fn error(id: &Value, code: i64, message: &str) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
}

/// A request frame: `jsonrpc` "2.0", a string or number id, a method, an optional object of params.
struct Request {
    id: Value,
    method: String,
    params: Option<Value>,
}

enum Frame {
    Request(Request),
    Notification,
    Invalid,
}

fn classify(raw: &[u8]) -> Frame {
    let Ok(Value::Object(message)) = serde_json::from_slice::<Value>(raw.strip_suffix(b"\r").unwrap_or(raw)) else {
        return Frame::Invalid;
    };
    if message.get("jsonrpc") != Some(&json!("2.0")) {
        return Frame::Invalid;
    }
    let params = message.get("params").cloned();
    if params.as_ref().is_some_and(|p| !p.is_object()) {
        return Frame::Invalid;
    }
    match (message.get("id"), message.get("method").and_then(Value::as_str)) {
        (Some(id @ (Value::String(_) | Value::Number(_))), Some(method)) => {
            Frame::Request(Request { id: id.clone(), method: method.to_string(), params })
        }
        (None, Some(_)) => Frame::Notification,
        // Answers from the client (the server sends no requests) and anything else.
        (Some(Value::String(_) | Value::Number(_)), None) if message.contains_key("result") || message.contains_key("error") => {
            Frame::Notification
        }
        _ => Frame::Invalid,
    }
}

fn initialize(params: &Value) -> Value {
    let requested = params["protocolVersion"].as_str().unwrap_or_default();
    let version = PROTOCOL_VERSIONS.iter().find(|v| **v == requested).copied().unwrap_or(PROTOCOL_VERSIONS[0]);
    json!({"protocolVersion": version, "capabilities": {"tools": {"listChanged": true}},
        "serverInfo": {"name": "agent-office-supervisor", "version": "0.4.0"}})
}

/// `tools/call`: an unknown tool, bad arguments and a failing tool all answer with an error result.
async fn call_tool(state: &server::Shared, params: &Value) -> Value {
    let name = params["name"].as_str().unwrap_or_default();
    let failed = |message: String| json!({"content": [{"type": "text", "text": message}], "isError": true});
    if !schema::known(name) {
        return failed(format!("MCP error -32602: Tool {name} not found"));
    }
    let args = match schema::arguments(name, params.get("arguments")) {
        Ok(args) => args,
        Err(message) => return failed(message),
    };
    match tools::call(state, name, args).await {
        Ok(result) => result,
        Err(e) => failed(e.message),
    }
}

/// The parent process id as the process started (POSIX). Read first thing in `main`, before the
/// database opens and the CLIs are scanned (seconds on a busy machine): a parent that dies during
/// that work must still be noticed, and a later first reading would already name the new reaper.
#[cfg(unix)]
static FIRST_PARENT: std::sync::OnceLock<nix::unistd::Pid> = std::sync::OnceLock::new();

/// Records the parent process id for `parent_gone`; called at the very start of `main`.
pub fn remember_parent() {
    #[cfg(unix)]
    let _ = FIRST_PARENT.set(nix::unistd::getppid());
}

/// Resolves when the process that started this one has ended (POSIX: the parent process id
/// changed since `remember_parent`, so this process was handed to another reaper). Never resolves
/// on Windows, where the end of stdin is the signal.
async fn parent_gone() {
    #[cfg(unix)]
    {
        let first = *FIRST_PARENT.get_or_init(nix::unistd::getppid);
        let mut tick = tokio::time::interval(Duration::from_millis(500));
        loop {
            tick.tick().await;
            if nix::unistd::getppid() != first {
                return;
            }
        }
    }
    #[cfg(not(unix))]
    std::future::pending::<()>().await
}

/// How long the process must have been idle, after the end of stdin, before it ends.
const IDLE_BEFORE_EXIT: Duration = Duration::from_secs(3);

/// Whether work this process started is still going: a worker's lifecycle, a child process (git,
/// an approved check) or a step of a run that holds the run (scheduling, the finish).
fn busy(state: &server::Shared) -> bool {
    let registry = state.orchestrator.registry();
    !registry.runtimes().is_empty()
        || crate::process::Registry::global().count() > 0
        || registry.all().iter().any(|(run, _)| run.try_lock().is_err())
}

/// Resolves once the runs `dispatch_worker` started have nothing left in progress for
/// `IDLE_BEFORE_EXIT`. A run that waits for a member that is not available does not keep the
/// process, as in the TypeScript kernel, where only running work keeps Node alive.
async fn settle_runs(state: &server::Shared) {
    let mut idle_since = tokio::time::Instant::now();
    let mut tick = tokio::time::interval(Duration::from_millis(250));
    loop {
        tick.tick().await;
        if busy(state) {
            idle_since = tokio::time::Instant::now();
        } else if idle_since.elapsed() >= IDLE_BEFORE_EXIT {
            return;
        }
    }
}

/// The orchestrator part of `main`'s shutdown: runs are aborted, workers and child processes
/// stopped, and exits recorded before the database closes. Nothing to do when no run was started.
async fn stop_runs(state: &server::Shared, budget: crate::shutdown::ShutdownBudget) {
    if state.orchestrator.registry().all().is_empty() {
        return;
    }
    state.orchestrator.shut_down();
    let lifecycles = orchestrator::control::shut_down_with_budget(state, budget).await;
    let stop_limit = budget.for_wait(crate::shutdown::CHILD_STOP_DEADLINE);
    tokio::join!(state.pty.stop_all(stop_limit), crate::process::Registry::global().stop_all(stop_limit));
    orchestrator::control::settle_with_budget(state, lifecycles, budget).await;
    orchestrator::exit_confirm::abandon_all_with_budget(state, budget).await;
    orchestrator::usage::flush_on_exit(state).await;
}

/// Opens the shared database and serves MCP until stdin ends, a signal arrives or the parent
/// process ends.
/// `ensureSupervisorMcpConfigFile`: the MCP configuration the supervisor's CLI mounts, which
/// starts this kernel binary with `--mcp-stdio` (the TypeScript kernel points it at its own entry
/// file). Written owner-only and replaced in one rename.
pub fn write_supervisor_config(data_dir: &std::path::Path) -> std::io::Result<PathBuf> {
    let dir = data_dir.join("mcp");
    crate::fsutil::ensure_private_dir(&dir)?;
    let command = std::env::current_exe()?;
    let config = json!({"mcpServers": {"agent-office-supervisor": {
        "command": command.to_string_lossy(),
        "args": ["--mcp-stdio"],
        "env": {"AGENT_OFFICE_ROLE": "supervisor"},
    }}});
    let text = serde_json::to_string_pretty(&config).unwrap_or_default();
    let path = dir.join("supervisor-mcp.json");
    let staged = dir.join(format!(".supervisor-mcp.{}.tmp", crate::util::uuid_prefix(8)));
    crate::fsutil::write_new_private_file(&staged, text.as_bytes())?;
    if let Err(error) = std::fs::rename(&staged, &path) {
        let _ = std::fs::remove_file(&staged);
        return Err(error);
    }
    Ok(path)
}

pub async fn serve(home: PathBuf, data_dir: PathBuf, workspace: String) -> i32 {
    serve_inner(
        home,
        data_dir,
        workspace,
        |state| async move {
            crate::containment::start(&state).await;
        },
        || {
            let (line_sender, lines) = mpsc::unbounded_channel();
            read_stdin(line_sender);
            let (frames, frame_receiver) = mpsc::unbounded_channel::<Value>();
            let writer = write_stdout(frame_receiver);
            (lines, frames, Some(writer))
        },
    )
    .await
}

async fn serve_inner<F, Fut>(
    home: PathBuf,
    data_dir: PathBuf,
    workspace: String,
    start_containment: F,
    start_io: impl FnOnce() -> (mpsc::UnboundedReceiver<Input>, mpsc::UnboundedSender<Value>, Option<tokio::task::JoinHandle<()>>),
) -> i32
where
    F: FnOnce(server::Shared) -> Fut,
    Fut: std::future::Future<Output = ()>,
{
    let dir = data_dir.clone();
    let opened = match tokio::task::spawn_blocking(move || db::open_database(&dir)).await {
        Ok(Ok(opened)) => opened,
        Ok(Err(e)) => {
            let why = crate::start_failure(&e.to_string());
            logging::error("MCP", "无法打开数据库", json!({ "error": why }));
            // The client shows what comes on stderr; without it the server is just gone.
            eprintln!("[AgentFlagship Kernel] 启动失败: {why}");
            return 1;
        }
        Err(_) => return 1,
    };
    let database = db::Db::start(opened.conn);
    let cli_store = cli::scan(&home).await;
    let first_installed_cli =
        cli_store.iter().find(|c| c["installed"] == true).and_then(|c| c["id"].as_str()).unwrap_or("claude").to_string();
    let hub = Arc::new(server::Hub::default());
    let state = Arc::new(server::AppState {
        access: access::Access::new(0, false),
        db: database,
        secrets: Arc::new(secret::SecretBox::new(data_dir.join("secret.key"))),
        // Workers `dispatch_worker` starts are metered and parsed as in HTTP mode.
        pty: pty::PtyManager::new(orchestrator::worker_tap::wrap(server::pty_events(hub.clone()))),
        hub,
        installs: install::Installs::default(),
        home,
        data_dir: data_dir.clone(),
        workspace,
        ui: None,
        cli_store: RwLock::new(cli_store),
        first_installed_cli,
        orchestrator: orchestrator::Orchestrator::default(),
        quotas: quota::Tracker::read_only(&data_dir),
        skills: skills::Library::open(&data_dir),
        relays: relays::Cache::default(),
        code_index: code_index::Indexer::default(),
    });
    orchestrator::worker_tap::bind(&state);
    // Start containment (degrades on failure, never blocks start) and bind the quarantine list to
    // the shared database without listing left-over work trees (owned by the HTTP kernel).
    start_containment(state.clone()).await;
    crate::worktree_quarantine::bind_database(&state);
    logging::info("MCP", "MCP stdio 服务已启动", json!({}));

    let (mut lines, frames, writer) = start_io();
    let mut calls = tokio::task::JoinSet::new();
    let signal = crate::wait_for_signal();
    tokio::pin!(signal);
    let orphaned = parent_gone();
    tokio::pin!(orphaned);
    let by_signal = loop {
        let input = tokio::select! {
            _ = &mut signal => break true,
            _ = &mut orphaned => {
                logging::info("MCP", "父进程已退出，MCP stdio 服务随之退出", json!({}));
                break true;
            }
            input = lines.recv() => input.unwrap_or(Input::End),
            Some(_) = calls.join_next(), if !calls.is_empty() => continue,
        };
        let Input::Line(raw) = input else { break false };
        if raw.iter().all(u8::is_ascii_whitespace) {
            continue;
        }
        let request = match classify(&raw) {
            Frame::Request(request) => request,
            Frame::Notification => continue,
            Frame::Invalid => {
                logging::warn("MCP", "已忽略无效的 MCP 帧", json!({ "bytes": raw.len() }));
                continue;
            }
        };
        let id = request.id.clone();
        let answer = match (request.method.as_str(), request.params) {
            ("initialize", Some(params)) => result(&id, initialize(&params)),
            ("ping", _) => result(&id, json!({})),
            ("tools/list", _) => result(&id, schema::list()),
            ("tools/call", Some(params)) => {
                let (state, frames) = (state.clone(), frames.clone());
                calls.spawn(async move {
                    let _ = frames.send(result(&id, call_tool(&state, &params).await));
                });
                continue;
            }
            ("initialize" | "tools/call", None) => error(&id, -32603, "Invalid params"),
            _ => error(&id, -32601, "Method not found"),
        };
        let _ = frames.send(answer);
    };
    let mut by_signal = by_signal;
    if !by_signal {
        // Calls in flight still answer; a stuck one cannot hold the exit past the deadline.
        let _ = tokio::time::timeout(DRAIN_DEADLINE, async { while calls.join_next().await.is_some() {} }).await;
        // Work `dispatch_worker` started goes on to its end, as the TypeScript process lives on
        // while its workers and checks run; a signal or the parent's death still ends it at once.
        if !state.orchestrator.registry().all().is_empty() {
            by_signal = tokio::select! {
                _ = &mut signal => true,
                _ = &mut orphaned => true,
                _ = settle_runs(&state) => false,
            };
        }
    }
    let budget = crate::shutdown::ShutdownBudget::start();
    state.code_index.cancel();
    calls.abort_all();
    drop(frames);
    if let Some(writer) = writer {
        let _ = tokio::time::timeout(budget.for_wait(crate::shutdown::MCP_WRITER_DRAIN_DEADLINE), writer).await;
    }
    stop_runs(&state, budget).await;
    let closing = state.clone();
    let _ = tokio::task::spawn_blocking(move || closing.db.close()).await;
    // Terminals `dispatch_worker` started that are still confirming are released (K4).
    crate::containment::finish_with_budget(&state, budget).await;
    logging::info("MCP", "MCP stdio 服务已退出", json!({ "signal": by_signal }));
    0
}

#[cfg(test)]
mod limits_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_are_classified_like_the_sdk() {
        assert!(matches!(classify(b"not json"), Frame::Invalid));
        assert!(matches!(classify(b"[1,2]"), Frame::Invalid));
        assert!(matches!(classify(br#"{"jsonrpc":"2.0","id":8}"#), Frame::Invalid));
        assert!(matches!(classify(br#"{"jsonrpc":"1.0","id":1,"method":"ping"}"#), Frame::Invalid));
        assert!(matches!(classify(br#"{"jsonrpc":"2.0","id":1,"method":"ping","params":[1]}"#), Frame::Invalid));
        assert!(matches!(classify(br#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#), Frame::Notification));
        assert!(matches!(classify(b"{\"jsonrpc\":\"2.0\",\"id\":\"a\",\"method\":\"ping\"}\r"), Frame::Request(_)));
        assert!(matches!(classify(br#"{"jsonrpc":"2.0","id":null,"method":"ping"}"#), Frame::Invalid));
    }

    #[test]
    fn initialize_answers_a_supported_version_or_the_latest() {
        assert_eq!(initialize(&json!({"protocolVersion": "2025-06-18"}))["protocolVersion"], json!("2025-06-18"));
        assert_eq!(initialize(&json!({"protocolVersion": "1999"}))["protocolVersion"], json!("2025-11-25"));
        assert_eq!(initialize(&json!({}))["serverInfo"], json!({"name": "agent-office-supervisor", "version": "0.4.0"}));
    }

    #[tokio::test]
    async fn serve_runs_the_start_hook_first_and_binds_quarantine_database_without_cleanup() {
        use std::sync::atomic::{AtomicBool, Ordering};

        let root = crate::util::test_dir("mcp-serve-start");
        let home = root.join("home");
        let data_dir = root.join("data");
        let workspace = root.join("workspace");
        let existing_wt = data_dir.join("worktrees").join("sess_old").join("t_old");
        let stale_wt = data_dir.join("worktrees").join("stale_sess").join("t_stale");
        let new_wt = data_dir.join("worktrees").join("sess_mcp").join("t_new");
        for dir in [&home, &data_dir, &workspace, &existing_wt, &stale_wt, &new_wt] {
            std::fs::create_dir_all(dir).unwrap();
        }

        // Seed an idle quarantined entry before serve starts to verify serve leaves it alone.
        {
            let conn = db::open_database(&data_dir).unwrap().conn;
            let pre = json!([{
                "path": crate::worktree_quarantine::resolve(&existing_wt).to_string_lossy(),
                "workspacePath": crate::worktree_quarantine::resolve(&workspace).to_string_lossy(),
                "branchName": "agentoffice/t_old",
                "reason": "pre-existing idle entry",
                "pids": [],
                "at": 1766000000000i64,
                "kind": "shutdown",
                "kernel": "rust"
            }])
            .to_string();
            conn.execute(
                "INSERT OR REPLACE INTO app_settings (key, value_json, updated_at) VALUES (?, ?, ?)",
                rusqlite::params![crate::worktree_quarantine::SETTINGS_KEY, pre, 1766000000000i64],
            )
            .unwrap();
        }

        let (line_sender, lines) = mpsc::unbounded_channel();
        let (frames, mut frame_receiver) = mpsc::unbounded_channel::<Value>();
        let started = Arc::new(AtomicBool::new(false));
        let started_flag = started.clone();

        let serve_task = tokio::spawn(serve_inner(
            home,
            data_dir.clone(),
            workspace.to_string_lossy().into_owned(),
            // A stand-in for `containment::start`: the real one binds the process-wide control
            // socket and cleans stale sockets under the runtime directory, which a unit test
            // sharing its process with every other test must not do. That `serve` passes the real
            // one is covered by the conformance suite against the built kernel.
            move |_state| async move {
                started_flag.store(true, Ordering::SeqCst);
            },
            move || (lines, frames, None),
        ));

        line_sender.send(Input::Line(br#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#.to_vec())).unwrap();
        let reply = frame_receiver.recv().await.expect("ping reply");
        assert_eq!(reply, json!({"jsonrpc": "2.0", "id": 1, "result": {}}));
        assert!(started.load(Ordering::SeqCst), "serve must run the containment start hook before handling requests");

        // Quarantine a worktree while serve is running; it must persist to the shared database.
        let target = crate::worktree_quarantine::Target {
            path: new_wt.clone(),
            workspace_path: workspace.clone(),
            branch_name: Some("agentoffice/t_new".into()),
            thread_id: Some("t_new".into()),
        };
        assert!(
            crate::worktree::Worktrees::new(&data_dir)
                .quarantine(&target, crate::worktree_quarantine::Kind::Unconfirmed, "mcp test", &[42])
                .await
        );

        line_sender.send(Input::End).unwrap();
        let exit_code = serve_task.await.unwrap();
        assert_eq!(exit_code, 0);

        // Pre-existing idle quarantined folder and stale folder were not removed.
        assert!(existing_wt.is_dir());
        assert!(stale_wt.is_dir());

        // Reopen the database after serve exits: both entries are on disk.
        let conn = db::open_database(&data_dir).unwrap().conn;
        let stored: String = conn
            .query_row("SELECT value_json FROM app_settings WHERE key = ?", [crate::worktree_quarantine::SETTINGS_KEY], |r| r.get(0))
            .unwrap();
        let parsed: Value = serde_json::from_str(&stored).unwrap();
        assert_eq!(parsed.as_array().unwrap().len(), 2);
    }
}
