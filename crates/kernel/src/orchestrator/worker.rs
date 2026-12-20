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
use super::complexity::Level;
use super::exit_confirm::{self, AbandonTransition, AbandonedInfo};
use super::managed::{RunRef, emit, get_thread, persist_logged, update_thread};
use super::receipt::{Exit, ReceiptInput, ReceiptMeta, cli_args, prompt, receipt_with};
use super::text::{js_len, js_tail};
use crate::pty::{Confirmation, PtySpec};
use crate::server::Shared;
use crate::worktree::{Context, Worktrees};
use crate::worktree_quarantine::{self, Kind, Target};
use crate::{logging, repo, util};

/// The log a thread keeps in memory while it runs (the TypeScript kernel keeps 40 000 characters
/// and persists the last 16 000).
const LOG_CHARS: usize = 40_000;

struct RunOutcome {
    exit: Exit,
    abandoned: Option<AbandonedInfo>,
    setup_failed: Option<String>,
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
    pub paused: AtomicBool,
    log: StdMutex<String>,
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

    fn log(&self) -> String {
        self.log.lock().unwrap_or_else(|p| p.into_inner()).clone()
    }

    /// Asks the worker to stop (`abortController.abort()` with `abortedByUser`).
    pub fn cancel(&self) {
        self.aborted_by_user.store(true, Ordering::SeqCst);
        let _ = self.abort.send(true);
    }

    #[cfg(test)]
    pub(super) fn test_runtime(thread_id: &str, session_id: &str) -> Runtime {
        let (abort, _) = watch::channel(false);
        Runtime {
            thread_id: thread_id.into(),
            session_id: session_id.into(),
            aborted_by_user: AtomicBool::new(false),
            abort,
            paused: AtomicBool::new(false),
            log: StdMutex::new(String::new()),
        }
    }
}

/// What the scheduler hands a worker.
pub struct Job {
    pub thread_id: String,
    pub task: Value,
    pub agent: Value,
    pub route: Value,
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
        return RunOutcome { exit, abandoned: None, setup_failed: None };
    }
    let agent = &job.agent;
    let display = s(agent, "displayName");
    let Some(exe) = agent["executablePath"].as_str().filter(|p| !p.is_empty() && agent["installed"] == true) else {
        rt.append(
            state,
            &format!(
                "\x1b[33m[CLI 未安装]\x1b[0m 本机未检测到 {display} ({})，请在「⚙️ 设置 -> CLI 招聘商店」点击一键安装。\r\n",
                s(agent, "name")
            ),
        );
        return RunOutcome { exit: Exit { code: Some(1), timed_out: false, started: false }, abandoned: None, setup_failed: None };
    };
    let policy = state.db.call(|c| super::store::read_policy(c)).await.unwrap_or(Value::Null);
    let id = s(agent, "id");
    let preface = policy["workerDispatchPreface"].as_str().unwrap_or_default();
    let text = prompt(thread, &job.task, job.level, preface, input.revision, &input.blocks);
    let model = job.route["modelId"]
        .as_str()
        .filter(|m| job.route["targetKind"] == "cli" && *m != "default-model" && Some(*m) != agent["modelId"].as_str())
        .map(str::to_string);
    super::usage::dispatched(state, job, thread, &text, model.as_deref(), None, input).await;
    super::usage::worker_prompt(state, job, thread, &text, model.as_deref()).await;
    let (args, mut env) = cli_args(id, &text, &dir, job.level, model.as_deref());
    let level = job.level;
    let preview = super::receipt::cli_preview(id, level, model.as_deref());
    let program = std::path::Path::new(exe).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    rt.append(
        state,
        &format!(
            "\x1b[36m[思考调度]\x1b[0m {} ({})\r\n\x1b[90m$ {program} {}<prompt ({} chars)>\x1b[0m\r\n",
            level.label(),
            level.as_str().to_uppercase(),
            if preview.is_empty() { String::new() } else { format!("{preview} ") },
            js_len(&text)
        ),
    );
    if rt.aborted_by_user.load(Ordering::SeqCst) {
        return RunOutcome { exit: Exit { code: Some(1), timed_out: false, started: false }, abandoned: None, setup_failed: None };
    }
    env.push(("AGENT_OFFICE_ROLE".into(), Some("worker".into())));
    let mut spec = PtySpec::new(&rt.thread_id, &rt.session_id, exe, args, &dir);
    spec.env = env;
    let watched = match state.pty.create_watched(spec) {
        Ok((_, watched)) => Arc::new(watched),
        Err(e) => {
            rt.append(state, &format!("\r\n\x1b[31m[执行异常]\x1b[0m {e}\r\n"));
            return RunOutcome { exit: Exit { code: Some(1), timed_out: false, started: false }, abandoned: None, setup_failed: None };
        }
    };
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
            tokio::time::sleep(Duration::from_secs(timeout_s as u64)).await;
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
                && t["status"] == "RUNNING"
                && t["progress"].as_i64().unwrap_or(0) < 82
            {
                if state.orchestrator.shutting_down() || exit_confirm::is_shutdown_abandoned(state) {
                    break;
                }
                update_thread(state, &rt.thread_id, json!({"progress": (t["progress"].as_i64().unwrap_or(0) + 3).min(82)})).await;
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
    }
    RunOutcome {
        exit: Exit { code, timed_out, started: pty_exit.setup_failed.is_none() },
        abandoned: abandoned_info,
        setup_failed: pty_exit.setup_failed.clone(),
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
    .await;
}

async fn lifecycle_with<F, Fut>(state: &Shared, run_ref: RunRef, job: Job, mut exec: F)
where
    F: FnMut(Shared, Arc<Runtime>, Job, Value, Context, i64, PromptInput) -> Fut,
    Fut: std::future::Future<Output = RunOutcome>,
{
    let tid = job.thread_id.clone();
    let Some(thread) = get_thread(state, &tid).await else { return };
    let (abort_tx, _) = watch::channel(false);
    let rt = Arc::new(Runtime {
        thread_id: tid.clone(),
        session_id: s(&thread, "sessionId").into(),
        aborted_by_user: AtomicBool::new(false),
        abort: abort_tx,
        paused: AtomicBool::new(false),
        log: StdMutex::new(s(&thread, "logSnapshot").into()),
    });
    let registry = state.orchestrator.registry();
    registry.runtimes.lock().unwrap_or_else(|p| p.into_inner()).insert(tid.clone(), rt.clone());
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
                if !state.orchestrator.shutting_down() && !exit_confirm::is_shutdown_abandoned(state) {
                    rt.append(state, &format!("\r\n\x1b[31m[执行异常]\x1b[0m {message}\r\n"));
                    update_thread(state, &tid, json!({"status": "FAILED", "latestLine": message, "logSnapshot": rt.log()})).await;
                }
                break;
            }
        }
    }
    watcher.abort();
    {
        let mut map = registry.runtimes.lock().unwrap_or_else(|p| p.into_inner());
        if map.get(&tid).is_some_and(|r| Arc::ptr_eq(r, &rt)) {
            map.remove(&tid);
        }
    }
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
    let task_id = s(&job.task, "id").to_string();
    let (resumed, integration, workspace, session_id, supervisor) = {
        let run = run_ref.lock().await;
        (
            run.evidence.get("resumed") == Some(&json!(true)),
            run.integration.clone(),
            run.workspace.clone(),
            run.session_id.clone(),
            run.supervisor_id.clone(),
        )
    };
    let integration = integration.ok_or("候选工作树不存在")?;
    if resumed {
        integration.assert_ready().await.map_err(|e| e.to_string())?;
    }
    let worktrees = Worktrees::new(&state.data_dir);
    let ctx = worktrees
        .prepare(&state.db, std::path::Path::new(&workspace), &session_id, tid, Some(&job.base))
        .await
        .map_err(|e| e.to_string())?;
    if rt.aborted_by_user.load(Ordering::SeqCst) {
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
        let model = job.route["modelId"].as_str().or(job.agent["modelId"].as_str()).unwrap_or("unknown").to_string();
        let record = json!({"id": attempt_id, "threadId": tid, "taskId": task_id, "agentId": s(&job.agent, "id"), "input": job.base,
            "dependencies": deps, "path": dir, "branch": ctx.branch_name, "startedAt": util::now_ms()});
        run.attempts_mut().push(record);
        let mut call = json!({"id": attempt_id, "role": "worker", "attempt": attempt_no, "task": task_id, "channel": s(&job.agent, "kind"),
            "model": model, "source": "unknown", "status": "pending"});
        super::usage::call_started(&mut call, state, job, thread);
        let calls = run.evidence.entry("calls").or_insert_with(|| json!([]));
        if let Some(list) = calls.as_array_mut() {
            list.push(call);
        }
        persist_logged(state, &run, "RUNNING").await;
    }
    let started_at = util::now_ms();
    let timeout_s =
        state.db.call(|c| super::store::read_policy(c)).await.ok().and_then(|p| p["workerTimeoutSeconds"].as_i64()).unwrap_or(600).max(0);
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
        super::worker_prompt::Inputs { thread, level: job.level, workspace: &workspace, goal: &goal, prerequisites_disabled },
    )
    .await;
    let prompt_input = PromptInput { blocks, revision, workspace: workspace.clone(), prerequisites_disabled };
    let job_clone = Job {
        thread_id: job.thread_id.clone(),
        task: job.task.clone(),
        agent: job.agent.clone(),
        route: job.route.clone(),
        base: job.base.clone(),
        level: job.level,
    };
    let run_outcome = exec(state.clone(), rt.clone(), job_clone, thread.clone(), ctx.clone(), timeout_s, prompt_input).await;
    let exit = run_outcome.exit;
    let aborted = rt.aborted_by_user.load(Ordering::SeqCst);
    // Design 3.5 step 4: once `abandon_all` marks this kernel shutdown-abandoned, a late-waking
    // worker must not touch the database, emit updates, or clean up its worktree. During `settle`
    // (`shutting_down() && !is_shutdown_abandoned`), `exitedAt` is still persisted.
    if exit_confirm::is_shutdown_abandoned(state) {
        return Ok(None);
    }
    {
        let mut run = run_ref.lock().await;
        if exit_confirm::is_shutdown_abandoned(state) {
            return Ok(None);
        }
        let (feedback, finalizing) = (run.feedback_emitted, run.finalizing);
        let now = util::now_ms();
        if let Some(a) = run.attempts_mut().iter_mut().find(|a| a["id"] == attempt_id.as_str())
            && a.get("exitedAt").is_none_or(Value::is_null)
        {
            a["exitedAt"] = json!(now);
            a["exitCode"] = json!(exit.code);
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
    super::usage::attempt_finished(state, job, thread, attempt_no, &exit, aborted).await;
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
    let current = get_thread(state, tid).await.unwrap_or_else(|| thread.clone());
    let prior = super::readback::prior_files(&*run_ref.lock().await, &task_id);
    let assistant = super::live::assistant_text(tid);
    let input = ReceiptInput {
        thread: &current,
        task: &job.task,
        ctx: Some(&ctx),
        exit: &exit,
        log: &log,
        aborted,
        checkpoint,
        started_at,
        agent: s(&job.agent, "id"),
        goal: &goal,
        prior: &prior,
        assistant: &assistant,
    };
    let meta = ReceiptMeta { timeout_s, abandoned: run_outcome.abandoned, setup_failed: run_outcome.setup_failed };
    let mut rec = receipt_with(input, &worktrees, meta).await;
    if state.orchestrator.shutting_down() || exit_confirm::is_shutdown_abandoned(state) {
        return Ok(None);
    }
    let status = rec["status"].as_str().unwrap_or_default().to_string();
    {
        let mut run = run_ref.lock().await;
        let model = job.route["modelId"].as_str().unwrap_or("unknown").to_string();
        let mark = checkpoint && status == "FAILED" && !aborted && !run.cancelled;
        if let Some(a) = run.attempts_mut().iter_mut().find(|a| a["id"] == attempt_id.as_str()) {
            a["receipt"] = json!(status);
            if mark {
                a["checkpoint"] = json!({"kind": "cli-exit", "model": model});
            }
        }
        if mark {
            run.locks.insert(task_id.clone(), json!(s(&job.agent, "id")));
            run.evidence.insert("dismissed".into(), json!(false));
        }
    }
    let attempts_max = current["maxAttempts"].as_i64().unwrap_or(3);
    if status == "NEEDS_REWORK" && !aborted && attempt_no < attempts_max {
        if state.orchestrator.shutting_down() || exit_confirm::is_shutdown_abandoned(state) {
            return Ok(None);
        }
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
        worktrees.cleanup(&ctx).await;
        *rt.log.lock().unwrap_or_else(|p| p.into_inner()) = String::new();
        return Ok(Some(retry.unwrap_or(current)));
    }
    if status == "PASSED" && !aborted {
        let scope: Option<Vec<String>> =
            job.task["writeScope"].as_array().map(|w| w.iter().filter_map(Value::as_str).map(str::to_string).collect());
        let staged =
            integration.stage(&ctx, &job.base, scope.as_deref(), super::readback::take_blobs(tid)).await.map_err(|e| e.to_string())?;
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
            let patch = json!({"receipt": rec, "status": "DONE", "progress": 100, "latestLine": rec["summary"]});
            let (id, snapshot, rid) = (tid.clone(), run.snapshot("RUNNING", None), run.run_id.clone());
            let _ = state
                .db
                .call(move |conn| {
                    let tx = conn.transaction()?;
                    super::runs::update_thread(&tx, &id, &patch)?;
                    super::runs::save_run(&tx, &rid, &snapshot)?;
                    tx.commit()?;
                    Ok(())
                })
                .await;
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
mod tests {
    use super::*;

    #[test]
    fn timeout_wins_over_zero_exit_code_for_call_status() {
        // Security audit #19: timed_out with exit code 0 must be "failed", never "completed".
        assert_eq!(call_status(false, &Exit { code: Some(0), timed_out: true, started: true }), "failed");
        assert_eq!(call_status(false, &Exit { code: Some(0), timed_out: false, started: true }), "completed");
        assert_eq!(call_status(false, &Exit { code: Some(1), timed_out: false, started: true }), "failed");
        assert_eq!(call_status(true, &Exit { code: Some(0), timed_out: true, started: true }), "interrupted");
        assert_eq!(call_status(true, &Exit { code: Some(0), timed_out: false, started: true }), "interrupted");
    }

    #[tokio::test]
    async fn shutdown_window_abandoned_worker_leaves_record_for_abandon_all() {
        // K5-R2 #1(a): shutdown has started (`shutting_down() == true`) while `abandon_all` has
        // not yet run, and the worker returns `pty_exit.abandoned == true`. The worker must leave
        // the active record intact so `abandon_all` quarantines the worktree once with
        // `Kind::Shutdown`.
        let (dir, state) = exit_confirm::test_state("worker-shutdown-before-abandon-all");
        let wt = dir.join("worktrees").join("s1").join("t-shutdown-a");
        std::fs::create_dir_all(&wt).unwrap();
        let tid = format!("t-shutdown-a-{}", util::uuid_prefix(8));
        let target = Target {
            path: wt.clone(),
            workspace_path: dir.to_path_buf(),
            branch_name: Some("agentoffice/t-shutdown-a".into()),
            thread_id: Some(tid.clone()),
        };
        let confirm_gen = exit_confirm::register(&state, &tid, target.clone(), None);
        assert!(exit_confirm::mark_unconfirmed(&state, &tid, confirm_gen, 1000, crate::pty::EXIT_UNCONFIRMED, &[4321], None).is_some());

        state.orchestrator.shut_down();
        assert!(state.orchestrator.shutting_down());
        assert!(!exit_confirm::is_shutdown_abandoned(&state));

        let pty_exit = crate::pty::PtyExit { abandoned: true, survivors: vec![4321], ..Default::default() };
        let (code, abandoned_info) = finish_exit_confirmation(&state, &tid, confirm_gen, &target, &pty_exit).await;
        assert_eq!(code, None);
        assert!(abandoned_info.is_none());

        let worktrees = Worktrees::new(&state.data_dir);
        assert!(!worktrees.is_quarantined(&wt).await, "worker must defer quarantine to abandon_all during shutdown");

        exit_confirm::abandon_all(&state).await;
        let entries = worktrees.quarantine_list().list().await;
        assert_eq!(entries.len(), 1, "abandon_all must quarantine the worktree exactly once");
        assert_eq!(entries[0].kind(), Some("shutdown"));

        let _ = worktrees.quarantine_list().remove(&wt).await;
        exit_confirm::clear_for_test(&state);
    }

    #[tokio::test]
    async fn abandoned_worker_returning_after_abandon_all_is_noop() {
        // K5-R2 #1(b): `abandon_all` has already drained the active record and quarantined the
        // worktree before the worker returns `pty_exit.abandoned == true`. The worker side must
        // do nothing: no duplicate quarantine, no overwrite, and no error.
        let (dir, state) = exit_confirm::test_state("worker-shutdown-after-abandon-all");
        let wt = dir.join("worktrees").join("s1").join("t-shutdown-b");
        std::fs::create_dir_all(&wt).unwrap();
        let tid = format!("t-shutdown-b-{}", util::uuid_prefix(8));
        let target = Target {
            path: wt.clone(),
            workspace_path: dir.to_path_buf(),
            branch_name: Some("agentoffice/t-shutdown-b".into()),
            thread_id: Some(tid.clone()),
        };
        let confirm_gen = exit_confirm::register(&state, &tid, target.clone(), None);
        assert!(exit_confirm::mark_unconfirmed(&state, &tid, confirm_gen, 1000, crate::pty::EXIT_UNCONFIRMED, &[5432], None).is_some());

        state.orchestrator.shut_down();
        exit_confirm::abandon_all(&state).await;

        let worktrees = Worktrees::new(&state.data_dir);
        let before = worktrees.quarantine_list().list().await;
        assert_eq!(before.len(), 1);
        assert_eq!(before[0].kind(), Some("shutdown"));

        let pty_exit = crate::pty::PtyExit { abandoned: true, survivors: vec![5432], ..Default::default() };
        let (code, abandoned_info) = finish_exit_confirmation(&state, &tid, confirm_gen, &target, &pty_exit).await;
        assert_eq!(code, None);
        assert!(abandoned_info.is_none());

        let after = worktrees.quarantine_list().list().await;
        assert_eq!(after, before, "worker returning after abandon_all must not duplicate or overwrite quarantine");

        let _ = worktrees.quarantine_list().remove(&wt).await;
        exit_confirm::clear_for_test(&state);
    }

    async fn init_test_repo(tag: &str) -> util::TestDir {
        let dir = util::test_dir(tag);
        for args in [
            vec!["init", "-q", "-b", "main"],
            vec!["config", "user.email", "test@example.invalid"],
            vec!["config", "user.name", "test"],
            vec!["config", "commit.gpgsign", "false"],
        ] {
            let out = crate::worktree::git_limited(&dir, &args, Duration::from_secs(10)).await;
            assert!(out.ok, "git {args:?} failed: {}", out.stderr);
        }
        std::fs::write(dir.join("a.txt"), "a\n").unwrap();
        let out = crate::worktree::git_limited(&dir, &["add", "."], Duration::from_secs(10)).await;
        assert!(out.ok, "git add failed: {}", out.stderr);
        let out = crate::worktree::git_limited(&dir, &["commit", "-qm", "init"], Duration::from_secs(10)).await;
        assert!(out.ok, "git commit failed: {}", out.stderr);
        dir
    }

    async fn setup_lifecycle_fixture(tag: &str) -> (util::TestDir, util::TestDir, Shared, RunRef, Job, String, String) {
        setup_lifecycle_fixture_with_pty(tag, crate::pty::PtyManager::new).await
    }

    async fn setup_lifecycle_fixture_with_pty(
        tag: &str,
        make: impl FnOnce(crate::pty::PtyEvents) -> crate::pty::PtyManager,
    ) -> (util::TestDir, util::TestDir, Shared, RunRef, Job, String, String) {
        let ws = init_test_repo(&format!("{tag}-ws")).await;
        let (data_dir, state) = exit_confirm::test_state_with_pty(&format!("{tag}-data"), make);
        worktree_quarantine::bind_database(&state);
        let run_id = format!("run-{}", util::uuid_prefix(8));
        let tid = format!("t-{}", util::uuid_prefix(8));
        let integration = super::super::git_run::RunIntegration::open(&ws, &run_id).await.unwrap();
        let base = integration.source_ref().await;
        let ws_str = ws.to_string_lossy().into_owned();
        let (tid_db, ws_db) = (tid.clone(), ws_str.clone());
        let sid = state
            .db
            .call(move |conn| {
                let session = repo::create_session(
                    conn,
                    repo::NewSession {
                        title: Some("s".into()),
                        workspace_path: Some(ws_db.clone()),
                        supervisor_agent_id: Some("claude".into()),
                        require_plan_approval: None,
                    },
                    &ws_db,
                    "claude",
                )?;
                let sid = session["id"].as_str().unwrap().to_string();
                super::super::runs::create_thread(
                    conn,
                    &json!({
                        "id": tid_db,
                        "sessionId": sid,
                        "agentId": "codex",
                        "agentName": "Codex CLI",
                        "title": "task-1",
                        "status": "DISPATCHING",
                        "attempt": 1,
                        "maxAttempts": 2,
                    }),
                )?;
                Ok(sid)
            })
            .await
            .unwrap();
        let (_abort_tx, abort_rx) = watch::channel(false);
        let run = super::super::managed::Run {
            run_id: run_id.clone(),
            session_id: sid.clone(),
            user_goal: "goal".into(),
            thread_ids: vec![tid.clone()],
            feedback_emitted: false,
            workspace: ws_str.clone(),
            workspace_key: ws_str,
            policy: json!({}),
            supervisor_id: "claude".into(),
            tasks: vec![json!({"id": "task1", "role": "implement", "title": "task-1", "writeScope": ["b.txt"]})],
            threads: vec![("task1".into(), tid.clone())],
            states: std::collections::HashMap::from([("task1".into(), super::super::managed::TaskState::Running)]),
            commits: std::collections::HashMap::new(),
            locks: serde_json::Map::new(),
            levels: std::collections::HashMap::new(),
            cancelled: false,
            finalizing: false,
            evidence: serde_json::Map::new(),
            integration: Some(Arc::new(integration)),
            allow_auto_publish: false,
            abort: abort_rx,
            candidate_sha: base.clone(),
            disable_prerequisites: true,
        };
        {
            let (rid, snap) = (run_id.clone(), run.snapshot("RUNNING", None));
            state.db.call(move |conn| super::super::runs::save_run(conn, &rid, &snap).map(|_| ())).await.unwrap();
        }
        let run_ref = Arc::new(tokio::sync::Mutex::new(run));
        let job = Job {
            thread_id: tid.clone(),
            task: json!({"id": "task1", "role": "implement", "title": "task-1", "writeScope": ["b.txt"]}),
            agent: json!({"id": "codex", "kind": "cli", "displayName": "Codex CLI", "modelId": "gpt-5"}),
            route: json!({"modelId": "gpt-5", "targetKind": "cli"}),
            base,
            level: Level::Low,
        };
        (ws, data_dir, state, run_ref, job, run_id, tid)
    }

    /// FX5-R #1: an already-`Unconfirmed` worker whose lifecycle is skipped by shutdown/settle and
    /// wakes up AFTER `abandon_all` and `db.close()` must not make any DB calls, emit any thread
    /// updates/events, or clean up its quarantined worktree.
    #[tokio::test]
    async fn abandoned_lifecycle_waking_after_db_close_does_not_touch_db_or_emit_updates() {
        let (_ws, _data_dir, state, run_ref, job, _run_id, tid) = setup_lifecycle_fixture("worker-late-wake").await;
        let (done_tx, done_rx) = watch::channel::<Option<Arc<crate::pty::PtyExit>>>(None);
        let (ready_tx, ready_rx) = tokio::sync::oneshot::channel::<std::path::PathBuf>();
        let (finished_tx, finished_rx) = tokio::sync::oneshot::channel::<()>();
        let last_kill_sent = Arc::new(AtomicBool::new(false));

        let ready_tx = Arc::new(StdMutex::new(Some(ready_tx)));
        let done_rx_slot = Arc::new(StdMutex::new(Some(done_rx)));
        let last_kill_clone = last_kill_sent.clone();
        let st_task = state.clone();
        let run_task = run_ref.clone();
        let handle = tokio::spawn(async move {
            lifecycle_with(&st_task, run_task, job, move |state, _rt, job, thread, ctx, _timeout_s, _prompt| {
                let ready_tx = ready_tx.clone();
                let done_rx_slot = done_rx_slot.clone();
                let last_kill_clone = last_kill_clone.clone();
                async move {
                    // Record prompt usage so `usage::attempt_finished` would write telemetry if not guarded.
                    super::super::usage::worker_prompt(&state, &job, &thread, "hello prompt", None).await;
                    let target = Target {
                        path: ctx.execution_path.clone(),
                        workspace_path: ctx.workspace_path.clone(),
                        branch_name: ctx.branch_name.clone(),
                        thread_id: Some(job.thread_id.clone()),
                    };
                    let mut rx = done_rx_slot.lock().unwrap().take().unwrap();
                    let confirm_gen =
                        exit_confirm::register_pending_for_test(&state, &job.thread_id, target.clone(), rx.clone(), last_kill_clone);
                    assert!(
                        exit_confirm::mark_unconfirmed(
                            &state,
                            &job.thread_id,
                            confirm_gen,
                            1000,
                            crate::pty::EXIT_UNCONFIRMED,
                            &[33373],
                            None
                        )
                        .is_some()
                    );
                    if let Some(tx) = ready_tx.lock().unwrap().take() {
                        let _ = tx.send(ctx.execution_path.clone());
                    }
                    let pty_exit = loop {
                        if let Some(exit) = rx.borrow().clone() {
                            break exit;
                        }
                        if rx.changed().await.is_err() {
                            break Arc::new(crate::pty::PtyExit { abandoned: true, survivors: vec![33373], ..Default::default() });
                        }
                    };
                    let (code, abandoned) = finish_exit_confirmation(&state, &job.thread_id, confirm_gen, &target, &pty_exit).await;
                    RunOutcome { exit: Exit { code, timed_out: false, started: true }, abandoned, setup_failed: None }
                }
            })
            .await;
            let _ = finished_tx.send(());
        });
        state.orchestrator.registry().track_thread(tid.clone(), handle);

        let wt_path = ready_rx.await.unwrap();
        assert!(wt_path.exists());

        // Shutdown sequence: already-unconfirmed worker is skipped by shut_down & settle,
        // abandoned by abandon_all, then DB closes before the lifecycle wakes up.
        let budget = crate::shutdown::ShutdownBudget::start();
        state.orchestrator.shut_down();
        let lifecycles = super::super::control::shut_down_with_budget(&state, budget).await;
        super::super::control::settle_with_budget(&state, lifecycles, budget).await;
        exit_confirm::abandon_all_with_budget(&state, budget).await;
        assert!(last_kill_sent.load(Ordering::SeqCst));
        let closing = state.clone();
        tokio::task::spawn_blocking(move || closing.db.close()).await.unwrap();

        // Start tapping hub events and check DB closed-call count strictly AFTER db.close().
        let mut hub_rx = state.hub.tap_for_test();
        assert_eq!(state.db.closed_call_count(), 0);

        // Now wake up the skipped lifecycle task AFTER db.close().
        let _ = done_tx.send(Some(Arc::new(crate::pty::PtyExit {
            code: Some(0),
            abandoned: true,
            survivors: vec![33373],
            ..Default::default()
        })));
        tokio::time::timeout(Duration::from_secs(5), finished_rx).await.expect("lifecycle must exit promptly").unwrap();

        assert_eq!(state.db.closed_call_count(), 0, "abandoned lifecycle waking after db.close() must not call Db::call");
        let mut late_events = Vec::new();
        while let Ok(ev) = hub_rx.try_recv() {
            late_events.push(ev);
        }
        assert!(late_events.is_empty(), "abandoned lifecycle must not broadcast any events after wakeup: {late_events:?}");
        assert!(wt_path.exists(), "abandoned lifecycle must not clean up its quarantined worktree");
        exit_confirm::clear_for_test(&state);
    }

    /// Control test for FX5-R #1: without shutdown, normal lifecycle exit persists `exitedAt`,
    /// writes usage telemetry, and broadcasts `THREAD_UPDATED`.
    #[tokio::test]
    async fn normal_lifecycle_exit_writes_db_telemetry_and_thread_updates() {
        let (_ws, _data_dir, state, run_ref, job, run_id, _tid) = setup_lifecycle_fixture("worker-normal-exit").await;
        let mut hub_rx = state.hub.tap_for_test();

        lifecycle_with(&state, run_ref.clone(), job, |state, _rt, job, thread, ctx, _timeout_s, _prompt| async move {
            super::super::usage::worker_prompt(&state, &job, &thread, "hello prompt", None).await;
            std::fs::write(ctx.execution_path.join("b.txt"), "hello\n").unwrap();
            RunOutcome { exit: Exit { code: Some(0), timed_out: false, started: true }, abandoned: None, setup_failed: None }
        })
        .await;

        let rid = run_id.clone();
        let saved = state.db.call(move |conn| super::super::runs::get_run(conn, &rid)).await.unwrap().unwrap();
        let att = saved["attempts"].as_array().and_then(|a| a.first()).expect("attempt must be persisted");
        assert!(att["exitedAt"].as_i64().is_some(), "normal exit must persist exitedAt: {saved}");

        let telemetry_count: i64 =
            state.db.call(|conn| Ok(conn.query_row("SELECT COUNT(*) FROM task_token_telemetry", [], |r| r.get(0))?)).await.unwrap();
        assert!(telemetry_count >= 1, "normal exit must record usage telemetry");

        let mut saw_thread_updated = false;
        while let Ok(ev) = hub_rx.try_recv() {
            if ev["type"] == "THREAD_UPDATED" {
                saw_thread_updated = true;
            }
        }
        assert!(saw_thread_updated, "normal exit must emit THREAD_UPDATED");
        exit_confirm::clear_for_test(&state);
    }

    async fn mark_run_has_plan(state: &Shared, run_id: &str) {
        let rid = run_id.to_string();
        state
            .db
            .call(move |conn| {
                let mut snap = super::super::runs::get_run(conn, &rid)?.expect("run must exist");
                snap["planId"] = json!("plan-1");
                super::super::runs::save_run(conn, &rid, &snap).map(|_| ())
            })
            .await
            .unwrap();
    }

    // TS: worker-timeout.test.ts — 执行超时记为超时而不是用户终止；等进程组真实退出后才释放工位
    #[tokio::test]
    async fn timed_out_attempt_records_exit_code_without_checkpoint_or_abort_wording() {
        let (_ws, _data_dir, state, run_ref, job, run_id, tid) = setup_lifecycle_fixture("worker-timeout-attempt").await;
        mark_run_has_plan(&state, &run_id).await;

        lifecycle_with(&state, run_ref.clone(), job, |_state, _rt, _job, _thread, _ctx, _timeout_s, _prompt| async move {
            RunOutcome { exit: Exit { code: Some(1), timed_out: true, started: true }, abandoned: None, setup_failed: None }
        })
        .await;

        let rid = run_id.clone();
        let saved = state.db.call(move |conn| super::super::runs::get_run(conn, &rid)).await.unwrap().unwrap();
        let att = saved["attempts"].as_array().and_then(|a| a.first()).expect("attempt must be persisted");
        assert!(att["exitedAt"].as_i64().is_some(), "timed-out attempt must record exitedAt: {att}");
        assert_eq!(att["exitCode"], json!(1));
        assert!(att.get("checkpoint").is_none() || att["checkpoint"].is_null(), "timeout must not create checkpoint: {att}");

        let thread = get_thread(&state, &tid).await.expect("thread must exist");
        assert_eq!(thread["status"], json!("FAILED"));
        let summary = thread["receipt"]["summary"].as_str().unwrap_or_default();
        assert!(summary.contains("超时"), "expected timeout wording in receipt summary: {summary}");
        assert!(!summary.contains("用户手动终止"), "timeout must not say user abort: {summary}");
        assert!(!summary.contains("未确认"), "timeout must not say unconfirmed: {summary}");
        exit_confirm::clear_for_test(&state);
    }

    // TS: exit-checkpoint.test.ts — 不得生成可操作断点：unknown / cancelled
    #[tokio::test]
    async fn unknown_and_cancelled_exits_do_not_create_actionable_checkpoint() {
        // Note: on the FAILED path `worker::attempt` persists `exitedAt`/`exitCode` before
        // computing `checkpoint`, and writes `checkpoint` into `run_ref` in memory (the DB row
        // is only rewritten later by the orchestrator or on PASSED). Assert both in-memory
        // `run_ref` attempts (what the product actually mutates here) and the DB snapshot.

        // Case 1: unknown exit status (code: None).
        {
            let (_ws, _data_dir, state, run_ref, job, run_id, tid) = setup_lifecycle_fixture("worker-no-cp-unknown").await;
            mark_run_has_plan(&state, &run_id).await;
            lifecycle_with(&state, run_ref.clone(), job, |_state, _rt, _job, _thread, _ctx, _timeout_s, _prompt| async move {
                RunOutcome { exit: Exit { code: None, timed_out: false, started: true }, abandoned: None, setup_failed: None }
            })
            .await;
            {
                let run = run_ref.lock().await;
                let mem_attempts = run.attempts();
                let mem_att = mem_attempts.first().expect("attempt must exist in memory");
                assert!(
                    mem_att.get("checkpoint").is_none() || mem_att["checkpoint"].is_null(),
                    "unknown exit must not create checkpoint in memory: {mem_att}"
                );
                assert!(run.locks.is_empty(), "unknown exit must not acquire checkpoint lock: {:?}", run.locks);
            }
            let rid = run_id.clone();
            let saved = state.db.call(move |conn| super::super::runs::get_run(conn, &rid)).await.unwrap().unwrap();
            let att = saved["attempts"].as_array().and_then(|a| a.first()).expect("attempt must exist");
            assert!(att.get("checkpoint").is_none() || att["checkpoint"].is_null(), "unknown exit must not create checkpoint: {att}");
            let thread = get_thread(&state, &tid).await.expect("thread must exist");
            assert_eq!(thread["status"], json!("FAILED"));
            exit_confirm::clear_for_test(&state);
        }

        // Case 2: user-cancelled run exiting with code 17.
        {
            let (_ws, _data_dir, state, run_ref, job, run_id, tid) = setup_lifecycle_fixture("worker-no-cp-cancelled").await;
            mark_run_has_plan(&state, &run_id).await;
            lifecycle_with(&state, run_ref.clone(), job, |_state, rt, _job, _thread, _ctx, _timeout_s, _prompt| async move {
                rt.aborted_by_user.store(true, Ordering::SeqCst);
                RunOutcome { exit: Exit { code: Some(17), timed_out: false, started: true }, abandoned: None, setup_failed: None }
            })
            .await;
            {
                let run = run_ref.lock().await;
                let mem_attempts = run.attempts();
                let mem_att = mem_attempts.first().expect("attempt must exist in memory");
                assert!(
                    mem_att.get("checkpoint").is_none() || mem_att["checkpoint"].is_null(),
                    "cancelled exit must not create checkpoint in memory: {mem_att}"
                );
                assert!(run.locks.is_empty(), "cancelled exit must not acquire checkpoint lock: {:?}", run.locks);
            }
            let rid = run_id.clone();
            let saved = state.db.call(move |conn| super::super::runs::get_run(conn, &rid)).await.unwrap().unwrap();
            let att = saved["attempts"].as_array().and_then(|a| a.first()).expect("attempt must exist");
            assert!(att.get("checkpoint").is_none() || att["checkpoint"].is_null(), "cancelled exit must not create checkpoint: {att}");
            let thread = get_thread(&state, &tid).await.expect("thread must exist");
            assert_eq!(thread["status"], json!("FAILED"));
            exit_confirm::clear_for_test(&state);
        }
    }

    // TS: exit-confirm.test.ts — 退出未确认期间不释放工位、不清理、不返工；确认结束后照常返工
    #[tokio::test]
    async fn unconfirmed_exit_holds_slot_and_worktree_then_reworks_in_same_dir_after_confirm() {
        let (_ws, data_dir, state, run_ref, mut job, run_id, tid) = setup_lifecycle_fixture("worker-unconf-rework").await;

        // Build a minimal real CLI shim so attempt 1 runs through the real product `execute(...)`
        // (real PTY, real `exit_confirm::register`, real product confirmation observer task).
        let release_flag = data_dir.join("release-attempt-1.flag");
        let script = data_dir.join("fake-cli.js");
        std::fs::write(
            &script,
            format!(
                "const fs = require('fs');\n\
                 const flag = {};\n\
                 const t = setInterval(() => {{ if (fs.existsSync(flag)) {{ clearInterval(t); process.exit(1); }} }}, 25);\n\
                 setTimeout(() => {{ clearInterval(t); process.exit(2); }}, 45000);\n",
                serde_json::to_string(&release_flag.to_string_lossy()).unwrap()
            ),
        )
        .unwrap();

        #[cfg(windows)]
        let cli_path = {
            let shim = data_dir.join("fake-cli.cmd");
            let content = "@ECHO off\r\nSET \"dp0=%~dp0\"\r\nSET \"_prog=node\"\r\n\"%_prog%\" \"%dp0%\\fake-cli.js\" %*\r\n";
            std::fs::write(&shim, content).unwrap();
            shim
        };
        #[cfg(unix)]
        let cli_path = {
            use std::os::unix::fs::PermissionsExt;
            let bin = data_dir.join("fake-cli");
            std::fs::write(&bin, format!("#!/bin/sh\nexec node \"{}\" \"$@\"\n", script.display())).unwrap();
            std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
            bin
        };

        job.agent["installed"] = json!(true);
        job.agent["executablePath"] = json!(cli_path.to_string_lossy());

        let call_dirs: Arc<StdMutex<Vec<std::path::PathBuf>>> = Arc::default();
        let call_dirs_clone = call_dirs.clone();
        let st_task = state.clone();
        let run_task = run_ref.clone();
        let handle = tokio::spawn(async move {
            lifecycle_with(&st_task, run_task, job, move |state, rt, job, thread, ctx, timeout_s, prompt_input| {
                let call_dirs_clone = call_dirs_clone.clone();
                async move {
                    let attempt_no = thread["attempt"].as_i64().unwrap_or(1);
                    call_dirs_clone.lock().unwrap().push(ctx.execution_path.clone());
                    if attempt_no == 1 {
                        // Run the real product `execute` so the product observer handles
                        // `Confirmation::Unconfirmed` and `finish_exit_confirmation` confirms exit.
                        execute(&state, &rt, &job, &thread, &ctx, timeout_s, &prompt_input).await
                    } else {
                        std::fs::write(ctx.execution_path.join("b.txt"), "reworked\n").unwrap();
                        RunOutcome { exit: Exit { code: Some(0), timed_out: false, started: true }, abandoned: None, setup_failed: None }
                    }
                }
            })
            .await;
        });

        // Wait until attempt 1's real PTY is running in `state.pty`.
        let pty_ready = tokio::time::timeout(Duration::from_secs(20), async {
            loop {
                if state.pty.has(&tid) {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        })
        .await;
        assert!(pty_ready.is_ok(), "attempt 1 real PTY did not start in time");

        // Give the product observer task a brief moment to complete its initial check and wait on
        // `confirm_rx.changed()`, then inject `Confirmation::Unconfirmed` through the real PTY's
        // confirmation channel.
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(
            state.pty.set_confirmation_for_test(
                &tid,
                Confirmation::Unconfirmed { since_ms: util::now_ms(), reason: crate::pty::EXIT_UNCONFIRMED.into(), pids: vec![44556] },
            ),
            "PTY must still be active when injecting Unconfirmed"
        );

        // Wait for the product observer to persist `latestLine` containing 退出未确认 and PID.
        let saw_unconfirmed = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if let Some(th) = get_thread(&state, &tid).await {
                    let line = th["latestLine"].as_str().unwrap_or_default();
                    if line.contains("退出未确认") && line.contains("44556") {
                        return th;
                    }
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        })
        .await
        .expect("product observer must update latestLine with 退出未确认 and PID");

        // While unconfirmed: thread stays RUNNING, latestLine mentions 退出未确认 and PID, attempt
        // has no exitedAt, worktree exists, and no 2nd dispatch starts.
        assert_eq!(saw_unconfirmed["status"], json!("RUNNING"));
        assert!(exit_confirm::is_unconfirmed(&state, &tid), "product observer must mark thread unconfirmed");
        let first_dir = call_dirs.lock().unwrap().first().expect("attempt 1 dir must be recorded").clone();
        assert!(first_dir.exists(), "worktree must remain while unconfirmed");
        assert_eq!(call_dirs.lock().unwrap().len(), 1, "must not start rework while unconfirmed");
        let rid = run_id.clone();
        let saved_mid = state.db.call(move |conn| super::super::runs::get_run(conn, &rid)).await.unwrap().unwrap();
        let att_mid = saved_mid["attempts"].as_array().and_then(|a| a.first()).unwrap();
        assert!(
            att_mid.get("exitedAt").is_none() || att_mid["exitedAt"].is_null(),
            "unconfirmed attempt must not have exitedAt: {att_mid}"
        );

        // Release the real CLI process (exits with code 1 -> confirmed -> NEEDS_REWORK -> attempt 2).
        // Under heavy `-j 8` suite load on Windows, the post-release path runs ~12 serial `git.exe`
        // subprocesses (diff, worktree cleanup, rework prepare, diff, stage, cleanup) plus ConPTY
        // teardown. Measured under a concurrent full-suite run: up to ~55 s after the release
        // (about 5 s on an idle machine), so the limit is roughly twice that.
        std::fs::write(&release_flag, "go\n").unwrap();
        tokio::time::timeout(Duration::from_secs(120), handle).await.expect("lifecycle must finish").unwrap();

        let dirs = call_dirs.lock().unwrap().clone();
        assert_eq!(dirs.len(), 2, "must rework once confirmed");
        assert_eq!(dirs[1], dirs[0], "rework must reuse the same worktree directory when not quarantined");
        let rid2 = run_id.clone();
        let saved_end = state.db.call(move |conn| super::super::runs::get_run(conn, &rid2)).await.unwrap().unwrap();
        let attempts = saved_end["attempts"].as_array().unwrap();
        assert_eq!(attempts.len(), 2);
        assert!(attempts[0]["exitedAt"].as_i64().is_some(), "attempt 1 must have exitedAt after confirm");
        let th_end = get_thread(&state, &tid).await.unwrap();
        assert_eq!(th_end["attempt"], json!(2));
        assert_eq!(th_end["status"], json!("DONE"));
        exit_confirm::clear_for_test(&state);
    }

    // TS: exit-confirm.test.ts — 等待 60 秒后仍未确认：隔离工作树、记失败，不清理也不返工
    // TS 文案是“仍有进程存活（PID n），工作树已隔离”，Rust 文案不同，计划方 12-20 裁定保留。
    #[tokio::test]
    async fn abandoned_unconfirmed_exit_quarantines_worktree_and_fails_without_rework() {
        let (_ws, _data_dir, state, run_ref, job, _run_id, tid) = setup_lifecycle_fixture("worker-abandoned-quarantine").await;
        let seen_dirs: Arc<StdMutex<Vec<std::path::PathBuf>>> = Arc::default();
        let seen_dirs_clone = seen_dirs.clone();
        let last_kill_sent = Arc::new(AtomicBool::new(false));
        let (_done_tx, done_rx) = watch::channel::<Option<Arc<crate::pty::PtyExit>>>(None);

        lifecycle_with(&state, run_ref.clone(), job, move |state, _rt, job, _thread, ctx, _timeout_s, _prompt| {
            let seen_dirs_clone = seen_dirs_clone.clone();
            let done_rx = done_rx.clone();
            let last_kill_sent = last_kill_sent.clone();
            async move {
                seen_dirs_clone.lock().unwrap().push(ctx.execution_path.clone());
                let target = Target {
                    path: ctx.execution_path.clone(),
                    workspace_path: ctx.workspace_path.clone(),
                    branch_name: ctx.branch_name.clone(),
                    thread_id: Some(job.thread_id.clone()),
                };
                let confirm_gen = exit_confirm::register_pending_for_test(&state, &job.thread_id, target.clone(), done_rx, last_kill_sent);
                assert!(
                    exit_confirm::mark_unconfirmed(
                        &state,
                        &job.thread_id,
                        confirm_gen,
                        1000,
                        crate::pty::EXIT_UNCONFIRMED,
                        &[55667],
                        None,
                    )
                    .is_some()
                );
                let pty_exit = crate::pty::PtyExit { code: Some(0), abandoned: true, survivors: vec![55667], ..Default::default() };
                let (code, abandoned) = finish_exit_confirmation(&state, &job.thread_id, confirm_gen, &target, &pty_exit).await;
                RunOutcome { exit: Exit { code, timed_out: false, started: true }, abandoned, setup_failed: None }
            }
        })
        .await;

        let dirs = seen_dirs.lock().unwrap().clone();
        assert_eq!(dirs.len(), 1, "abandoned unconfirmed attempt must not trigger rework");
        assert!(dirs[0].exists(), "quarantined worktree directory must not be cleaned up");

        let worktrees = Worktrees::new(&state.data_dir);
        assert!(worktrees.is_quarantined(&dirs[0]).await, "abandoned worktree must be recorded in quarantine list");

        let thread = get_thread(&state, &tid).await.expect("thread must exist");
        assert_eq!(thread["status"], json!("FAILED"));
        assert_eq!(thread["attempt"], json!(1));
        let summary = thread["receipt"]["summary"].as_str().unwrap_or_default();
        assert!(
            summary.contains("退出未确认，工作区已隔离") && summary.contains("55667"),
            "unexpected abandoned receipt summary: {summary}"
        );
        assert_eq!(thread["receipt"]["quarantine"]["pids"], json!([55667]));
        assert!(thread["receipt"]["quarantine"]["path"].as_str().is_some_and(|p| !p.is_empty()));

        let mut overlaid = thread.clone();
        exit_confirm::overlay_thread(&state, &mut overlaid);
        assert_eq!(overlaid["exitConfirmation"]["state"], json!("abandoned"));
        let ov_reason = overlaid["exitConfirmation"]["reason"].as_str().unwrap_or_default();
        assert!(
            ov_reason.contains("退出未确认，工作区已隔离") && ov_reason.contains("55667"),
            "unexpected abandoned overlay reason: {ov_reason}"
        );

        let _ = worktrees.quarantine_list().remove(&dirs[0]).await;
        exit_confirm::clear_for_test(&state);
    }

    struct WorkerTestSurvivor(std::process::Child);

    impl WorkerTestSurvivor {
        fn spawn() -> WorkerTestSurvivor {
            let mut cmd = std::process::Command::new("node");
            cmd.args(["-e", "setInterval(()=>{},1e9)"])
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null());
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                cmd.creation_flags(contain::windows::CREATE_NO_WINDOW);
            }
            WorkerTestSurvivor(cmd.spawn().expect("spawn survivor node process"))
        }

        fn pid(&self) -> u32 {
            self.0.id()
        }

        fn is_alive(&mut self) -> bool {
            matches!(self.0.try_wait(), Ok(None))
        }
    }

    impl Drop for WorkerTestSurvivor {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    fn write_rework_cli_fixture(dir: &std::path::Path, calls_file: &std::path::Path) -> std::path::PathBuf {
        let script = dir.join("rework-cli.js");
        std::fs::write(
            &script,
            format!(
                "const fs = require('fs');\n\
                 const callsFile = {};\n\
                 fs.appendFileSync(callsFile, process.cwd() + '\\n');\n\
                 const lines = fs.readFileSync(callsFile, 'utf8').trim().split('\\n').filter(Boolean);\n\
                 if (lines.length >= 2) {{\n\
                   fs.writeFileSync('b.txt', 'reworked\\n');\n\
                   console.log('Created b.txt');\n\
                 }} else {{\n\
                   console.log('Nothing written yet.');\n\
                 }}\n\
                 process.exit(0);\n",
                serde_json::to_string(&calls_file.to_string_lossy()).unwrap()
            ),
        )
        .unwrap();

        #[cfg(windows)]
        {
            let shim = dir.join("rework-cli.cmd");
            let content = "@ECHO off\r\nSET \"dp0=%~dp0\"\r\nSET \"_prog=node\"\r\n\"%_prog%\" \"%dp0%\\rework-cli.js\" %*\r\n";
            std::fs::write(&shim, content).unwrap();
            shim
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let bin = dir.join("rework-cli");
            std::fs::write(&bin, format!("#!/bin/sh\nexec node \"{}\" \"$@\"\n", script.display())).unwrap();
            std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
            bin
        }
    }

    fn read_call_dirs(calls_file: &std::path::Path) -> Vec<String> {
        match std::fs::read_to_string(calls_file) {
            Ok(s) => s.lines().map(str::trim).filter(|l| !l.is_empty()).map(str::to_string).collect(),
            Err(_) => Vec::new(),
        }
    }

    // TS: exit-confirm.test.ts — 退出未确认期间不释放工位、不清理、不返工；确认结束后照常返工
    #[tokio::test]
    async fn unconfirmed_exit_on_a_real_terminal_holds_the_slot_then_reworks_in_the_same_dir() {
        let mut survivor = WorkerTestSurvivor::spawn();
        let spid = survivor.pid();
        let hold = Arc::new(AtomicBool::new(true));
        let hold_hook = hold.clone();
        let (_ws, data_dir, state, run_ref, mut job, run_id, tid) = setup_lifecycle_fixture_with_pty("worker-e8-real", move |events| {
            let timing = crate::pty::ConfirmTiming {
                quick: Duration::from_millis(50),
                retry: Duration::from_millis(50),
                limit: Duration::from_secs(30),
            };
            let hooks = crate::pty::TestHooks {
                check: Some(Arc::new(move |real| {
                    if hold_hook.load(Ordering::SeqCst) {
                        crate::containment::Check { confirmed: false, pids: vec![spid] }
                    } else {
                        real.clone()
                    }
                })),
                skip_kill: None,
            };
            crate::pty::PtyManager::with_test_tuning(events, timing, hooks)
        })
        .await;

        let calls_file = data_dir.join("calls.txt");
        let cli_path = write_rework_cli_fixture(&data_dir, &calls_file);
        job.agent["installed"] = json!(true);
        job.agent["executablePath"] = json!(cli_path.to_string_lossy());

        let st_task = state.clone();
        let run_task = run_ref.clone();
        let handle = tokio::spawn(async move {
            lifecycle(&st_task, run_task, job).await;
        });

        let pid_text = spid.to_string();
        let saw_unconfirmed = tokio::time::timeout(Duration::from_secs(15), async {
            loop {
                if let Some(th) = get_thread(&state, &tid).await {
                    let line = th["latestLine"].as_str().unwrap_or_default();
                    if line.contains("退出未确认") && line.contains(&pid_text) {
                        return th;
                    }
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        })
        .await
        .expect("real terminal must enter 退出未确认 with survivor PID");

        assert_eq!(saw_unconfirmed["status"], json!("RUNNING"));
        tokio::time::sleep(Duration::from_millis(500)).await;

        let th_mid = get_thread(&state, &tid).await.expect("thread must exist");
        assert_eq!(th_mid["status"], json!("RUNNING"), "thread must stay RUNNING while unconfirmed");
        assert!(!handle.is_finished(), "lifecycle must not finish (slot held) while unconfirmed");
        assert!(exit_confirm::is_unconfirmed(&state, &tid), "exit_confirm must mark thread unconfirmed");
        let mid_calls = read_call_dirs(&calls_file);
        assert_eq!(mid_calls.len(), 1, "must not rework while unconfirmed: {mid_calls:?}");
        assert!(std::path::Path::new(&mid_calls[0]).exists(), "worktree must remain while unconfirmed");

        let rid = run_id.clone();
        let saved_mid = state.db.call(move |conn| super::super::runs::get_run(conn, &rid)).await.unwrap().unwrap();
        let att_mid = saved_mid["attempts"].as_array().and_then(|a| a.first()).unwrap();
        assert!(
            att_mid.get("exitedAt").is_none() || att_mid["exitedAt"].is_null(),
            "attempt 1 must not have exitedAt while unconfirmed: {att_mid}"
        );

        hold.store(false, Ordering::SeqCst);
        tokio::time::timeout(Duration::from_secs(120), handle).await.expect("lifecycle must finish within 120 s").unwrap();

        let end_calls = read_call_dirs(&calls_file);
        assert_eq!(end_calls.len(), 2, "must rework once confirmed: {end_calls:?}");
        assert_eq!(end_calls[1], end_calls[0], "rework must reuse the same worktree directory");

        let rid2 = run_id.clone();
        let saved_end = state.db.call(move |conn| super::super::runs::get_run(conn, &rid2)).await.unwrap().unwrap();
        let attempts = saved_end["attempts"].as_array().unwrap();
        assert_eq!(attempts.len(), 2);
        assert!(attempts[0]["exitedAt"].as_i64().is_some(), "attempt 1 must have exitedAt after confirm");

        let worktrees = Worktrees::new(&state.data_dir);
        assert!(worktrees.quarantine_list().list().await.is_empty(), "quarantine list must stay empty");
        let th_end = get_thread(&state, &tid).await.unwrap();
        assert_eq!(th_end["attempt"], json!(2));
        assert_eq!(th_end["status"], json!("DONE"));
        assert!(survivor.is_alive(), "unrelated survivor process must remain alive");
        exit_confirm::clear_for_test(&state);
    }

    // TS: exit-confirm.test.ts — 超过 60 秒确认时限（注入为短时限）：线程失败、工作树隔离、工位释放，返工改用新目录
    #[tokio::test]
    async fn abandoned_exit_on_a_real_terminal_fails_the_thread_and_quarantines_without_rework() {
        let mut survivor = WorkerTestSurvivor::spawn();
        let spid = survivor.pid();
        let (_ws, data_dir, state, run_ref, mut job, _run_id, tid) = setup_lifecycle_fixture_with_pty("worker-e9-real", move |events| {
            let timing = crate::pty::ConfirmTiming {
                quick: Duration::from_millis(30),
                retry: Duration::from_millis(30),
                limit: Duration::from_millis(400),
            };
            let hooks = crate::pty::TestHooks {
                check: Some(Arc::new(move |_| crate::containment::Check { confirmed: false, pids: vec![spid] })),
                skip_kill: None,
            };
            crate::pty::PtyManager::with_test_tuning(events, timing, hooks)
        })
        .await;

        let calls_file = data_dir.join("calls.txt");
        let cli_path = write_rework_cli_fixture(&data_dir, &calls_file);
        job.agent["installed"] = json!(true);
        job.agent["executablePath"] = json!(cli_path.to_string_lossy());

        let st_task = state.clone();
        let run_task = run_ref.clone();
        let handle = tokio::spawn(async move {
            lifecycle(&st_task, run_task, job).await;
        });

        tokio::time::timeout(Duration::from_secs(120), handle).await.expect("lifecycle must finish within 120 s").unwrap();

        let th = get_thread(&state, &tid).await.expect("thread must exist");
        assert_eq!(th["status"], json!("FAILED"));
        let pid_text = spid.to_string();
        let latest = th["latestLine"].as_str().unwrap_or_default();
        let summary = th["receipt"]["summary"].as_str().unwrap_or_default();
        assert!(latest.contains("已隔离") && latest.contains(&pid_text), "unexpected latestLine: {latest}");
        assert!(summary.contains("已隔离") && summary.contains(&pid_text), "unexpected receipt summary: {summary}");

        let calls = read_call_dirs(&calls_file);
        assert_eq!(calls.len(), 1, "must not rework after abandoned exit: {calls:?}");
        let quarantined_dir = std::path::PathBuf::from(&calls[0]);
        assert!(quarantined_dir.exists(), "quarantined worktree directory must remain");

        let worktrees = Worktrees::new(&state.data_dir);
        assert!(worktrees.is_quarantined(&quarantined_dir).await, "worktree must be quarantined");
        let entries = worktrees.quarantine_list().list().await;
        assert_eq!(entries.len(), 1, "expected 1 quarantine entry: {entries:?}");
        assert_eq!(entries[0].kind(), Some("unconfirmed"));
        assert_eq!(entries[0].pids(), vec![i64::from(spid)]);
        assert_eq!(entries[0].branch_name(), Some(format!("agentoffice/{tid}").as_str()));
        assert!(survivor.is_alive(), "unrelated survivor process must remain alive");

        let _ = worktrees.quarantine_list().remove(&quarantined_dir).await;
        exit_confirm::clear_for_test(&state);
    }
}
