//! One worker thread from work tree to receipt (`runThreadLifecycle` of ops-lifecycle.ts,
//! `executeCliWorker` of ops-workers.ts, `collectExecutionReceipt` of ops-receipts.ts). The CLI
//! runs in a terminal (`pty.rs`) inside its own Git work tree (`worktree.rs`); what it changed is
//! committed and merged into the run's candidate (`git_run.rs`).
//!
//! Thread states: PENDING → DISPATCHING (scheduler) → RUNNING (or REWORKING for a retry) →
//! REVIEWING → DONE or FAILED. Each step is one `updateThread`, safe to repeat.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;

use serde_json::{Value, json};
use tokio::sync::watch;

use super::Overlay;
use super::carry_on;
use super::complexity::Level;
use super::exit_confirm::{self, AbandonTransition, AbandonedInfo};
use super::lineup::Pinned;
use super::managed::{RunRef, emit, get_thread, persist_logged, update_thread};
use super::position_limits;
use super::receipt::{Exit, ReceiptInput, ReceiptMeta, prompt, prompt_too_long_message, receipt_with, worker_args};
use super::stopping::{self, Decision};
use super::text::{js_head, js_len, js_tail};
use crate::process::cmdline::TooLong;
use crate::pty::{Confirmation, PtyError, PtySpec};
use crate::server::Shared;
use crate::worktree::{Context, Worktrees};
use crate::worktree_quarantine::{self, Kind, Target};
use crate::{logging, repo, util};

/// The log a thread keeps in memory while it runs (the TypeScript kernel keeps 40 000 characters
/// and persists the last 16 000).
const LOG_CHARS: usize = 40_000;

pub(super) struct RunOutcome {
    pub(super) exit: Exit,
    pub(super) abandoned: Option<AbandonedInfo>,
    pub(super) setup_failed: Option<String>,
    pub(super) prompt_chars: usize,
    pub(super) too_long: Option<TooLong>,
}

/// Bounds a spawn error message written to the worker terminal so a giant command line or OS
/// diagnostic never floods the terminal log.
fn spawn_error_line(e: &impl std::fmt::Display) -> String {
    let text = e.to_string();
    let total = js_len(&text);
    if total > 500 { format!("{}…（已截断，原文共 {total} 字）", js_head(&text, 500)) } else { text }
}

/// Classification of a PTY spawn error, evaluated on the raw error text before truncation.
enum SpawnFailure {
    TooLong(TooLong),
    /// No file could be opened any more; the words for the user.
    NoOpenFiles(String),
    Other(String),
}

fn classify_spawn_error(e: &PtyError, windows: bool) -> SpawnFailure {
    match e {
        PtyError::CommandLineTooLong(too_long) => SpawnFailure::TooLong(*too_long),
        PtyError::NoOpenFiles(reason) => SpawnFailure::NoOpenFiles(reason.clone()),
        other => {
            let raw = other.to_string();
            if super::receipt::spawn_too_long(&raw, windows) {
                SpawnFailure::TooLong(TooLong { units: 0, limit: 0 })
            } else {
                SpawnFailure::Other(spawn_error_line(&raw))
            }
        }
    }
}

/// Maps a worker's attempt exit to the call evidence status (security audit #19: timeout wins
/// over exit code 0).
fn call_status(aborted: bool, exit: &Exit) -> &'static str {
    if aborted {
        "interrupted"
    } else if exit.timed_out {
        "failed"
    } else if exit.code == Some(0) {
        "completed"
    } else {
        "failed"
    }
}

/// `ThreadRuntimeState`.
pub struct Runtime {
    pub thread_id: String,
    pub session_id: String,
    pub aborted_by_user: AtomicBool,
    pub abort: watch::Sender<bool>,
    pub task_id: String,
    /// Whether the user ended the task or the worker settled it.
    fate: Decision,
    log: StdMutex<String>,
    /// Why the executor could not be started, in the last attempt.
    refused: StdMutex<Option<String>>,
}

impl Runtime {
    pub(super) fn append(&self, state: &Shared, data: &str) {
        {
            let mut log = self.log.lock().unwrap_or_else(|p| p.into_inner());
            log.push_str(data);
            if js_len(&log) > LOG_CHARS {
                *log = js_tail(&log, LOG_CHARS).to_string();
            }
        }
        state.hub.broadcast(&json!({"type": "PTY_DATA", "threadId": self.thread_id, "sessionId": self.session_id, "data": data, "timestamp": util::now_ms()}));
    }

    /// The executor cannot be started: what the user is told of it.
    pub(super) fn refuse(&self, why: String) {
        *self.refused.lock().unwrap_or_else(|p| p.into_inner()) = Some(why);
    }

    fn log(&self) -> String {
        self.log.lock().unwrap_or_else(|p| p.into_inner()).clone()
    }

    pub(super) fn new(thread_id: &str, session_id: &str, task_id: &str) -> Runtime {
        Runtime {
            thread_id: thread_id.into(),
            session_id: session_id.into(),
            aborted_by_user: AtomicBool::new(false),
            abort: watch::channel(false).0,
            task_id: task_id.into(),
            fate: Decision::default(),
            log: StdMutex::new(String::new()),
            refused: StdMutex::default(),
        }
    }

    /// The user ends this task: `false` when its worker has settled it, and nothing is stopped then.
    /// `then` runs before the worker can go on.
    pub(super) fn end_task(&self, then: impl FnOnce()) -> bool {
        let ended = self.fate.end(then);
        if ended {
            self.cancel();
        }
        ended
    }

    fn ended(&self) -> bool {
        self.aborted_by_user.load(Ordering::SeqCst) || self.fate.ended()
    }

    /// The worker is about to act on its result: `false` when it was stopped before. A stop of this task
    /// alone is refused from here on.
    fn settle(&self) -> bool {
        self.fate.settle() && !self.aborted_by_user.load(Ordering::SeqCst)
    }

    /// Asks the worker to stop (`abortController.abort()` with `abortedByUser`).
    pub fn cancel(&self) {
        self.fate.end(|| {});
        self.aborted_by_user.store(true, Ordering::SeqCst);
        // Kept also while nobody listens yet: the executor asks for it once its process is there.
        self.abort.send_replace(true);
    }

    #[cfg(test)]
    pub(super) fn test_runtime(thread_id: &str, session_id: &str) -> Runtime {
        Runtime::new(thread_id, session_id, "")
    }
}

/// What the scheduler hands a worker.
pub struct Job {
    pub thread_id: String,
    pub task: Value,
    pub agent: Value,
    /// Who does it and with which model; nothing that comes after it chooses another one.
    pub pinned: Pinned,
    pub base: String,
    pub level: Level,
}

fn s<'a>(v: &'a Value, key: &str) -> &'a str {
    v[key].as_str().unwrap_or_default()
}

/// `executeCliWorker`: runs the CLI in a terminal until it exits, times out or is stopped.
/// What the prompt of one attempt is built from.
pub struct PromptInput {
    pub blocks: super::worker_prompt::Blocks,
    pub revision: bool,
    /// For the dispatch transcript (`usage::dispatched`).
    #[allow(dead_code)]
    pub workspace: String,
    #[allow(dead_code)]
    pub prerequisites_disabled: bool,
}

async fn execute(
    state: &Shared,
    rt: &Arc<Runtime>,
    job: &Job,
    thread: &Value,
    ctx: &Context,
    timeout_s: i64,
    input: &PromptInput,
) -> RunOutcome {
    let dir = ctx.execution_path.to_string_lossy().into_owned();
    if let Some(exit) = super::api_worker::execute(state, rt, job, thread, &dir, timeout_s, input).await {
        return RunOutcome { exit, abandoned: None, setup_failed: None, prompt_chars: 0, too_long: None };
    }
    let agent = &job.agent;
    let display = s(agent, "displayName");
    let Some(exe) = agent["executablePath"].as_str().filter(|p| !p.is_empty() && agent["installed"] == true) else {
        rt.append(
            state,
            &format!(
                "\x1b[33m[CLI 未安装]\x1b[0m 本机未检测到 {display} ({})，请在「⚙️ 设置 -> 本地工具」点击一键安装。\r\n",
                s(agent, "name")
            ),
        );
        rt.refuse(format!("本机没有找到 {display}，成员没有启动"));
        return RunOutcome {
            exit: Exit { code: Some(1), timed_out: false, started: false },
            abandoned: None,
            setup_failed: None,
            prompt_chars: 0,
            too_long: None,
        };
    };
    let policy = state.db.call(|c| super::store::read_policy(c)).await.unwrap_or(Value::Null);
    let id = s(agent, "id");
    let preface = policy["workerDispatchPreface"].as_str().unwrap_or_default();
    let text = prompt(thread, &job.task, job.level, preface, input.revision, &input.blocks);
    let prompt_chars = js_len(&text);
    super::usage::dispatched(state, job, thread, &text, None, input).await;
    super::usage::worker_prompt(state, job, thread, &text).await;
    let (args, mut env) = worker_args(&job.pinned, &text, &dir, job.level);
    let level = job.level;
    let preview = super::receipt::cli_preview(id, level, job.pinned.model());
    let program = std::path::Path::new(exe).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    rt.append(
        state,
        &format!(
            "\x1b[36m[思考调度]\x1b[0m {} ({})\r\n\x1b[90m$ {program} {}<prompt ({prompt_chars} chars)>\x1b[0m\r\n",
            level.label(),
            level.as_str().to_uppercase(),
            if preview.is_empty() { String::new() } else { format!("{preview} ") }
        ),
    );
    if rt.aborted_by_user.load(Ordering::SeqCst) {
        return RunOutcome {
            exit: Exit { code: Some(1), timed_out: false, started: false },
            abandoned: None,
            setup_failed: None,
            prompt_chars,
            too_long: None,
        };
    }
    env.push(("AGENT_OFFICE_ROLE".into(), Some("worker".into())));
    let mut spec = PtySpec::new(&rt.thread_id, &rt.session_id, exe, args, &dir);
    spec.env = env;
    let watched = match state.pty.create_watched(spec) {
        Ok((_, watched)) => Arc::new(watched),
        Err(e) => return not_started(state, rt, display, classify_spawn_error(&e, cfg!(windows)), prompt_chars),
    };
    if watched.is_degraded() {
        rt.append(state, &super::degraded::started());
    }
    // Whoever wants to say something to the member has to know this run of it (say.rs). Nothing waits for that here.
    tokio::spawn({
        let (state, tid) = (state.clone(), rt.thread_id.clone());
        async move { super::managed::emit_thread(&state, get_thread(&state, &tid).await) }
    });
    let target = Target {
        path: ctx.execution_path.clone(),
        workspace_path: ctx.workspace_path.clone(),
        branch_name: ctx.branch_name.clone(),
        thread_id: Some(rt.thread_id.clone()),
    };
    let confirm_gen = exit_confirm::register(state, &rt.thread_id, target.clone(), Some(watched.clone()));
    let mut confirm_rx = watched.confirmation();
    let observer = {
        let state = state.clone();
        let rt = rt.clone();
        let watched = watched.clone();
        tokio::spawn(async move {
            let mut logged_unconfirmed = false;
            let mut containment: Option<contain::common::Containment> = None;
            let mut last_seen: Option<(i64, String, Vec<u32>, Option<contain::common::Containment>)> = None;
            let mut leader_fut = Box::pin(watched.leader_exited());
            let mut leader_done = false;

            let handle_unconfirmed =
                |since_ms: i64,
                 reason: String,
                 pids: Vec<u32>,
                 containment: Option<contain::common::Containment>,
                 logged: &mut bool,
                 last: &mut Option<(i64, String, Vec<u32>, Option<contain::common::Containment>)>| {
                    let key = (since_ms, reason.clone(), pids.clone(), containment);
                    if last.as_ref() == Some(&key) {
                        return None;
                    }
                    *last = Some(key);
                    let line = exit_confirm::mark_unconfirmed(&state, &rt.thread_id, confirm_gen, since_ms, &reason, &pids, containment)?;
                    if !*logged {
                        *logged = true;
                        logging::warn(
                            "DISPATCH",
                            &format!("线程 {} {line}", rt.thread_id),
                            json!({ "threadId": rt.thread_id, "pids": pids }),
                        );
                        rt.append(&state, &format!("\r\n\x1b[33m[退出未确认]\x1b[0m {line}\r\n"));
                    }
                    Some(line)
                };

            // Inspect the initial confirmation value before entering the change loop so an early
            // `Unconfirmed` emitted before the observer is first polled is not delayed until the
            // next 2 s retry.
            let initial = confirm_rx.borrow_and_update().clone();
            if let Confirmation::Unconfirmed { since_ms, reason, pids } = initial
                && let Some(line) = handle_unconfirmed(since_ms, reason, pids, containment, &mut logged_unconfirmed, &mut last_seen)
                && !state.orchestrator.shutting_down()
                && !exit_confirm::is_shutdown_abandoned(&state)
            {
                update_thread(&state, &rt.thread_id, json!({"latestLine": line})).await;
            }

            loop {
                tokio::select! {
                    leader = &mut leader_fut, if !leader_done => {
                        leader_done = true;
                        if let Some(exit) = leader
                            && exit.containment.is_some()
                        {
                            containment = exit.containment;
                            if let Some((since_ms, reason, pids, prev_c)) = last_seen.clone()
                                && prev_c.is_none()
                                && let Some(line) = handle_unconfirmed(since_ms, reason, pids, containment, &mut logged_unconfirmed, &mut last_seen)
                                && !state.orchestrator.shutting_down()
                                && !exit_confirm::is_shutdown_abandoned(&state)
                            {
                                update_thread(&state, &rt.thread_id, json!({"latestLine": line})).await;
                            }
                        }
                    }
                    changed = confirm_rx.changed() => {
                        if changed.is_err() {
                            break;
                        }
                        let current = confirm_rx.borrow_and_update().clone();
                        if let Confirmation::Unconfirmed { since_ms, reason, pids } = current
                            && let Some(line) = handle_unconfirmed(since_ms, reason, pids, containment, &mut logged_unconfirmed, &mut last_seen)
                            && !state.orchestrator.shutting_down()
                            && !exit_confirm::is_shutdown_abandoned(&state)
                        {
                            update_thread(&state, &rt.thread_id, json!({"latestLine": line})).await;
                        }
                    }
                }
            }
        })
    };
    let mut abort = rt.abort.subscribe();
    let limit = async {
        if timeout_s > 0 {
            // How long it has run: while the user has it paused it uses nothing up.
            watched.has_run(Duration::from_secs(timeout_s as u64)).await;
        } else {
            std::future::pending::<()>().await;
        }
    };
    let ticker = async {
        loop {
            tokio::time::sleep(Duration::from_millis(500)).await;
            if state.orchestrator.shutting_down() || exit_confirm::is_shutdown_abandoned(state) {
                break;
            }
            if let Some(t) = get_thread(state, &rt.thread_id).await
                && let Some(progress) = next_progress(state, &t)
            {
                if state.orchestrator.shutting_down() || exit_confirm::is_shutdown_abandoned(state) {
                    break;
                }
                update_thread(state, &rt.thread_id, json!({"progress": progress})).await;
            }
        }
    };
    let mut timed_out = false;
    // All three paths (natural exit, timeout, user/shutdown stop) wait for `watched.wait()` so the
    // slot is never released while the process tree is still unconfirmed (design 3.3).
    let outcome = tokio::select! {
        out = watched.wait() => Some(out),
        _ = limit => {
            timed_out = true;
            rt.append(state, &format!("\r\n\x1b[33m[超时保护]\x1b[0m 子 CLI 执行超过 {timeout_s} 秒，安全收尾当前输出。\r\n"));
            None
        }
        _ = abort.wait_for(|a| *a) => None,
        _ = ticker => None,
    };
    let (pty_exit, output) = match outcome {
        Some(out) => out,
        None => {
            let (st, tid) = (state.clone(), rt.thread_id.clone());
            tokio::spawn(async move {
                let _ = st.pty.stop(&tid).await;
            });
            watched.wait().await
        }
    };
    observer.abort();

    let (code, abandoned_info) = finish_exit_confirmation(state, &rt.thread_id, confirm_gen, &target, &pty_exit).await;
    {
        let mut log = rt.log.lock().unwrap_or_else(|p| p.into_inner());
        let (head, tail) = split_marker(&log);
        *log = js_tail(&format!("{head}{output}{tail}"), LOG_CHARS).to_string();
    }
    let shown = code.map(|c| c.to_string()).unwrap_or_else(|| "null".into());
    if !exit_confirm::is_shutdown_abandoned(state) {
        rt.append(state, &format!("\r\n\x1b[90m[进程退出 code={shown}]\x1b[0m\r\n"));
        // Of one that was given up the lines about that say more.
        if watched.is_degraded() && !pty_exit.abandoned {
            rt.append(state, &super::degraded::ended());
        }
    }
    if let Some(why) = &pty_exit.setup_failed {
        rt.refuse(format!("{display} 启动不起来（{why}）"));
    }
    RunOutcome {
        exit: Exit { code, timed_out, started: pty_exit.setup_failed.is_none() },
        abandoned: abandoned_info,
        setup_failed: pty_exit.setup_failed.clone(),
        prompt_chars,
        too_long: None,
    }
}

/// Says in the member's log why its CLI did not start.
fn not_started(state: &Shared, rt: &Runtime, display: &str, failure: SpawnFailure, prompt_chars: usize) -> RunOutcome {
    let mut too_long = None;
    let (line, why) = match failure {
        SpawnFailure::NoOpenFiles(reason) => (super::receipt::no_open_files_line(&reason), reason),
        SpawnFailure::TooLong(units) => {
            too_long = Some(units);
            let msg = prompt_too_long_message(prompt_chars);
            (format!("\r\n\x1b[33m[任务说明太长]\x1b[0m {msg}\r\n"), msg)
        }
        SpawnFailure::Other(line) => (format!("\r\n\x1b[31m[执行异常]\x1b[0m {line}\r\n"), format!("{display} 启动不起来（{line}）")),
    };
    // What its card says when the whole run came to nothing by this.
    rt.refuse(why);
    rt.append(state, &line);
    RunOutcome {
        exit: Exit { code: Some(1), timed_out: false, started: false },
        abandoned: None,
        setup_failed: None,
        prompt_chars,
        too_long,
    }
}

/// Handles post-wait exit confirmation bookkeeping for a CLI worker.
async fn finish_exit_confirmation(
    state: &Shared,
    thread_id: &str,
    confirm_gen: u64,
    target: &Target,
    pty_exit: &crate::pty::PtyExit,
) -> (Option<i64>, Option<AbandonedInfo>) {
    if pty_exit.abandoned {
        if state.orchestrator.shutting_down() || exit_confirm::is_shutdown_abandoned(state) {
            // Leave any active record in place for `abandon_all` to quarantine with
            // `Kind::Shutdown`; if `abandon_all` already drained it, this is a no-op.
            (pty_exit.code.map(i64::from), None)
        } else if let Some(claimed) = exit_confirm::claim_abandoned(state, thread_id, confirm_gen, util::now_ms(), pty_exit.containment) {
            let q_reason = "执行器退出后仍有进程存活";
            let quarantined = worktree_quarantine::quarantine(state, target, Kind::Unconfirmed, q_reason, &pty_exit.survivors).await;
            let q_path = worktree_quarantine::resolve(&target.path).to_string_lossy().into_owned();
            let pid_suffix = if pty_exit.survivors.is_empty() {
                String::new()
            } else {
                let joined: Vec<String> = pty_exit.survivors.iter().map(u32::to_string).collect();
                format!("（存活 PID {}）", joined.join(", "))
            };
            let summary = if quarantined {
                format!("退出未确认，工作区已隔离{pid_suffix}")
            } else {
                format!("退出未确认，工作区隔离失败（写入隔离清单失败）{pid_suffix}")
            };
            exit_confirm::publish_abandoned_overlay(
                state,
                thread_id,
                AbandonTransition {
                    generation: confirm_gen,
                    since_ms: claimed.since_ms,
                    reason: &summary,
                    pids: &pty_exit.survivors,
                    containment: claimed.containment,
                    quarantined_path: quarantined.then_some(q_path.as_str()),
                },
            );
            logging::error(
                "DISPATCH",
                &format!("线程 {thread_id} 等待 {} 秒仍无法确认进程结束", exit_confirm::EXIT_CONFIRM_LIMIT.as_secs()),
                json!({ "threadId": thread_id, "pids": pty_exit.survivors, "path": q_path, "quarantined": quarantined }),
            );
            let info = AbandonedInfo { path: q_path, reason: q_reason.into(), pids: pty_exit.survivors.clone(), quarantined };
            (None, Some(info))
        } else {
            // Shutdown (`abandon_all`) or a newer attempt already claimed this record.
            (None, None)
        }
    } else {
        if !exit_confirm::is_shutdown_abandoned(state) {
            exit_confirm::mark_confirmed(state, thread_id, confirm_gen);
        }
        (Some(pty_exit.code.map(i64::from).unwrap_or(1)), None)
    }
}

/// The CLI output goes between the lines logged before the CLI and the time-limit line.
fn split_marker(log: &str) -> (String, String) {
    match log.find("\r\n\x1b[33m[超时保护]") {
        Some(i) => (log[..i].to_string(), log[i..].to_string()),
        None => (log.to_string(), String::new()),
    }
}

async fn card(state: &Shared, thread: &Value, agent: &Value, text: &str) {
    let (sid, tid, aid, name, text) = (
        s(thread, "sessionId").to_string(),
        s(thread, "id").to_string(),
        s(agent, "id").to_string(),
        s(agent, "displayName").to_string(),
        text.to_string(),
    );
    let result = state
        .db
        .call(move |conn| {
            let existing =
                repo::list_messages(conn, &sid)?.into_iter().find(|m| m["type"] == "THREAD_CARD" && m["linkedThreadId"] == tid.as_str());
            match existing {
                Some(m) => Ok((
                    true,
                    super::store::update_message(
                        conn,
                        s(&m, "id"),
                        super::store::MessagePatch { content: Some(text), ..Default::default() },
                    )?,
                )),
                None => Ok((false, Some(super::finish::add_linked(conn, &sid, (&aid, &name), "THREAD_CARD", &text, Some(&tid))?))),
            }
        })
        .await;
    if let Ok((updated, Some(message))) = result {
        emit(state, if updated { "MESSAGE_UPDATED" } else { "MESSAGE_ADDED" }, "message", message);
    }
}

/// `runThreadLifecycle`.
pub async fn lifecycle(state: &Shared, run_ref: RunRef, job: Job) {
    lifecycle_with(state, run_ref, job, |state, rt, job, thread, ctx, timeout_s, prompt_input| async move {
        execute(&state, &rt, &job, &thread, &ctx, timeout_s, &prompt_input).await
    })
    .await
}

/// Why no executor was started for a task: told on the card, when it comes to none for the whole run (`take_back`).
async fn never_came(run: &RunRef, task: &Value, why: &str) {
    run.lock().await.note_unstarted(s(task, "id"), why);
}

pub(super) async fn lifecycle_with<F, Fut>(state: &Shared, run_ref: RunRef, job: Job, mut exec: F)
where
    F: FnMut(Shared, Arc<Runtime>, Job, Value, Context, i64, PromptInput) -> Fut,
    Fut: std::future::Future<Output = RunOutcome>,
{
    let tid = job.thread_id.clone();
    let registry = state.orchestrator.registry();
    // The scheduler has registered it with the task, so that the task can be stopped from the start.
    let given = registry.runtime(&tid);
    let Some(thread) = get_thread(state, &tid).await else {
        if let Some(rt) = given {
            registry.drop_runtime(&rt);
        }
        return never_came(&run_ref, &job.task, "没能读出要做的任务，成员没有启动").await;
    };
    let rt = given.unwrap_or_else(|| {
        let rt = Arc::new(Runtime::new(&tid, s(&thread, "sessionId"), s(&job.task, "id")));
        registry.add_runtime(rt.clone());
        rt
    });
    *rt.log.lock().unwrap_or_else(|p| p.into_inner()) = s(&thread, "logSnapshot").into();
    let mut run_abort = run_ref.lock().await.abort.clone();
    let watcher = {
        let rt = rt.clone();
        tokio::spawn(async move {
            if run_abort.wait_for(|a| *a).await.is_ok() {
                rt.cancel();
            }
        })
    };
    let agent_id = s(&job.agent, "id").to_string();
    let mut attempt_thread = thread.clone();
    loop {
        match attempt(state, &run_ref, &rt, &job, &attempt_thread, &mut exec).await {
            Ok(Some(retry)) => attempt_thread = retry,
            Ok(None) => break,
            Err(message) => {
                never_came(&run_ref, &job.task, &message).await;
                if !state.orchestrator.shutting_down() && !exit_confirm::is_shutdown_abandoned(state) {
                    rt.append(state, &format!("\r\n\x1b[31m[执行异常]\x1b[0m {message}\r\n"));
                    let mut patch = json!({"status": "FAILED", "latestLine": message, "logSnapshot": rt.log()});
                    if !rt.settle() {
                        patch["reworkReason"] = json!(stopping::ENDED_BY_USER);
                    }
                    update_thread(state, &tid, patch).await;
                }
                break;
            }
        }
    }
    watcher.abort();
    registry.drop_runtime(&rt);
    state.orchestrator.set_overlay(&agent_id, None);
    if !state.orchestrator.shutting_down() && !exit_confirm::is_shutdown_abandoned(state) {
        super::finish::recompute_completion(state, s(&thread, "sessionId")).await;
        if !state.orchestrator.shutting_down() && !exit_confirm::is_shutdown_abandoned(state) {
            let supervisor = run_ref.lock().await.supervisor_id.clone();
            if !state.orchestrator.shutting_down() && !exit_confirm::is_shutdown_abandoned(state) {
                super::plans::agents_updated(state, &supervisor).await;
            }
        }
    }
}

/// How far a member at work is shown to be next; `None` when that does not move, as while it is paused.
pub(super) fn next_progress(state: &Shared, thread: &Value) -> Option<i64> {
    let progress = thread["progress"].as_i64().unwrap_or(0);
    let moves = thread["status"] == "RUNNING" && progress < 82 && !state.pty.is_paused(s(thread, "id"));
    moves.then(|| (progress + 3).min(82))
}

/// One attempt; `Ok(Some(thread))` asks for another (`NEEDS_REWORK`).
async fn attempt<F, Fut>(
    state: &Shared,
    run_ref: &RunRef,
    rt: &Arc<Runtime>,
    job: &Job,
    thread: &Value,
    exec: &mut F,
) -> Result<Option<Value>, String>
where
    F: FnMut(Shared, Arc<Runtime>, Job, Value, Context, i64, PromptInput) -> Fut,
    Fut: std::future::Future<Output = RunOutcome>,
{
    let tid = &job.thread_id;
    if rt.ended() {
        return Err("任务已取消，未启动执行器".into());
    }
    let task_id = s(&job.task, "id").to_string();
    let (resumed, integration, workspace, skill_folder, session_id, supervisor) = {
        let run = run_ref.lock().await;
        (
            run.evidence.get("resumed") == Some(&json!(true)),
            run.integration.clone(),
            run.workspace.clone(),
            run.skill_folder().to_string(),
            run.session_id.clone(),
            run.supervisor_id.clone(),
        )
    };
    let integration = integration.ok_or("候选工作树不存在")?;
    if resumed {
        integration.assert_ready().await.map_err(|e| e.to_string())?;
    }
    // The limits of the member's position, as they are now.
    let kept = position_limits::begin(state, run_ref, job, thread).await?;
    let thread = &kept.thread;
    let worktrees = Worktrees::new(&state.data_dir);
    let ctx = worktrees
        .prepare(&state.db, std::path::Path::new(&workspace), &session_id, tid, Some(&job.base))
        .await
        .map_err(|e| e.to_string())?;
    if rt.ended() {
        worktrees.cleanup(&ctx).await;
        return Err("任务已取消，未启动执行器".into());
    }
    let dir = ctx.execution_path.to_string_lossy().into_owned();
    let display = s(&job.agent, "displayName").to_string();
    update_thread(
        state,
        tid,
        json!({"status": "RUNNING", "progress": 20, "worktreePath": dir, "latestLine": format!("{display} 已进入隔离工作区执行任务")}),
    )
    .await;
    let attempt_no = thread["attempt"].as_i64().unwrap_or(1);
    state.orchestrator.set_overlay(
        s(&job.agent, "id"),
        Some(Overlay {
            status: if attempt_no > 1 { "REWORKING" } else { "RUNNING" },
            progress: 25,
            title: Some(s(thread, "title").into()),
        }),
    );
    super::plans::agents_updated(state, &supervisor).await;
    rt.append(
        state,
        &format!(
            "\x1b[36m[AgentOffice]\x1b[0m 启动执行成员: {display} ({})\r\n\x1b[90m工作目录: {dir}\x1b[0m\r\n\x1b[90m尝试轮次: {attempt_no}/{}\x1b[0m\r\n\r\n",
            s(&job.agent, "kind").to_uppercase(),
            thread["maxAttempts"].as_i64().unwrap_or(3)
        ),
    );
    let attempt_id = util::uuid_prefix(36);
    {
        let mut run = run_ref.lock().await;
        let count = run.attempts().iter().filter(|a| a["taskId"] == task_id.as_str()).count() as i64;
        if count >= super::managed::attempt_limit(thread["maxAttempts"].as_i64()) {
            return Err("已达尝试上限".into());
        }
        let deps: serde_json::Map<String, Value> = job.task["dependsOn"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(|d| (d.to_string(), json!(run.commits.get(d))))
            .collect();
        let model = job.pinned.reckoned().unwrap_or("unknown").to_string();
        let record = json!({"id": attempt_id, "threadId": tid, "taskId": task_id, "agentId": s(&job.agent, "id"), "input": job.base,
            "dependencies": deps, "path": dir, "branch": ctx.branch_name, "startedAt": util::now_ms()});
        let first = run.may_go_back();
        run.attempts_mut().push(record);
        let mut call = json!({"id": attempt_id, "role": "worker", "attempt": attempt_no, "task": task_id, "channel": s(&job.agent, "kind"),
            "model": model, "source": "unknown", "status": "pending"});
        super::usage::call_started(&mut call, state, job, thread);
        let calls = run.evidence.entry("calls").or_insert_with(|| json!([]));
        if let Some(list) = calls.as_array_mut() {
            list.push(call);
        }
        if !first {
            persist_logged(state, &run, "RUNNING").await;
        } else if let Err(e) = super::late::persist(state, &run, "RUNNING").await {
            // The first member uses the approval up. Not stored, a kernel that is closed now would start the work twice.
            run.attempts_mut().retain(|a| a["id"] != attempt_id.as_str());
            if let Some(calls) = run.evidence.get_mut("calls").and_then(Value::as_array_mut) {
                calls.retain(|c| c["id"] != attempt_id.as_str());
            }
            drop(run);
            worktrees.cleanup(&ctx).await;
            return Err(format!("没能记下这一轮已经开始（{}），成员没有启动", e.told_of("保存")));
        }
        if let Some((_, ctl)) = state.orchestrator.registry().run(&run.run_id) {
            ctl.answer(Ok(()));
        }
    }
    let started_at = util::now_ms();
    let timeout_s =
        state.db.call(|c| super::store::read_policy(c)).await.ok().and_then(|p| p["workerTimeoutSeconds"].as_i64()).unwrap_or(600).max(0);
    let timeout_s = kept.applied.time_limit(s(&job.agent, "id"), timeout_s);
    let (goal, prerequisites_disabled, revision) = {
        let run = run_ref.lock().await;
        let writing =
            job.task["writeScope"].as_array().is_some_and(|w| !w.is_empty()) && ["implement", "docs"].contains(&s(&job.task, "role"));
        let revision =
            writing && run.attempts().iter().any(|a| a["taskId"] == task_id.as_str() && !a["after"].is_null() && a["receipt"] == "PASSED");
        (run.user_goal.clone(), run.disable_prerequisites, revision)
    };
    let blocks = super::worker_prompt::build(
        state,
        super::worker_prompt::Inputs {
            thread,
            level: job.level,
            workspace: &workspace,
            skill_folder: &skill_folder,
            goal: &goal,
            prerequisites_disabled,
        },
    )
    .await;
    let prompt_input = PromptInput { blocks, revision, workspace: skill_folder, prerequisites_disabled };
    let job_clone = Job {
        thread_id: job.thread_id.clone(),
        task: job.task.clone(),
        agent: job.agent.clone(),
        pinned: job.pinned.clone(),
        base: job.base.clone(),
        level: job.level,
    };
    let stash_before = if ctx.is_git_worktree {
        match crate::worktree::Answers::never_reused().tip(&ctx.execution_path, "refs/stash").await {
            Ok(tip) => Some(tip),
            Err(silent) => {
                logging::warn("WORKTREE", "派工前没能核对 refs/stash 状态", json!({"error": silent.to_string()}));
                None
            }
        }
    } else {
        None
    };
    let run_outcome = exec(state.clone(), rt.clone(), job_clone, thread.clone(), ctx.clone(), timeout_s, prompt_input).await;
    let exit = run_outcome.exit;
    let mut aborted = rt.ended();
    // Design 3.5 step 4: once `abandon_all` marks this kernel shutdown-abandoned, a late-waking
    // worker must not touch the database, emit updates, or clean up its worktree. During `settle`
    // (`shutting_down() && !is_shutdown_abandoned`), `exitedAt` is still persisted.
    if exit_confirm::is_shutdown_abandoned(state) {
        return Ok(None);
    }
    let now = util::now_ms();
    let row = super::usage::attempt_ended(state, job, thread, attempt_no, &exit, aborted).await;
    {
        let mut run = run_ref.lock().await;
        if exit_confirm::is_shutdown_abandoned(state) {
            return Ok(None);
        }
        let (feedback, finalizing) = (run.feedback_emitted, run.finalizing);
        if let Some(a) = run.attempts_mut().iter_mut().find(|a| a["id"] == attempt_id.as_str())
            && a.get("exitedAt").is_none_or(Value::is_null)
        {
            a["exitedAt"] = json!(now);
            a["exitCode"] = json!(exit.code);
            if !exit.started {
                a["launched"] = json!(false);
            }
        }
        if !exit.started {
            let why = rt.refused.lock().unwrap_or_else(|p| p.into_inner()).take();
            run.note_unstarted(&task_id, &why.unwrap_or_else(|| "执行程序没有启动".into()));
        }
        if let Some(c) =
            run.evidence.get_mut("calls").and_then(Value::as_array_mut).and_then(|c| c.iter_mut().find(|c| c["id"] == attempt_id.as_str()))
        {
            c["elapsedMs"] = json!(now - started_at);
            c["status"] = json!(call_status(aborted, &exit));
            super::usage::call_finished(c, state, job, &exit, aborted);
        }
        if !feedback && !finalizing && !exit_confirm::is_shutdown_abandoned(state) {
            persist_logged(state, &run, "RUNNING").await;
        }
    }
    if exit_confirm::is_shutdown_abandoned(state) {
        return Ok(None);
    }
    super::usage::attempt_finished(state, job, attempt_no, &exit, aborted, row).await;
    if state.orchestrator.shutting_down() || exit_confirm::is_shutdown_abandoned(state) {
        return Ok(None);
    }
    if run_outcome.abandoned.is_none() {
        update_thread(
            state,
            tid,
            json!({"status": "REVIEWING", "progress": 88, "latestLine": "正在抓取 Diff 并进行质量验收...", "logSnapshot": rt.log()}),
        )
        .await;
    }
    let (cancelled, plan_id) = {
        let run = run_ref.lock().await;
        let rid = run.run_id.clone();
        (
            run.cancelled || run.aborted(),
            state.db.call(move |conn| super::runs::get_run(conn, &rid)).await.ok().flatten().map(|r| r["planId"].clone()),
        )
    };
    let crashed =
        s(&job.agent, "kind") == "cli" && exit.started && exit.code.is_some_and(|c| c != 0) && !aborted && !exit.timed_out && !cancelled;
    let checkpoint = crashed && plan_id.is_some_and(|p| p.as_str().is_some_and(|p| !p.is_empty()));
    let log = rt.log();
    let mut current = get_thread(state, tid).await.unwrap_or_else(|| thread.clone());
    let kept = position_limits::after(state, run_ref, job, &current, attempt_no).await;
    if let Ok(kept) = &kept {
        current = kept.thread.clone();
    }
    let (prior, carry_kept, going_on) = {
        let run = run_ref.lock().await;
        (super::readback::prior_files(&run, &task_id), carry_on::kept(&run, &job.task), carry_on::going_on(&run))
    };
    let assistant = super::live::assistant_text(tid);
    let input = ReceiptInput {
        thread: &current,
        task: &job.task,
        ctx: Some(&ctx),
        exit: &exit,
        log: &log,
        aborted,
        // Any CLI crash keeps its work tree and is not retried; only a planned run gets a checkpoint to resume.
        checkpoint: crashed,
        started_at,
        agent: s(&job.agent, "id"),
        goal: &goal,
        prior: &prior,
        assistant: &assistant,
    };
    let confirmed = run_outcome.abandoned.is_none();
    let meta = ReceiptMeta {
        timeout_s,
        abandoned: run_outcome.abandoned,
        setup_failed: run_outcome.setup_failed,
        prompt_chars: run_outcome.prompt_chars,
        too_long: run_outcome.too_long,
        kept: carry_kept,
        going_on,
        stash_before,
    };
    let mut rec = receipt_with(input, &worktrees, meta).await;
    position_limits::explain(&mut rec, &kept);
    if state.orchestrator.shutting_down() || exit_confirm::is_shutdown_abandoned(state) {
        return Ok(None);
    }
    #[cfg(test)]
    state.orchestrator.registry().wrap_ups.reach(super::wrap_up::At::HandedIn).await;
    let attempts_max = current["maxAttempts"].as_i64().unwrap_or(3);
    // One click on "go on" is one start.
    let again = rec["status"] == "NEEDS_REWORK" && attempt_no < attempts_max && kept.is_ok() && !going_on;
    // The result was collected meanwhile. Whether it counts is decided here, once: a task the user ended by
    // now delivers nothing and is not tried again; one that is settled can no longer be ended alone.
    if !aborted && (if again { rt.ended() } else { !rt.settle() }) {
        aborted = true;
        rec["status"] = json!("FAILED");
        // A worker whose exit is not confirmed keeps its folder, and its receipt says so.
        if confirmed {
            rec["summary"] = json!("任务已被用户手动终止");
            if going_on {
                worktrees.cleanup_untouched(&ctx).await;
            } else {
                worktrees.cleanup(&ctx).await;
            }
        }
    }
    let status = rec["status"].as_str().unwrap_or_default().to_string();
    {
        let mut run = run_ref.lock().await;
        let model = job.pinned.reckoned().unwrap_or("unknown").to_string();
        let mark = checkpoint && status == "FAILED" && !aborted && !run.cancelled;
        if let Some(a) = run.attempts_mut().iter_mut().find(|a| a["id"] == attempt_id.as_str()) {
            a["receipt"] = json!(status);
            if status == "PASSED" && rec["unfinished"].is_string() {
                a["unfinished"] = rec["unfinished"].clone();
            }
            if mark {
                a["checkpoint"] = json!({"kind": "cli-exit", "model": model});
            }
        }
        if mark {
            run.locks.insert(task_id.clone(), json!(s(&job.agent, "id")));
            run.evidence.insert("dismissed".into(), json!(false));
        }
    }
    if again && !aborted {
        if state.orchestrator.shutting_down() || exit_confirm::is_shutdown_abandoned(state) {
            return Ok(None);
        }
        let run_id = run_ref.lock().await.run_id.clone();
        match worktrees.cleanup_preserving(&ctx, &run_id, &attempt_id).await {
            crate::worktree::Preserved::Clean => {
                let summary = rec["summary"].clone();
                let retry = update_thread(
                    state,
                    tid,
                    json!({"attempt": attempt_no + 1, "status": "REWORKING", "progress": 20, "logSnapshot": "", "receipt": rec, "reworkReason": summary, "latestLine": summary}),
                )
                .await;
                if state.orchestrator.shutting_down() || exit_confirm::is_shutdown_abandoned(state) {
                    return Ok(None);
                }
                *rt.log.lock().unwrap_or_else(|p| p.into_inner()) = String::new();
                return Ok(Some(retry.unwrap_or(current)));
            }
            crate::worktree::Preserved::Pinned { reference, tip } => {
                {
                    let mut run = run_ref.lock().await;
                    let entry = run.evidence.entry(carry_on::KEPT_REFS).or_insert_with(|| json!([]));
                    if let Some(list) = entry.as_array_mut() {
                        list.push(json!({
                            "attempt": attempt_no,
                            "attemptId": attempt_id,
                            "taskId": task_id,
                            "ref": reference,
                            "sha": tip,
                        }));
                    }
                    persist_logged(state, &run, "RUNNING").await;
                }
                let pin_note = carry_on::kept_ref_rework_note(&reference, &tip);
                let prev_summary = s(&rec, "summary");
                let summary = if prev_summary.is_empty() { pin_note } else { format!("{prev_summary}。{pin_note}") };
                rec["summary"] = json!(summary);
                let retry = update_thread(
                    state,
                    tid,
                    json!({"attempt": attempt_no + 1, "status": "REWORKING", "progress": 20, "logSnapshot": "", "receipt": rec, "reworkReason": summary, "latestLine": summary}),
                )
                .await;
                if state.orchestrator.shutting_down() || exit_confirm::is_shutdown_abandoned(state) {
                    return Ok(None);
                }
                *rt.log.lock().unwrap_or_else(|p| p.into_inner()) = String::new();
                return Ok(Some(retry.unwrap_or(current)));
            }
            crate::worktree::Preserved::KeptInPlace { why, pinned } => {
                {
                    let mut run = run_ref.lock().await;
                    if let Some((ref reference, ref tip)) = pinned {
                        let entry = run.evidence.entry(carry_on::KEPT_REFS).or_insert_with(|| json!([]));
                        if let Some(list) = entry.as_array_mut() {
                            list.push(json!({
                                "attempt": attempt_no,
                                "attemptId": attempt_id,
                                "taskId": task_id,
                                "ref": reference,
                                "sha": tip,
                            }));
                        }
                    }
                    if let Some(a) = run.attempts_mut().iter_mut().find(|a| a["id"] == attempt_id.as_str()) {
                        a["receipt"] = json!("FAILED");
                    }
                    persist_logged(state, &run, "RUNNING").await;
                }
                let branch_part = ctx.branch_name.as_deref().map(|b| format!("（分支 `{b}`）")).unwrap_or_default();
                let pin_part = pinned
                    .as_ref()
                    .map(|(r, t)| format!("同时已另存在引用 `{r}`（提交 `{}`）。", super::text::js_head(t, 12)))
                    .unwrap_or_default();
                rec["status"] = json!("FAILED");
                rec["summary"] = json!(format!(
                    "无法安全清理上一次的工作树，未自动重做：{why}。上一次的改动原样留在工作树 `{dir}`{branch_part}，请人工核对。{pin_part}"
                ));
            }
        }
    }
    if status == "PASSED" && !aborted {
        #[cfg(test)]
        state.orchestrator.registry().wrap_ups.reach(super::wrap_up::At::Settled).await;
        let staged = position_limits::stage(state, run_ref, job, &attempt_id, &rec, &integration, &ctx, going_on).await?;
        if state.orchestrator.shutting_down() || exit_confirm::is_shutdown_abandoned(state) {
            return Ok(None);
        }
        {
            let mut run = run_ref.lock().await;
            if state.orchestrator.shutting_down() || exit_confirm::is_shutdown_abandoned(state) {
                return Ok(None);
            }
            if let Some(a) = run.attempts_mut().iter_mut().find(|a| a["id"] == attempt_id.as_str()) {
                a["fileCount"] = json!(staged.files.len());
                a["files"] = json!(staged.files.iter().take(64).map(|f| super::text::js_head(f, 400).to_string()).collect::<Vec<_>>());
                a["before"] = json!(staged.before);
                a["after"] = json!(staged.sha);
            }
            run.commits.insert(task_id.clone(), staged.sha.clone());
            run.candidate_sha = staged.sha.clone();
            let patch = json!({"receipt": rec, "status": "DONE", "progress": 100, "latestLine": rec["summary"], "attempt": attempt_no});
            // The member's paid work: without its receipt it would be asked for again.
            if let Err(e) = super::late::keep_run(state, &run, "RUNNING", Some((tid.clone(), patch))).await {
                crate::logging::error("REVIEW", "状态写入失败", json!({"error": e.message}));
            }
        }
        if state.orchestrator.shutting_down() || exit_confirm::is_shutdown_abandoned(state) {
            return Ok(None);
        }
        worktrees.cleanup(&ctx).await;
    } else {
        rec["status"] = json!("FAILED");
    }
    if state.orchestrator.shutting_down() || exit_confirm::is_shutdown_abandoned(state) {
        return Ok(None);
    }
    let done = rec["status"] == "PASSED";
    let final_thread = update_thread(
        state,
        tid,
        json!({"status": if done { "DONE" } else { "FAILED" }, "progress": if done { 100 } else { current["progress"].as_i64().unwrap_or(0) },
               "latestLine": rec["summary"], "logSnapshot": rt.log(), "receipt": rec}),
    )
    .await;
    if state.orchestrator.shutting_down() || exit_confirm::is_shutdown_abandoned(state) {
        return Ok(None);
    }
    let seconds = rec["durationMs"].as_f64().unwrap_or(0.0) / 1000.0;
    let text = format!(
        "{} · {} · {seconds:.1}s · [{}]",
        s(&job.agent, "displayName"),
        s(thread, "title"),
        if done { "已回传 · 待批次验收" } else { "未通过 ✕" }
    );
    card(state, final_thread.as_ref().unwrap_or(thread), &job.agent, &text).await;
    Ok(None)
}

#[cfg(test)]
#[path = "worker_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "worker_abort_tests.rs"]
mod abort_tests;

#[cfg(test)]
mod spawn_error_tests {
    use super::*;

    #[test]
    fn spawn_error_line_is_cut_at_500() {
        let short = "a".repeat(499);
        assert_eq!(spawn_error_line(&short), short);

        let long = "x".repeat(40_000);
        let cut = spawn_error_line(&long);
        assert!(js_len(&cut) <= 540, "expected js_len <= 540, got {}", js_len(&cut));
        assert!(cut.ends_with("原文共 40000 字）"), "unexpected suffix: {cut}");
    }

    #[test]
    fn a_start_without_an_open_file_keeps_its_own_words() {
        let err = PtyError::NoOpenFiles("到了上限".into());
        assert!(matches!(classify_spawn_error(&err, false), SpawnFailure::NoOpenFiles(reason) if reason == "到了上限"));
        assert!(matches!(classify_spawn_error(&PtyError::Spawn("x".into()), false), SpawnFailure::Other(_)));
    }

    #[test]
    fn fallback_sees_os_error_206_before_the_cut() {
        let raw = format!("无法启动进程: CreateProcessW `{}` in cwd `x` failed: 文件名或扩展名太长。 (os error 206)", "a".repeat(40_000));
        let err = PtyError::Spawn(raw);
        assert!(
            matches!(classify_spawn_error(&err, true), SpawnFailure::TooLong(_)),
            "expected OS error 206 fallback to be recognised before truncation"
        );
        let plain = prompt_too_long_message(40_000);
        assert!(js_len(&plain) <= 540, "expected plain message <= 540 units, got {}", js_len(&plain));
    }

    #[test]
    fn a_short_os_error_206_is_not_a_long_prompt() {
        let raw = "CreateProcessW `C:\\very\\long\\path\\tool.exe -p hi` in cwd `x` failed: 文件名或扩展名太长。 (os error 206)";
        let err = PtyError::Spawn(raw.to_string());
        assert!(
            matches!(classify_spawn_error(&err, true), SpawnFailure::Other(_)),
            "short OS error 206 (long path) must not be misclassified as PROMPT_TOO_LONG"
        );
    }
}
