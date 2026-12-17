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
use super::managed::{RunRef, emit, get_thread, persist_logged, update_thread};
use super::receipt::{Exit, ReceiptInput, cli_args, prompt, receipt};
use super::text::{js_len, js_tail};
use crate::pty::PtySpec;
use crate::server::Shared;
use crate::worktree::Worktrees;
use crate::{repo, util};

/// The log a thread keeps in memory while it runs (the TypeScript kernel keeps 40 000 characters
/// and persists the last 16 000).
const LOG_CHARS: usize = 40_000;
/// `STOP_CONFIRM_MS`: how long a stopped CLI may take to report its exit.
const STOP_CONFIRM: Duration = Duration::from_millis(1_500 + 5_000);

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
    fn append(&self, state: &Shared, data: &str) {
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
async fn execute(state: &Shared, rt: &Arc<Runtime>, job: &Job, thread: &Value, dir: &str, timeout_s: i64) -> Exit {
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
        return Exit { code: Some(1), timed_out: false, started: false };
    };
    let policy = state.db.call(|c| super::store::read_policy(c)).await.unwrap_or(Value::Null);
    let id = s(agent, "id");
    let revision = false;
    let text = prompt(thread, &job.task, job.level, policy["workerDispatchPreface"].as_str().unwrap_or_default(), revision);
    let model = job.route["modelId"]
        .as_str()
        .filter(|m| job.route["targetKind"] == "cli" && *m != "default-model" && Some(*m) != agent["modelId"].as_str())
        .map(str::to_string);
    let (args, mut env) = cli_args(id, &text, dir, job.level, model.as_deref());
    let level = job.level;
    let preview = match id {
        "claude" => format!("--effort {}{}", level.as_str(), model.as_ref().map(|m| format!(" --model {m}")).unwrap_or_default()),
        "codex" => {
            format!("-c model_reasoning_effort={}{}", level.as_str(), model.as_ref().map(|m| format!(" -m {m}")).unwrap_or_default())
        }
        _ => model.as_ref().map(|m| format!("-m {m}")).unwrap_or_default(),
    };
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
        return Exit { code: Some(1), timed_out: false, started: false };
    }
    env.push(("AGENT_OFFICE_ROLE".into(), Some("worker".into())));
    let mut spec = PtySpec::new(&rt.thread_id, &rt.session_id, exe, args, dir);
    spec.env = env;
    let watched = match state.pty.create_watched(spec) {
        Ok((_, watched)) => watched,
        Err(e) => {
            rt.append(state, &format!("\r\n\x1b[31m[执行异常]\x1b[0m {e}\r\n"));
            return Exit { code: Some(1), timed_out: false, started: false };
        }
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
            if let Some(t) = get_thread(state, &rt.thread_id).await
                && t["status"] == "RUNNING"
                && t["progress"].as_i64().unwrap_or(0) < 82
            {
                update_thread(state, &rt.thread_id, json!({"progress": (t["progress"].as_i64().unwrap_or(0) + 3).min(82)})).await;
            }
        }
    };
    let waited = watched.wait();
    let mut timed_out = false;
    let outcome = tokio::select! {
        out = waited => Some(out),
        _ = limit => {
            timed_out = true;
            rt.append(state, &format!("\r\n\x1b[33m[超时保护]\x1b[0m 子 CLI 执行超过 {timeout_s} 秒，安全收尾当前输出。\r\n"));
            None
        }
        _ = abort.wait_for(|a| *a) => None,
        _ = ticker => None,
    };
    let outcome = match outcome {
        Some(o) => Some(o),
        None => {
            let stopping = state.pty.stop(&rt.thread_id);
            let _ = tokio::time::timeout(STOP_CONFIRM, stopping).await;
            tokio::time::timeout(Duration::from_millis(500), watched.wait()).await.ok()
        }
    };
    let (code, output) = match outcome {
        Some((exit, output)) => (Some(exit.code.map(i64::from).unwrap_or(1)), output),
        None => (None, String::new()),
    };
    {
        let mut log = rt.log.lock().unwrap_or_else(|p| p.into_inner());
        let (head, tail) = split_marker(&log);
        *log = js_tail(&format!("{head}{output}{tail}"), LOG_CHARS).to_string();
    }
    let shown = code.map(|c| c.to_string()).unwrap_or_else(|| "null".into());
    rt.append(state, &format!("\r\n\x1b[90m[进程退出 code={shown}]\x1b[0m\r\n"));
    Exit { code, timed_out, started: true }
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
        match attempt(state, &run_ref, &rt, &job, &attempt_thread).await {
            Ok(Some(retry)) => attempt_thread = retry,
            Ok(None) => break,
            Err(message) => {
                rt.append(state, &format!("\r\n\x1b[31m[执行异常]\x1b[0m {message}\r\n"));
                update_thread(state, &tid, json!({"status": "FAILED", "latestLine": message, "logSnapshot": rt.log()})).await;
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
    super::finish::recompute_completion(state, s(&thread, "sessionId")).await;
    let supervisor = run_ref.lock().await.supervisor_id.clone();
    super::plans::agents_updated(state, &supervisor).await;
}

/// One attempt; `Ok(Some(thread))` asks for another (`NEEDS_REWORK`).
async fn attempt(state: &Shared, run_ref: &RunRef, rt: &Arc<Runtime>, job: &Job, thread: &Value) -> Result<Option<Value>, String> {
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
        let call = json!({"id": attempt_id, "role": "worker", "attempt": attempt_no, "task": task_id, "channel": s(&job.agent, "kind"),
            "model": model, "source": "unknown", "status": "pending"});
        let calls = run.evidence.entry("calls").or_insert_with(|| json!([]));
        if let Some(list) = calls.as_array_mut() {
            list.push(call);
        }
        persist_logged(state, &run, "RUNNING").await;
    }
    let started_at = util::now_ms();
    let timeout_s =
        state.db.call(|c| super::store::read_policy(c)).await.ok().and_then(|p| p["workerTimeoutSeconds"].as_i64()).unwrap_or(600).max(0);
    let exit = execute(state, rt, job, thread, &dir, timeout_s).await;
    let aborted = rt.aborted_by_user.load(Ordering::SeqCst);
    // onClosed: the attempt's exit is recorded even while the kernel shuts down.
    {
        let mut run = run_ref.lock().await;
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
            c["status"] = json!(if aborted {
                "interrupted"
            } else if exit.code == Some(0) {
                "completed"
            } else {
                "failed"
            });
        }
        if !feedback && !finalizing {
            persist_logged(state, &run, "RUNNING").await;
        }
    }
    if state.orchestrator.shutting_down() {
        return Ok(None);
    }
    update_thread(
        state,
        tid,
        json!({"status": "REVIEWING", "progress": 88, "latestLine": "正在抓取 Diff 并进行质量验收...", "logSnapshot": rt.log()}),
    )
    .await;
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
    };
    let mut rec = receipt(input, &worktrees).await;
    if state.orchestrator.shutting_down() {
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
        let summary = rec["summary"].clone();
        let retry = update_thread(
            state,
            tid,
            json!({"attempt": attempt_no + 1, "status": "REWORKING", "progress": 20, "logSnapshot": "", "receipt": rec, "reworkReason": summary, "latestLine": summary}),
        )
        .await;
        worktrees.cleanup(&ctx).await;
        *rt.log.lock().unwrap_or_else(|p| p.into_inner()) = String::new();
        return Ok(Some(retry.unwrap_or(current)));
    }
    if status == "PASSED" && !aborted {
        let scope: Option<Vec<String>> =
            job.task["writeScope"].as_array().map(|w| w.iter().filter_map(Value::as_str).map(str::to_string).collect());
        let staged = integration.stage(&ctx, &job.base, scope.as_deref()).await.map_err(|e| e.to_string())?;
        {
            let mut run = run_ref.lock().await;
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
        worktrees.cleanup(&ctx).await;
    } else {
        rec["status"] = json!("FAILED");
    }
    let done = rec["status"] == "PASSED";
    let final_thread = update_thread(
        state,
        tid,
        json!({"status": if done { "DONE" } else { "FAILED" }, "progress": if done { 100 } else { current["progress"].as_i64().unwrap_or(0) },
               "latestLine": rec["summary"], "logSnapshot": rt.log(), "receipt": rec}),
    )
    .await;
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

/// `interveneThread`: pause, resume, input, abort and retry of a worker thread.
pub async fn intervene(state: &Shared, thread_id: &str, action: &str, input: Option<&str>) -> Result<Value, String> {
    let thread = get_thread(state, thread_id).await.ok_or_else(|| format!("Thread not found: {thread_id}"))?;
    let registry = state.orchestrator.registry();
    let rt = registry.runtime(thread_id);
    let current = |fallback: Value| async move { get_thread(state, thread_id).await.unwrap_or(fallback) };
    match (action, input) {
        ("pause", _) => {
            if let Some(rt) = rt {
                rt.paused.store(true, Ordering::SeqCst);
                state.pty.pause(thread_id);
                rt.append(state, "\r\n[指挥官干预] 线程已暂停\r\n");
            }
            Ok(current(thread).await)
        }
        ("resume", _) => {
            if rt.is_none() && thread["status"] == "PENDING" {
                super::dispatch::schedule(state);
            }
            if let Some(rt) = rt {
                rt.paused.store(false, Ordering::SeqCst);
                state.pty.resume(thread_id);
                rt.append(state, "\r\n[指挥官干预] 线程已恢复运行\r\n");
            }
            Ok(current(thread).await)
        }
        ("input", Some(text)) => {
            match &rt {
                Some(rt) => rt.append(state, &format!("\r\n[指挥官纠偏输入] {text}\r\n")),
                None => state.hub.broadcast(&json!({"type": "PTY_DATA", "threadId": thread_id, "sessionId": thread["sessionId"], "data": format!("\r\n[指挥官纠偏输入] {text}\r\n"), "timestamp": util::now_ms()})),
            }
            state.pty.write(thread_id, &format!("{text}\n"));
            Ok(current(thread).await)
        }
        ("abort", _) => {
            let run = registry.run_of_thread(thread_id);
            if let Some((run_ref, ctl)) = &run {
                let mut run = run_ref.lock().await;
                let queued = run.threads.iter().find(|(_, th)| th == thread_id).map(|(t, _)| t.clone());
                let pending = queued.as_ref().is_some_and(|q| run.states.get(q) == Some(&super::managed::TaskState::Pending));
                if rt.is_some() || pending {
                    mark_cancelled(state, &ctl.run_id).await;
                }
                if pending && let Some(q) = queued {
                    super::managed::end_unstarted(state, &mut run, &q, "已由用户取消（未开始）").await;
                    drop(run);
                    super::dispatch::schedule(state);
                    return Ok(current(thread).await);
                }
            }
            let Some(rt) = rt else { return Ok(thread) };
            rt.cancel();
            let (st, id) = (state.clone(), thread_id.to_string());
            tokio::spawn(async move { st.pty.stop(&id).await });
            let updated = update_thread(
                state,
                thread_id,
                json!({"status": "FAILED", "latestLine": "已由指挥官手动终止", "reworkReason": "用户手动终止"}),
            )
            .await;
            Ok(updated.unwrap_or(thread))
        }
        ("retry", _) => Err("请重新提交方案：旧任务可能已被依赖或纳入候选，不能单独重跑".into()),
        _ => Ok(thread),
    }
}

/// Records `cancelled` on the stored run (the snapshot merge never takes it back).
async fn mark_cancelled(state: &Shared, run_id: &str) {
    let rid = run_id.to_string();
    let _ = state
        .db
        .call(move |conn| {
            if let Some(mut snap) = super::runs::get_run(conn, &rid)? {
                snap["cancelled"] = json!(true);
                super::runs::save_run(conn, &rid, &snap)?;
            }
            Ok(())
        })
        .await;
}

/// `stopAll` for one session: cancels its unfinished runs and stops their workers.
pub async fn stop_session(state: &Shared, session_id: &str) {
    let registry = state.orchestrator.registry();
    for (run_ref, ctl) in registry.runs_of_session(session_id) {
        if ctl.feedback.load(Ordering::SeqCst) {
            continue;
        }
        mark_cancelled(state, &ctl.run_id).await;
        let _ = ctl.abort.send(true);
        // The finish may hold the lock while it reviews; the abort reaches it without the lock.
        if let Ok(mut run) = run_ref.try_lock() {
            run.cancelled = true;
        }
    }
    super::dispatch::schedule(state);
    for rt in registry.runtimes().into_iter().filter(|r| r.session_id == session_id) {
        rt.cancel();
        let (st, id) = (state.clone(), rt.thread_id.clone());
        tokio::spawn(async move { st.pty.stop(&id).await });
    }
}

/// `shutdown`: aborts every run and worker, then gives the workers up to two seconds to record
/// their exits. A worker that has not exited by then stays unknown, and recovery handles it.
pub async fn shut_down(state: &Shared) {
    let registry = state.orchestrator.registry();
    for (_, ctl) in registry.all() {
        let _ = ctl.abort.send(true);
    }
    for rt in registry.runtimes() {
        rt.cancel();
        let (st, id) = (state.clone(), rt.thread_id.clone());
        tokio::spawn(async move { st.pty.stop(&id).await });
    }
    let lifecycles = registry.take_lifecycles();
    if !lifecycles.is_empty() {
        let _ = tokio::time::timeout(Duration::from_secs(2), async {
            for handle in lifecycles {
                let _ = handle.await;
            }
        })
        .await;
    }
}
