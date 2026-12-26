//! Stopping workers: thread intervention (`interveneThread`), `stopAll` and the shutdown of
//! ops-lifecycle.ts.

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use serde_json::{Value, json};
use tokio::task::JoinHandle;

use super::managed::{RunCtl, TaskState, get_thread};
use super::stopping::{self, Late, Phase};
use super::worker::Runtime;
use crate::error::{ApiError, ApiResult};
use crate::server::Shared;
use crate::util;

/// `interveneThread`: pause, resume, input, abort and retry of a worker thread.
pub async fn intervene(state: &Shared, thread_id: &str, action: &str, input: Option<&str>) -> ApiResult<Value> {
    let thread = get_thread(state, thread_id).await.ok_or_else(|| ApiError::not_found(format!("Thread not found: {thread_id}"), None))?;
    let registry = state.orchestrator.registry();
    let rt = registry.runtime(thread_id);
    let current = |fallback: Value| async move {
        let mut t = get_thread(state, thread_id).await.unwrap_or(fallback);
        super::exit_confirm::overlay_thread(state, &mut t);
        t
    };
    match (action, input) {
        ("pause", _) => {
            if let Some(rt) = rt {
                rt.paused.store(true, Ordering::SeqCst);
                let (pty, id) = (state.pty.clone(), thread_id.to_string());
                let _ = tokio::task::spawn_blocking(move || pty.pause(&id)).await;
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
                let (pty, id) = (state.pty.clone(), thread_id.to_string());
                let _ = tokio::task::spawn_blocking(move || pty.resume(&id)).await;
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
        ("abort", _) => abort_task(state, thread).await,
        ("retry", _) => Err(ApiError::not_found("请重新提交方案：旧任务可能已被依赖或纳入候选，不能单独重跑", None)),
        _ => {
            let mut result = thread;
            super::exit_confirm::overlay_thread(state, &mut result);
            Ok(result)
        }
    }
}

/// Ends one member's task and nothing else of its run (the others go on; nothing of the run is merged).
/// Either the task is really ended, or the answer says why it cannot be any more.
async fn abort_task(state: &Shared, thread: Value) -> ApiResult<Value> {
    let tid = thread["id"].as_str().unwrap_or_default().to_string();
    let registry = state.orchestrator.registry();
    let run = registry.run_of_thread(&tid);
    let ctl = run.as_ref().map(|(_, ctl)| ctl.clone());
    if let Some(rt) = registry.runtime(&tid) {
        return end_running(state, &rt, ctl, thread).await;
    }
    let Some((run_ref, ctl)) = run else { return not_running(state, None, thread).await };
    // The finish keeps the lock through the whole review; the answer does not wait for that.
    let locked = tokio::select! {
        biased;
        _ = ctl.finalizes() => None,
        run = run_ref.lock() => Some(run),
    };
    let Some(mut run) = locked else { return not_running(state, Some(&ctl), thread).await };
    if let Some(rt) = registry.runtime(&tid) {
        drop(run);
        return end_running(state, &rt, Some(ctl), thread).await;
    }
    let task = run.threads.iter().find(|(_, th)| *th == tid).map(|(t, _)| t.clone());
    let Some(task) = task.filter(|t| run.states.get(t) == Some(&TaskState::Pending)) else {
        drop(run);
        return not_running(state, Some(&ctl), thread).await;
    };
    ctl.stops.end_task(&task);
    run.states.insert(task.clone(), TaskState::Failed);
    let ended = record_ended(state, Some(&ctl.run_id), &task, thread, "已由用户取消（未开始）").await;
    drop(run);
    super::dispatch::schedule(state);
    ended
}

/// The task's worker is there: it is stopped, unless it has settled its result.
async fn end_running(state: &Shared, rt: &Arc<Runtime>, ctl: Option<Arc<RunCtl>>, thread: Value) -> ApiResult<Value> {
    let noted = || {
        if let Some(ctl) = &ctl {
            ctl.stops.end_task(&rt.task_id);
        }
    };
    if !rt.end_task(noted) {
        return not_running(state, ctl.as_deref(), thread).await;
    }
    let (st, id) = (state.clone(), rt.thread_id.clone());
    tokio::spawn(async move { st.pty.stop(&id).await });
    record_ended(state, ctl.as_ref().map(|c| c.run_id.as_str()), &rt.task_id, thread, "已由指挥官手动终止").await
}

/// Stores that the user ended the task: on its thread and on its run, in one transaction.
async fn record_ended(state: &Shared, run_id: Option<&str>, task: &str, thread: Value, line: &'static str) -> ApiResult<Value> {
    let (rid, task) = (run_id.map(str::to_string), task.to_string());
    let tid = thread["id"].as_str().unwrap_or_default().to_string();
    let updated = state.db.call(move |conn| stopping::record_ended(conn, rid.as_deref(), &task, &tid, line)).await?;
    super::managed::emit_thread(state, updated.clone());
    let mut result = updated.unwrap_or(thread);
    super::exit_confirm::overlay_thread(state, &mut result);
    Ok(result)
}

/// The answer when there is nothing left to stop: a task that failed or was ended stays as it is; for any
/// other the click must not look as if it had done something.
async fn not_running(state: &Shared, ctl: Option<&RunCtl>, thread: Value) -> ApiResult<Value> {
    let tid = thread["id"].as_str().unwrap_or_default().to_string();
    let mut now = get_thread(state, &tid).await.unwrap_or(thread);
    if now["status"] == "FAILED" {
        super::exit_confirm::overlay_thread(state, &mut now);
        return Ok(now);
    }
    let sid = now["sessionId"].as_str().unwrap_or_default().to_string();
    let runs = state.db.call(move |conn| crate::repo::list_managed_runs(conn, Some(&sid))).await?;
    let run = runs.into_iter().find(|r| r["threadIds"].as_array().is_some_and(|ids| ids.iter().any(|t| *t == tid.as_str())));
    let run = run.unwrap_or(Value::Null);
    let undone = run["writeBack"]["undo"]["state"] == "undone";
    let landed = ctl.is_some_and(|c| c.stops.phase() == Phase::Landed) || run["phase"] == "PUBLISHED";
    if landed && !undone {
        return Err(ApiError::conflict(Late::of(&run).told(), Some("ALREADY_MERGED")));
    }
    let at_work = ctl.is_some_and(|c| !c.feedback.load(Ordering::SeqCst));
    let why = if at_work && now["status"] == "DONE" {
        "这个任务已经做完、交回来了，不能再单独中止。要停下整轮，请用“全部停止”。"
    } else if at_work {
        "这个任务的成员已经停下，结果正在交回，不能再单独中止。要停下整轮，请用“全部停止”。"
    } else if now["status"] == "DONE" {
        "这个任务已经做完，这一轮也结束了，没有可以中止的。"
    } else {
        "这个任务现在没有在进行，没有可以中止的。"
    };
    Err(ApiError::conflict(why, Some("TASK_NOT_STOPPABLE")))
}

/// What `stop_session` came to.
#[derive(Debug, Default)]
pub struct Halted {
    /// Whether it stopped anything.
    pub stopped: bool,
    /// What it came too late for.
    pub late: Vec<Late>,
    /// Whether the database has it already. It holds all the same, and will be stored.
    pub stored: bool,
}

impl Halted {
    /// What the user is told when something was too late to be stopped.
    pub fn told(&self) -> Option<String> {
        let others = if self.stopped { "其他还在进行的事已经停下。" } else { "" };
        self.late.first().map(|late| format!("{}{others}", late.told()))
    }
}

/// What the conversation says of a stop that found nothing it was too late for.
const STOPPED: &str = "已紧急终止当前会话全部活跃执行线程。";

/// `stopAll` for one session: cancels its planning and its unfinished runs and stops their workers. When it
/// returns, none of the runs it stopped merges or writes anything any more; the ones it came too late for
/// are named. It counts from the click and never fails for a database that is busy: what is to be stored of
/// it is put down first (`late::stop`).
pub async fn stop_session(state: &Shared, session_id: &str) -> ApiResult<Halted> {
    let registry = state.orchestrator.registry();
    let clicked = util::now_ms();
    // First, so that what was asked for before and is no run yet does not become one.
    registry.stops.stop(session_id);
    let planning = state.orchestrator.cancel_planner(session_id);
    let runs = registry.runs_of_session(session_id);
    let last = runs.last().cloned();
    let mut landing = Vec::new();
    let mut stopped = Vec::new();
    let mut landed = Vec::new();
    let mut unsure = false;
    for (_, ctl) in runs.into_iter().filter(|(_, c)| !c.feedback.load(Ordering::SeqCst)) {
        match ctl.stops.stop() {
            // A merge that is only being recorded does not begin any more.
            Phase::Stopped | Phase::Recording { .. } => stopped.push(ctl.run_id.clone()),
            Phase::Landing { .. } => landing.push(ctl.clone()),
            Phase::Landed => landed.push(ctl.clone()),
            Phase::Unsure => unsure = true,
            // It has ended by itself, without a merge.
            Phase::Over | Phase::Open => continue,
        }
        let _ = ctl.abort.send(true);
    }
    if !stopped.is_empty() {
        super::late::stop_reached(state, session_id, &stopped);
    }
    let waited = !landing.is_empty();
    let mut halted = Halted { stopped: planning || !stopped.is_empty(), late: vec![], stored: false };
    for rt in registry.runtimes().into_iter().filter(|r| r.session_id == session_id) {
        halted.stopped = true;
        rt.cancel();
        let (st, id) = (state.clone(), rt.thread_id.clone());
        tokio::spawn(async move { st.pty.stop(&id).await });
    }
    super::dispatch::schedule(state);
    for ctl in landing {
        if ctl.stops.landed().await {
            landed.push(ctl);
        } else if ctl.stops.stopped() {
            halted.stopped = true;
            stopped.push(ctl.run_id.clone());
        } else if ctl.stops.phase() == Phase::Unsure {
            unsure = true;
        }
    }
    if unsure {
        halted.late.push(Late::Unsure);
    }
    let sid = session_id.to_string();
    let read = state.db.call(move |conn| Ok((crate::repo::get_session(conn, &sid)?, crate::repo::list_managed_runs(conn, Some(&sid))?)));
    // Without an answer the stop holds as well; only what it was too late for cannot be named.
    let (session, stored) = read.await.unwrap_or_else(|error| {
        crate::logging::error("RUN", "停止时没能核对这个会话的运行", json!({ "error": error.message }));
        (None, vec![])
    });
    // Nothing was at work: the click was meant for the run that has just been merged. (While its finish
    // still holds the lock, the session does not say "completed" yet.)
    if !halted.stopped
        && landed.is_empty()
        && let Some((run, ctl)) = last.filter(|(_, c)| c.stops.phase() == Phase::Landed)
        && (session.is_some_and(|s| s["planStatus"] == "COMPLETED") || run.try_lock().is_err())
    {
        landed.push(ctl);
    }
    for run in &stored {
        let id = run["runId"].as_str().unwrap_or_default();
        if landed.iter().any(|c| c.run_id == id) {
            if run["writeBack"]["undo"]["state"] != "undone" {
                halted.late.push(Late::of(run));
            }
        } else if run["phase"] == "PUBLISHING" && registry.run(id).is_none_or(|(_, c)| c.feedback.load(Ordering::SeqCst)) {
            // The user's own click on "merge" or "write back" is being carried out.
            halted.late.push(Late::OnItsWay);
        }
    }
    let told = halted.told();
    // A run that was merged after all sets the state of its session itself.
    let idle = told.is_none() || planning;
    let said = super::store::text_message(session_id, ("system", "系统"), "SYSTEM_EVENT", &told.unwrap_or_else(|| STOPPED.into()));
    let mut message = crate::repo::message_value(said);
    message["id"] = json!(format!("{}{}", super::late::CLICK, util::uuid_prefix(10)));
    if !waited {
        // Else it comes after the result it waited for.
        message["timestamp"] = json!(clicked);
    }
    halted.stored = super::late::stop(state, session_id, vec![super::late::Click { message, idle }], stopped).await;
    Ok(halted)
}

/// `shutdown`: aborts every run and worker, then gives the workers up to two seconds to record
/// their exits. The worker lifecycles still running then are returned: the caller hands them to
/// `settle` once every terminal has stopped, before the database closes.
#[cfg(test)]
pub async fn shut_down(state: &Shared) -> Lifecycles {
    shut_down_with_budget(state, crate::shutdown::ShutdownBudget::start()).await
}

/// Remaining worker lifecycles between `shut_down_with_budget` and `settle_with_budget`.
pub struct Lifecycles(Vec<(Option<String>, JoinHandle<()>)>);

#[cfg(test)]
impl Lifecycles {
    pub fn len(&self) -> usize {
        self.0.len()
    }
}

/// Budgeted `shut_down`: skips waiting for workers already known to be `Unconfirmed`, and bounds
/// the wait by `budget.for_wait(SHUTDOWN_LIFECYCLE_WAIT)`.
pub async fn shut_down_with_budget(state: &Shared, budget: crate::shutdown::ShutdownBudget) -> Lifecycles {
    let registry = state.orchestrator.registry();
    for (_, ctl) in registry.all() {
        let _ = ctl.abort.send(true);
    }
    for rt in registry.runtimes() {
        rt.cancel();
        if !super::exit_confirm::is_unconfirmed(state, &rt.thread_id) {
            let (st, id) = (state.clone(), rt.thread_id.clone());
            tokio::spawn(async move { st.pty.stop(&id).await });
        }
    }
    let mut lifecycles = registry.take_tracked_lifecycles();
    let limit = budget.for_wait(crate::shutdown::SHUTDOWN_LIFECYCLE_WAIT);
    wait_for_tracked(state, &mut lifecycles, limit).await;
    Lifecycles(lifecycles)
}

/// How long the shutdown waits, after the terminals have stopped, for workers to record their exits.
const SETTLE: Duration = crate::shutdown::SETTLE_WAIT;

/// A worker whose process exited while the terminals were being stopped records that exit (the
/// attempt's `exitedAt`, which recovery needs before it offers a resume) before the database
/// closes. A worker whose exit is still not confirmed after `SETTLE` stays unknown, as before.
#[cfg(test)]
pub async fn settle(state: &Shared, lifecycles: Lifecycles) {
    settle_with_budget(state, lifecycles, crate::shutdown::ShutdownBudget::start()).await;
}

/// Budgeted `settle`: skips workers already known to be `Unconfirmed`, and bounds the wait by
/// `budget.for_wait(SETTLE_WAIT)`.
pub async fn settle_with_budget(state: &Shared, mut lifecycles: Lifecycles, budget: crate::shutdown::ShutdownBudget) {
    let limit = budget.for_wait(SETTLE);
    wait_for_tracked(state, &mut lifecycles.0, limit).await;
}

/// Waits up to `limit` for tracked `handles` that are not already `Unconfirmed`; keeps those still running.
async fn wait_for_tracked(state: &Shared, handles: &mut Vec<(Option<String>, JoinHandle<()>)>, limit: Duration) {
    handles.retain(|(_, h)| !h.is_finished());
    let mut waitable = Vec::new();
    let mut skipped = Vec::new();
    for (tid, handle) in std::mem::take(handles) {
        if tid.as_deref().is_some_and(|id| super::exit_confirm::is_unconfirmed(state, id)) {
            skipped.push((tid, handle));
        } else {
            waitable.push((tid, handle));
        }
    }
    if !waitable.is_empty() && !limit.is_zero() {
        let timed_out = tokio::time::timeout(limit, async {
            for (_, handle) in waitable.iter_mut() {
                let _ = handle.await;
            }
        })
        .await
        .is_err();
        record_lifecycle_wait(state, limit, waitable.len(), skipped.len(), true, timed_out);
    } else {
        record_lifecycle_wait(state, limit, waitable.len(), skipped.len(), false, false);
    }
    waitable.retain(|(_, h)| !h.is_finished());
    skipped.retain(|(_, h)| !h.is_finished());
    handles.extend(waitable);
    handles.extend(skipped);
}

#[cfg(test)]
fn record_lifecycle_wait(state: &Shared, limit: Duration, waitable: usize, skipped: usize, entered_timeout: bool, timed_out: bool) {
    super::exit_confirm::record_lifecycle_wait_for_test(state, limit, waitable, skipped, entered_timeout, timed_out);
}

#[cfg(not(test))]
#[inline(always)]
fn record_lifecycle_wait(_state: &Shared, _limit: Duration, _waitable: usize, _skipped: usize, _entered_timeout: bool, _timed_out: bool) {}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::AtomicBool;

    use super::*;

    // The shutdown's two waits, scaled down: an exit recorded after the first wait is still awaited by the second.
    #[tokio::test]
    async fn an_exit_recorded_after_the_first_wait_is_still_awaited_by_the_second() {
        let (_dir, state) = super::super::exit_confirm::test_state("control-wait-two");
        let recorded = Arc::new(AtomicBool::new(false));
        let mark = recorded.clone();
        let (exit, exited) = tokio::sync::oneshot::channel::<()>();
        let mut lifecycles = vec![(
            None,
            tokio::spawn(async move {
                let _ = exited.await;
                mark.store(true, Ordering::SeqCst);
            }),
        )];
        wait_for_tracked(&state, &mut lifecycles, Duration::from_millis(50)).await;
        assert!(!recorded.load(Ordering::SeqCst));
        assert_eq!(lifecycles.len(), 1);
        let second = wait_for_tracked(&state, &mut lifecycles, Duration::from_secs(10));
        let ((), sent) = tokio::join!(second, async { exit.send(()) });
        sent.unwrap();
        assert!(recorded.load(Ordering::SeqCst));
        assert!(lifecycles.is_empty());
        super::super::exit_confirm::clear_for_test(&state);
    }

    #[tokio::test]
    async fn a_worker_that_never_records_its_exit_is_given_up_after_the_limit() {
        let (_dir, state) = super::super::exit_confirm::test_state("control-wait-limit");
        let started = std::time::Instant::now();
        let mut lifecycles = vec![(None, tokio::spawn(std::future::pending::<()>()))];
        wait_for_tracked(&state, &mut lifecycles, Duration::from_millis(100)).await;
        assert_eq!(lifecycles.len(), 1);
        assert!(started.elapsed() < Duration::from_secs(5));
        super::super::exit_confirm::clear_for_test(&state);
    }

    // The limit is an upper bound, not a pause: once every worker has recorded its exit the wait is over. The
    // limit here is an hour, so a wait that also sleeps it out runs into the guard.
    #[tokio::test]
    async fn the_wait_ends_with_the_last_worker_not_with_the_limit() {
        let (_dir, state) = super::super::exit_confirm::test_state("control-wait-ends");
        let (exit, exited) = tokio::sync::oneshot::channel::<()>();
        let mut lifecycles = vec![(
            None,
            tokio::spawn(async move {
                let _ = exited.await;
            }),
        )];
        let wait = wait_for_tracked(&state, &mut lifecycles, Duration::from_secs(3600));
        let (ended, _) = tokio::join!(tokio::time::timeout(Duration::from_secs(10), wait), async { exit.send(()) });
        assert!(ended.is_ok(), "the wait went on after the last worker had ended");
        assert!(lifecycles.is_empty());
        super::super::exit_confirm::clear_for_test(&state);
    }

    // Ruling (4): a worker that takes more than 2 s to stop still records `exitedAt` in SQLite
    // during `settle`, before `abandon_all` and `db.close()`.
    #[tokio::test]
    async fn a_worker_stopping_longer_than_2s_records_exited_at_before_db_closes() {
        let dir = crate::util::test_dir("shutdown-over-2s");
        let opened = crate::db::open_database(&dir).unwrap();
        let db = crate::db::Db::start(opened.conn);
        let hub = Arc::new(crate::server::Hub::default());
        let state = Arc::new(crate::server::AppState {
            access: crate::access::Access::new(0, false),
            db,
            secrets: Arc::new(crate::secret::SecretBox::new(dir.join("secret.key"))),
            pty: crate::pty::PtyManager::new(crate::server::pty_events(hub.clone())),
            hub,
            installs: crate::install::Installs::default(),
            home: dir.to_path_buf(),
            data_dir: dir.to_path_buf(),
            workspace: dir.to_string_lossy().into_owned(),
            ui: None,
            cli_store: std::sync::RwLock::new(vec![]),
            first_installed_cli: "claude".into(),
            orchestrator: crate::orchestrator::Orchestrator::default(),
            quotas: crate::quota::Tracker::load(&dir),
            skills: crate::skills::Library::open(&dir),
            relays: crate::relays::Cache::default(),
            code_index: crate::code_index::Indexer::default(),
        });
        let run_id = format!("run-{}", crate::util::uuid_prefix(8));
        let attempt_id = format!("att-{}", crate::util::uuid_prefix(8));
        let initial = json!({
            "sessionId": "s1",
            "workspace": dir.to_string_lossy(),
            "phase": "RUNNING",
            "threadIds": ["t1"],
            "attempts": [{"id": attempt_id, "threadId": "t1", "taskId": "task1", "startedAt": 1000}],
        });
        {
            let (rid, snap) = (run_id.clone(), initial.clone());
            state.db.call(move |conn| crate::orchestrator::runs::save_run(conn, &rid, &snap).map(|_| ())).await.unwrap();
        }
        let registry = state.orchestrator.registry();
        let release = Arc::new(tokio::sync::Notify::new());
        let (st, rid, aid, gate) = (state.clone(), run_id.clone(), attempt_id.clone(), release.clone());
        // Simulate a worker lifecycle whose stop takes longer than `shut_down`'s 2 s wait, then
        // writes `exitedAt` once released during `settle` (deterministic via `Notify`, no timing window).
        registry.track(tokio::spawn(async move {
            gate.notified().await;
            let now = crate::util::now_ms();
            let _ = st
                .db
                .call(move |conn| {
                    if let Some(mut snap) = crate::orchestrator::runs::get_run(conn, &rid)? {
                        if let Some(list) = snap["attempts"].as_array_mut()
                            && let Some(a) = list.iter_mut().find(|a| a["id"] == aid.as_str())
                        {
                            a["exitedAt"] = json!(now);
                            a["exitCode"] = json!(0);
                        }
                        crate::orchestrator::runs::save_run(conn, &rid, &snap)?;
                    }
                    Ok(())
                })
                .await;
        }));

        // Exact `main.rs` shutdown sequence: shut_down -> pty.stop_all -> settle -> abandon_all -> check DB.
        state.orchestrator.shut_down();
        let lifecycles = shut_down(&state).await;
        assert_eq!(lifecycles.len(), 1, "worker taking >2s is handed back to caller");
        let _ = state.pty.stop_all(Duration::from_secs(3)).await;
        release.notify_one();
        settle(&state, lifecycles).await;
        crate::orchestrator::exit_confirm::abandon_all(&state).await;

        let rid = run_id.clone();
        let saved = state.db.call(move |conn| crate::orchestrator::runs::get_run(conn, &rid)).await.unwrap().unwrap();
        let att = saved["attempts"].as_array().unwrap().first().unwrap();
        assert!(att["exitedAt"].as_i64().is_some(), "exitedAt must be recorded before db.close(): {saved}");
        assert_eq!(att["exitCode"], json!(0));
        crate::orchestrator::exit_confirm::clear_for_test(&state);
    }

    #[tokio::test]
    async fn intervene_abort_without_runtime_preserves_exit_confirmation_overlay() {
        let dir = crate::util::test_dir("intervene-abort-overlay");
        let opened = crate::db::open_database(&dir).unwrap();
        let db = crate::db::Db::start(opened.conn);
        let hub = Arc::new(crate::server::Hub::default());
        let state = Arc::new(crate::server::AppState {
            access: crate::access::Access::new(0, false),
            db,
            secrets: Arc::new(crate::secret::SecretBox::new(dir.join("secret.key"))),
            pty: crate::pty::PtyManager::new(crate::server::pty_events(hub.clone())),
            hub,
            installs: crate::install::Installs::default(),
            home: dir.to_path_buf(),
            data_dir: dir.to_path_buf(),
            workspace: dir.to_string_lossy().into_owned(),
            ui: None,
            cli_store: std::sync::RwLock::new(vec![]),
            first_installed_cli: "claude".into(),
            orchestrator: crate::orchestrator::Orchestrator::default(),
            quotas: crate::quota::Tracker::load(&dir),
            skills: crate::skills::Library::open(&dir),
            relays: crate::relays::Cache::default(),
            code_index: crate::code_index::Indexer::default(),
        });
        let tid = format!("t-abort-{}", crate::util::uuid_prefix(8));
        let tid_db = tid.clone();
        let ws = dir.to_string_lossy().into_owned();
        state
            .db
            .call(move |conn| {
                let session = crate::repo::create_session(
                    conn,
                    crate::repo::NewSession {
                        title: Some("s".into()),
                        workspace_path: Some(ws),
                        supervisor_agent_id: None,
                        require_plan_approval: None,
                    },
                    &dir.to_string_lossy(),
                    "claude",
                )?;
                let sid = session["id"].as_str().unwrap().to_string();
                crate::orchestrator::runs::create_thread(
                    conn,
                    &json!({
                        "id": tid_db,
                        "sessionId": sid,
                        "agentId": "claude",
                        "agentName": "Claude",
                        "title": "t",
                        "status": "FAILED",
                    }),
                )?;
                Ok(())
            })
            .await
            .unwrap();

        let generation = crate::orchestrator::exit_confirm::register(&state, &tid, crate::worktree_quarantine::Target::default(), None);
        assert!(crate::orchestrator::exit_confirm::mark_abandoned(
            &state,
            &tid,
            crate::orchestrator::exit_confirm::AbandonTransition {
                generation,
                since_ms: 1000,
                reason: "退出未确认，工作区已隔离",
                pids: &[777],
                containment: Some(contain::common::Containment::Job),
                quarantined_path: Some("/tmp/q"),
            },
        ));

        // No runtime in registry for `tid`; `intervene("abort")` hits the early-return branch.
        let result = intervene(&state, &tid, "abort", None).await.unwrap();
        assert_eq!(result["exitConfirmation"]["state"], json!("abandoned"));
        assert_eq!(result["exitConfirmation"]["quarantinedPath"], json!("/tmp/q"));
        crate::orchestrator::exit_confirm::clear_for_test(&state);
    }

    // TS: managed-run.test.ts — shutdown returns only after a delivery read-back already under way has stopped
    #[tokio::test]
    async fn shutdown_waits_for_in_flight_delivery_readback_before_returning() {
        let (_dir, state) = super::super::exit_confirm::test_state("mt2a-shutdown-readback");
        let events = Arc::new(std::sync::Mutex::new(Vec::<&'static str>::new()));
        let recorded = events.clone();
        state.orchestrator.registry().track(tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(300)).await;
            recorded.lock().unwrap().push("read-back stopped");
        }));

        let remaining = shut_down_with_budget(&state, crate::shutdown::ShutdownBudget::start()).await;
        events.lock().unwrap().push("shutdown returned");

        assert_eq!(remaining.len(), 0);
        assert_eq!(*events.lock().unwrap(), vec!["read-back stopped", "shutdown returned"]);
        super::super::exit_confirm::clear_for_test(&state);
    }
}
