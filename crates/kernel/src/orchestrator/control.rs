//! Stopping workers: thread intervention (`interveneThread`), `stopAll` and the shutdown of
//! ops-lifecycle.ts.

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use serde_json::{Value, json};
use tokio::task::JoinHandle;

use super::Standing;
use super::managed::{RunCtl, TaskState, emit_thread, get_thread};
use super::stopping::{self, Late, Phase};
use super::worker::Runtime;
use crate::error::{ApiError, ApiResult};
use crate::pty::{self, Meant, Typed};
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
            halt_member(state, &thread, rt.as_deref(), true).await?;
            Ok(current(thread).await)
        }
        ("resume", _) => {
            // A task that waits (for its member, say): look again whether it can start now.
            if rt.is_none() && thread["status"] == "PENDING" && registry.run_of_thread(thread_id).is_some() {
                super::dispatch::schedule(state);
            } else {
                halt_member(state, &thread, rt.as_deref(), false).await?;
            }
            Ok(current(thread).await)
        }
        ("input", Some(text)) => {
            let line = super::say::Line { text, id: None, run: None, received: tokio::time::Instant::now() };
            Ok(super::say::say(state, thread_id, line).await?.thread)
        }
        ("input", None) => Err(ApiError::bad_request("缺少要对成员说的内容 input", "INVALID_INTERVENE")),
        ("abort", _) => abort_task(state, thread).await,
        ("retry", _) => Err(ApiError::not_found("请重新提交方案：旧任务可能已被依赖或纳入候选，不能单独重跑", None)),
        _ => Err(ApiError::bad_request(format!("没有这种干预动作：{action}"), "INVALID_INTERVENE")),
    }
}

fn not_at_work(why: &str) -> ApiError {
    ApiError::conflict(why, Some("THREAD_NOT_RUNNING"))
}

/// Told in the terminal. Not that no file changes any more: what the member had handed to the system before may still end
/// (platforms.md 16), and nothing tells for certain that there is no such thing.
const PAUSED_LINE: &str = "线程已暂停：它不会再开始新的操作，暂停前已经交给系统的文件改动可能还会落完（暂停期间不计运行时限）";

/// Pauses or resumes a member. `Ok` means that its processes are stopped (or run) now; the line in the
/// terminal and the event that says so come after that. What could not be done is an error, and then the
/// member is as it was, or, where that is the answer, partly paused (told in the same ways).
async fn halt_member(state: &Shared, thread: &Value, rt: Option<&Runtime>, pause: bool) -> ApiResult<()> {
    let Some(rt) = rt.filter(|rt| !rt.aborted_by_user.load(Ordering::SeqCst)) else {
        let waiting = matches!(thread["status"].as_str(), Some("PENDING" | "DISPATCHING"));
        return Err(not_at_work(if waiting { "成员还没有开始这个任务" } else { "成员已经结束，或正在结束" }));
    };
    let was_partly = state.pty.partly_paused(&rt.thread_id).is_some();
    let (pty, id) = (state.pty.clone(), rt.thread_id.clone());
    let halted = tokio::task::spawn_blocking(move || if pause { pty.pause(&id) } else { pty.resume(&id) }).await;
    match halted.map_err(|e| ApiError::internal(format!("pausing a member: {e}")))? {
        pty::Halted::Done => {
            let line = if pause { PAUSED_LINE } else { "线程已恢复运行" };
            rt.append(state, &format!("\r\n[指挥官干预] {line}\r\n"));
            emit_thread(state, get_thread(state, &rt.thread_id).await);
            state.orchestrator.set_paused(thread["agentId"].as_str().unwrap_or_default(), pause.then_some(Standing::Whole));
            let _ = state.announce_agents_of(&rt.session_id).await;
            Ok(())
        }
        pty::Halted::Already => Ok(()),
        pty::Halted::Ended => Err(not_at_work("成员已经结束，或正在结束")),
        // Not paused, so running is what it does already.
        pty::Halted::NoTerminal if !pause => Ok(()),
        pty::Halted::NoTerminal => {
            Err(ApiError::conflict("成员现在没有能暂停的进程（还没启动、正在收尾，或者用的是 API 模型）", Some("THREAD_NOT_PAUSABLE")))
        }
        // Neither paused nor running: told as it is, to everybody, and to whoever asked as not done.
        pty::Halted::Partly(partly) => {
            let what = if pause { "线程没有暂停成" } else { "线程只恢复了一部分" };
            rt.append(state, &format!("\r\n[指挥官干预] {what}，可能有进程还停着：{}\r\n", partly.why));
            emit_thread(state, get_thread(state, &rt.thread_id).await);
            let standing = Standing::Part(partly.told());
            state.orchestrator.set_paused(thread["agentId"].as_str().unwrap_or_default(), Some(standing));
            let _ = state.announce_agents_of(&rt.session_id).await;
            Err(ApiError::conflict(partly.why, Some("THREAD_PARTLY_PAUSED")))
        }
        pty::Halted::Failed(why) if pause => {
            if was_partly {
                // Taken back whole: now all of it runs.
                emit_thread(state, get_thread(state, &rt.thread_id).await);
                state.orchestrator.set_paused(thread["agentId"].as_str().unwrap_or_default(), None);
                let _ = state.announce_agents_of(&rt.session_id).await;
            }
            Err(ApiError::conflict(why, Some("THREAD_NOT_PAUSABLE")))
        }
        pty::Halted::Failed(why) => Err(ApiError::conflict(why, Some("THREAD_NOT_RESUMED"))),
    }
}

/// Types what the user says into the member's terminal. `Ok` means the member's process has it, not that it was
/// read or followed. The line that shows it in the terminal comes after the write, so that a line nobody got
/// is never shown as said. `in_time` is asked when the write is about to begin. The answer is given with the
/// name of the run that is there, if there is one.
pub(super) async fn type_to_member(
    state: &Shared,
    thread: &Value,
    rt: Option<&Runtime>,
    meant: Meant,
    text: &str,
    in_time: impl Fn() -> bool + Send + 'static,
) -> (ApiResult<()>, Option<String>) {
    let ended = || Err(ApiError::conflict("成员已经结束，这条没有送到", Some("THREAD_ENDED")));
    let nobody = |why: &str| Err(ApiError::conflict(why, Some("THREAD_NOT_RECEIVING")));
    let Some(rt) = rt else {
        let waiting = matches!(thread["status"].as_str(), Some("PENDING" | "DISPATCHING"));
        return (if waiting { nobody("成员还没有开始这个任务") } else { ended() }, None);
    };
    if rt.aborted_by_user.load(Ordering::SeqCst) {
        return (ended(), None);
    }
    let (pty, id, line) = (state.pty.clone(), rt.thread_id.clone(), text.to_string());
    // On a blocking thread: a process that reads nothing can hold the write up.
    let typed = tokio::task::spawn_blocking(move || pty.type_line_for(&id, &meant, &line, &in_time)).await;
    let (typed, run) = match typed {
        Ok(typed) => typed,
        Err(e) => return (Err(ApiError::internal(format!("typing for a member: {e}"))), None),
    };
    let told = match typed {
        Typed::HandedOver => {
            // A paused member has it waiting in its terminal.
            let later = match state.pty.partly_paused(&rt.thread_id) {
                Some(_) => "·成员可能有一部分还停着，不一定会马上读到",
                None if state.pty.is_paused(&rt.thread_id) => "·成员暂停着，恢复后才会读到",
                None => "",
            };
            rt.append(state, &format!("\r\n[指挥官纠偏输入{later}] {text}\r\n"));
            Ok(())
        }
        Typed::LeftMeanwhile => {
            rt.append(state, &format!("\r\n[指挥官纠偏输入·未确认送到] {text}\r\n[成员随即结束了，不确定有没有读到上面这条]\r\n"));
            Err(super::say::unconfirmed())
        }
        Typed::Ended => ended(),
        Typed::TooLate => Err(super::say::too_late()),
        Typed::OtherRun => Err(super::say::other_run(run.as_deref())),
        Typed::InputClosed => nobody("成员的输入通道已经关闭"),
        Typed::NoTerminal => nobody("成员现在没有能输入的进程（还没启动、正在收尾，或者用的是 API 模型）"),
    };
    (told, run)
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
    if ctl.is_some_and(|c| c.stops.phase() == Phase::Unsure) {
        return Err(ApiError::conflict(Late::Unsure.told(), Some("ALREADY_MERGED")));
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

/// Serializes the synchronous in-memory claim step of `stop_session` so concurrent clicks
/// cannot both claim the same run or worker. Held with no `.await` and no disk I/O inside.
struct StopClaim {
    lock: std::sync::Mutex<()>,
    #[cfg(test)]
    held: std::sync::atomic::AtomicBool,
}

impl StopClaim {
    const fn new() -> Self {
        Self {
            lock: std::sync::Mutex::new(()),
            #[cfg(test)]
            held: std::sync::atomic::AtomicBool::new(false),
        }
    }

    fn lock(&self) -> StopClaimGuard<'_> {
        let guard = self.lock.lock().unwrap_or_else(|p| p.into_inner());
        #[cfg(test)]
        self.held.store(true, Ordering::SeqCst);
        StopClaimGuard {
            _guard: guard,
            #[cfg(test)]
            held: &self.held,
        }
    }

    #[cfg(test)]
    fn is_locked(&self) -> bool {
        self.held.load(Ordering::SeqCst)
    }
}

struct StopClaimGuard<'a> {
    _guard: std::sync::MutexGuard<'a, ()>,
    #[cfg(test)]
    held: &'a std::sync::atomic::AtomicBool,
}

#[cfg(test)]
impl Drop for StopClaimGuard<'_> {
    fn drop(&mut self) {
        self.held.store(false, Ordering::SeqCst);
    }
}

static STOP_CLAIM: StopClaim = StopClaim::new();

/// `stopAll` for one session: cancels its planning and its unfinished runs and stops their workers. When it
/// returns, none of the runs it stopped merges or writes anything any more; the ones it came too late for
/// are named. It counts from the click and never fails for a database that is busy: what is to be stored of
/// it is put down first (`late::stop`).
pub async fn stop_session(state: &Shared, session_id: &str) -> ApiResult<Halted> {
    let registry = state.orchestrator.registry();
    let clicked = util::now_ms();
    before_stop_claim_for_test(session_id).await;
    let (mut planning, last, landing, mut stopped, mut landed, mut unsure, worker_stopped) = {
        let _claim = STOP_CLAIM.lock();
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
            let before = ctl.stops.phase();
            between_phase_and_stop_for_test(session_id);
            let claimed = matches!(before, Phase::Open | Phase::Recording { wanted: false } | Phase::Landing { wanted: false });
            match ctl.stops.stop() {
                // A merge that is only being recorded does not begin any more.
                Phase::Stopped | Phase::Recording { .. } => {
                    if claimed {
                        stopped.push(ctl.run_id.clone());
                    }
                }
                Phase::Landing { .. } => landing.push((ctl.clone(), claimed)),
                Phase::Landed => landed.push(ctl.clone()),
                Phase::Unsure => unsure = true,
                // It has ended by itself, without a merge.
                Phase::Over | Phase::Open => continue,
            }
            let _ = ctl.abort.send(true);
        }
        let mut worker_stopped = false;
        for rt in registry.runtimes().into_iter().filter(|r| r.session_id == session_id) {
            if !rt.aborted_by_user.swap(true, Ordering::SeqCst) {
                worker_stopped = true;
            }
            rt.cancel();
            let (st, id) = (state.clone(), rt.thread_id.clone());
            tokio::spawn(async move { st.pty.stop(&id).await });
        }
        (planning, last, landing, stopped, landed, unsure, worker_stopped)
    };
    // Claim waiting late-plan files outside `STOP_CLAIM`: directory scan is lock-free and each
    // candidate is atomically flipped `stopped: false -> true` on disk under `late::FILES`.
    if super::late::claim_waiting_plans(&state.data_dir, session_id) {
        planning = true;
    }
    if !stopped.is_empty() {
        super::late::stop_reached(state, session_id, &stopped);
    }
    let waited = !landing.is_empty();
    let mut halted = Halted { stopped: planning || !stopped.is_empty() || worker_stopped, late: vec![], stored: false };
    super::dispatch::schedule(state);
    for (ctl, claimed) in landing {
        if ctl.stops.landed().await {
            landed.push(ctl);
        } else if ctl.stops.stopped() {
            if claimed {
                halted.stopped = true;
                stopped.push(ctl.run_id.clone());
            }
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
        && (session.as_ref().is_some_and(|s| s["planStatus"] == "COMPLETED") || run.try_lock().is_err())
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
    if !halted.stopped && told.is_none() {
        let read_failed = session.is_none();
        let stale_working = session.as_ref().is_some_and(|s| super::late::is_working_status(s["planStatus"].as_str().unwrap_or_default()));
        let has_db_work = stored.iter().any(|run| super::late::at_work(run) && !super::runs::truthy(&run["cancelled"]));
        if (!read_failed && (!stale_working || has_db_work)) || super::late::has_pending_idle_stop(&state.data_dir, session_id) {
            halted.stored = true;
            return Ok(halted);
        }
        halted.stored = super::late::stop(state, session_id, vec![super::late::Click::silent_idle(session_id, clicked)], stopped).await;
        return Ok(halted);
    }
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
type StopRaceBarriers = (Arc<tokio::sync::Barrier>, Arc<std::sync::Barrier>);

#[cfg(test)]
static STOP_RACE_SEAM: std::sync::LazyLock<std::sync::Mutex<std::collections::HashMap<String, StopRaceBarriers>>> =
    std::sync::LazyLock::new(|| std::sync::Mutex::new(std::collections::HashMap::new()));

#[cfg(test)]
struct StopRaceSeamGuard(String);

#[cfg(test)]
impl Drop for StopRaceSeamGuard {
    fn drop(&mut self) {
        STOP_RACE_SEAM.lock().unwrap_or_else(|p| p.into_inner()).remove(&self.0);
    }
}

#[cfg(test)]
fn install_stop_race_seam(session_id: &str) -> StopRaceSeamGuard {
    let start = Arc::new(tokio::sync::Barrier::new(2));
    let handoff = Arc::new(std::sync::Barrier::new(2));
    STOP_RACE_SEAM.lock().unwrap_or_else(|p| p.into_inner()).insert(session_id.to_string(), (start, handoff));
    StopRaceSeamGuard(session_id.to_string())
}

#[cfg(test)]
async fn before_stop_claim_for_test(session_id: &str) {
    let start = STOP_RACE_SEAM.lock().unwrap_or_else(|p| p.into_inner()).get(session_id).map(|(s, _)| s.clone());
    if let Some(barrier) = start {
        barrier.wait().await;
    }
}

#[cfg(not(test))]
#[inline(always)]
async fn before_stop_claim_for_test(_session_id: &str) {}

#[cfg(test)]
fn between_phase_and_stop_for_test(session_id: &str) {
    // Under `STOP_CLAIM`, the second click waits outside the lock and cannot reach this seam.
    // Without `STOP_CLAIM`, both clicks deterministically meet at `handoff` after reading
    // `Phase::Open` and before calling `ctl.stops.stop()`, failing every round.
    if STOP_CLAIM.is_locked() {
        return;
    }
    let handoff = STOP_RACE_SEAM.lock().unwrap_or_else(|p| p.into_inner()).get(session_id).map(|(_, h)| h.clone());
    if let Some(handoff) = handoff {
        tokio::task::block_in_place(|| handoff.wait());
    }
}

#[cfg(not(test))]
#[inline(always)]
fn between_phase_and_stop_for_test(_session_id: &str) {}

#[cfg(test)]
pub(crate) fn insert_open_run_for_test(state: &Shared, sid: &str, run_id: &str) -> Arc<RunCtl> {
    let (abort_tx, abort_rx) = tokio::sync::watch::channel(false);
    let run = Arc::new(tokio::sync::Mutex::new(super::managed::Run {
        run_id: run_id.into(),
        session_id: sid.into(),
        user_goal: "goal".into(),
        thread_ids: vec![],
        feedback_emitted: false,
        workspace: state.workspace.clone(),
        workspace_key: state.workspace.clone(),
        policy: json!({}),
        supervisor_id: "claude".into(),
        tasks: vec![],
        threads: vec![],
        states: std::collections::HashMap::new(),
        commits: std::collections::HashMap::new(),
        locks: serde_json::Map::new(),
        levels: std::collections::HashMap::new(),
        cancelled: false,
        finalizing: false,
        evidence: serde_json::Map::new(),
        integration: None,
        allow_auto_publish: false,
        abort: abort_rx,
        candidate_sha: String::new(),
        disable_prerequisites: false,
        stops: Arc::default(),
        not_begun: None,
        unstarted: vec![],
    }));
    state.orchestrator.registry().insert(run, |o| RunCtl::new(run_id, sid, abort_tx, o)).unwrap()
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::AtomicBool;

    use super::super::member_fixture_tests::{node, stored_thread, working};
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

    /// Everything the terminal was sent that is the kernel's own word about the line.
    fn shown(events: &mut tokio::sync::mpsc::UnboundedReceiver<Value>) -> String {
        std::iter::from_fn(|| events.try_recv().ok())
            .filter(|e| e["type"] == "PTY_DATA")
            .filter_map(|e| e["data"].as_str().filter(|d| d.contains("指挥官")).map(str::to_string))
            .collect()
    }

    async fn type_it(state: &Shared, tid: &str) -> Result<Value, (u16, Option<&'static str>, String)> {
        intervene(state, tid, "input", Some("换一种写法")).await.map_err(|e| (e.status.as_u16(), e.code, e.message))
    }

    const STAYS: &str = "console.log('ready');process.stdin.resume();setInterval(()=>{},1000)";

    #[tokio::test]
    async fn what_nobody_can_receive_is_refused_and_not_shown_as_said() {
        let (_dir, state) = super::super::exit_confirm::test_state("control-input-nobody");
        // No worker: over (also a status left behind by a kernel that was killed), or not started.
        for (status, code) in [
            ("FAILED", "THREAD_ENDED"),
            ("DONE", "THREAD_ENDED"),
            ("RUNNING", "THREAD_ENDED"),
            ("PENDING", "THREAD_NOT_RECEIVING"),
            ("DISPATCHING", "THREAD_NOT_RECEIVING"),
        ] {
            let (tid, mut events) = stored_thread(&state, "none", status).await;
            let (http, got, _) = type_it(&state, &tid).await.unwrap_err();
            assert_eq!((http, got), (409, Some(code)), "{status}");
            assert_eq!(shown(&mut events), "", "{status}");
        }
        // A worker without a terminal: getting ready, finishing, or an API model.
        let (tid, mut events) = stored_thread(&state, "no-terminal", "RUNNING").await;
        let rt = working(&state, &tid);
        assert_eq!(type_it(&state, &tid).await.unwrap_err().1, Some("THREAD_NOT_RECEIVING"));
        // One that was told to stop.
        rt.cancel();
        assert_eq!(type_it(&state, &tid).await.unwrap_err().1, Some("THREAD_ENDED"));
        assert_eq!(shown(&mut events), "");
        // Nothing to say is a malformed request, not a success.
        let empty = intervene(&state, &tid, "input", None).await.unwrap_err();
        assert_eq!((empty.status.as_u16(), empty.code), (400, Some("INVALID_INTERVENE")));
        super::super::exit_confirm::clear_for_test(&state);
    }

    #[tokio::test]
    async fn a_line_is_shown_as_said_once_the_running_process_has_it() {
        let (_dir, state) = super::super::exit_confirm::test_state("control-input-ok");
        let (tid, mut events) = stored_thread(&state, "ok", "RUNNING").await;
        working(&state, &tid);
        state.pty.create(node(&tid, STAYS)).unwrap();
        let thread = type_it(&state, &tid).await.unwrap();
        assert_eq!(thread["id"], tid.as_str());
        assert_eq!(shown(&mut events), "\r\n[指挥官纠偏输入] 换一种写法\r\n");
        state.pty.abandon_all(Duration::from_secs(10)).await;
        super::super::exit_confirm::clear_for_test(&state);
    }

    // The terminal is still there while the exit is confirmed; its process is not.
    #[tokio::test]
    async fn a_line_for_a_process_that_has_exited_is_refused_while_its_exit_is_confirmed() {
        let hooks = crate::pty::TestHooks {
            check: Some(Arc::new(|_| crate::containment::Check { confirmed: false, pids: vec![1] })),
            ..Default::default()
        };
        let make = |events| crate::pty::PtyManager::with_test_tuning(events, crate::pty::ConfirmTiming::DEFAULT, hooks);
        let (_dir, state) = super::super::exit_confirm::test_state_with_pty("control-input-exited", make);
        let (tid, mut events) = stored_thread(&state, "exited", "RUNNING").await;
        working(&state, &tid);
        let (_, watched) = state.pty.create_watched(node(&tid, "process.exit(1)")).unwrap();
        watched.leader_exited().await.expect("the process exits");
        assert!(state.pty.has(&tid));
        let (http, code, message) = type_it(&state, &tid).await.unwrap_err();
        assert_eq!((http, code), (409, Some("THREAD_ENDED")), "{message}");
        assert_eq!(shown(&mut events), "");
        state.pty.abandon_all(Duration::from_secs(10)).await;
        super::super::exit_confirm::clear_for_test(&state);
    }

    // It exits between the write and the answer: neither "it has it" nor "it does not" would be true.
    #[tokio::test]
    async fn a_line_for_a_process_that_exits_meanwhile_is_shown_and_answered_as_uncertain() {
        let leaving: Arc<std::sync::OnceLock<crate::pty::PtyManager>> = Arc::default();
        let (handle, name) = (leaving.clone(), Arc::new(std::sync::OnceLock::<String>::new()));
        let id = name.clone();
        let after_typing: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
            let (pty, tid) = (handle.get().unwrap(), id.get().unwrap());
            for _ in 0..2000 {
                if pty.leader_left_for_test(tid) {
                    return;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            panic!("the process did not exit");
        });
        let hooks = crate::pty::TestHooks { after_typing: Some(after_typing), ..Default::default() };
        let make = |events| crate::pty::PtyManager::with_test_tuning(events, crate::pty::ConfirmTiming::DEFAULT, hooks);
        let (_dir, state) = super::super::exit_confirm::test_state_with_pty("control-input-race", make);
        let (tid, mut events) = stored_thread(&state, "race", "RUNNING").await;
        working(&state, &tid);
        let _ = (leaving.set(state.pty.clone()), name.set(tid.clone()));
        state.pty.create(node(&tid, "process.stdin.on('data',()=>process.exit(0));setInterval(()=>{},1000)")).unwrap();
        let (http, code, _) = type_it(&state, &tid).await.unwrap_err();
        assert_eq!((http, code), (409, Some("THREAD_INPUT_UNCONFIRMED")));
        let shown = shown(&mut events);
        assert!(shown.contains("未确认送到] 换一种写法") && shown.contains("不确定有没有读到"), "{shown}");
        assert!(!shown.contains("[指挥官纠偏输入]"), "{shown}");
        state.pty.abandon_all(Duration::from_secs(10)).await;
        super::super::exit_confirm::clear_for_test(&state);
    }

    async fn act(state: &Shared, tid: &str, action: &str) -> Result<Value, (u16, Option<&'static str>, String)> {
        intervene(state, tid, action, None).await.map_err(|e| (e.status.as_u16(), e.code, e.message))
    }

    /// Whether each event about the thread so far called it paused, and what the terminal was told.
    fn told(events: &mut tokio::sync::mpsc::UnboundedReceiver<Value>) -> (Vec<bool>, String) {
        let all: Vec<Value> = std::iter::from_fn(|| events.try_recv().ok()).collect();
        let paused = all.iter().filter(|e| e["type"] == "THREAD_UPDATED").map(|e| e["thread"]["paused"] == true).collect();
        let lines = all.iter().filter(|e| e["type"] == "PTY_DATA").filter_map(|e| e["data"].as_str());
        (paused, lines.filter(|d| d.contains("指挥官")).collect())
    }

    #[tokio::test]
    async fn a_member_is_called_paused_and_running_again_once_it_is_so() {
        let (_dir, state) = super::super::exit_confirm::test_state("control-pause");
        let (tid, mut events) = stored_thread(&state, "pause", "RUNNING").await;
        working(&state, &tid);
        state.pty.create(node(&tid, STAYS)).unwrap();
        // It runs: nothing to resume, and nothing to tell.
        assert_eq!(act(&state, &tid, "resume").await.unwrap().get("paused"), None);
        assert_eq!(told(&mut events), (vec![], String::new()));
        assert_eq!(act(&state, &tid, "pause").await.unwrap()["paused"], true);
        assert!(state.pty.is_paused(&tid));
        assert_eq!(told(&mut events), (vec![true], format!("\r\n[指挥官干预] {PAUSED_LINE}\r\n")));
        // Again: it is so already.
        assert_eq!(act(&state, &tid, "pause").await.unwrap()["paused"], true);
        assert_eq!(told(&mut events), (vec![], String::new()));
        // What is said to it now is not called read.
        assert_eq!(type_it(&state, &tid).await.unwrap()["paused"], true);
        assert_eq!(told(&mut events).1, "\r\n[指挥官纠偏输入·成员暂停着，恢复后才会读到] 换一种写法\r\n");
        // The list of members says so too, and since when is told with the thread.
        *state.cli_store.write().unwrap() = vec![json!({"id": "claude", "name": "Claude", "installed": true})];
        state.orchestrator.set_overlay("claude", Some(crate::orchestrator::Overlay { status: "RUNNING", progress: 25, title: None }));
        act(&state, &tid, "resume").await.unwrap();
        let since = act(&state, &tid, "pause").await.unwrap()["pausedAt"].as_i64().expect("since when");
        assert!(since > 0 && since <= crate::util::now_ms(), "{since}");
        let listed = || async {
            let agents = state.agents(None).await.unwrap();
            agents.iter().find(|a| a["id"] == "claude").expect("listed")["currentTaskPaused"] == true
        };
        assert!(listed().await);
        assert!(std::iter::from_fn(|| events.try_recv().ok()).filter(|e| e["type"] == "AGENTS_UPDATED").count() >= 2);
        // Shown to get further only while it runs.
        let mut stored = get_thread(&state, &tid).await.unwrap();
        stored["progress"] = json!(20);
        assert_eq!(super::super::worker::next_progress(&state, &stored), None);
        assert_eq!(act(&state, &tid, "resume").await.unwrap().get("paused"), None);
        assert_eq!(told(&mut events), (vec![false], "\r\n[指挥官干预] 线程已恢复运行\r\n".into()));
        assert_eq!(super::super::worker::next_progress(&state, &stored), Some(23));
        assert!(!listed().await);
        stored["progress"] = json!(82);
        assert_eq!(super::super::worker::next_progress(&state, &stored), None);
        state.pty.abandon_all(Duration::from_secs(10)).await;
        super::super::exit_confirm::clear_for_test(&state);
    }

    /// A pause stops the clock of the time limit: nothing but the request of a person may lead to one.
    #[test]
    fn only_the_intervene_request_pauses_or_resumes_a_member() {
        fn sources(dir: &std::path::Path, found: &mut Vec<(String, String)>) {
            for entry in std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().path()) {
                if entry.is_dir() {
                    sources(&entry, found);
                } else if entry.extension().is_some_and(|e| e == "rs") && !entry.to_string_lossy().ends_with("tests.rs") {
                    let text = std::fs::read_to_string(&entry).unwrap();
                    let code = text.split("\nmod tests {").next().unwrap().to_string();
                    found.push((entry.file_name().unwrap().to_string_lossy().into_owned(), code));
                }
            }
        }
        let mut files = Vec::new();
        sources(&std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src"), &mut files);
        let naming = |what: &str| {
            let mut at: Vec<_> = files.iter().filter(|(_, code)| code.contains(what)).map(|(name, _)| name.as_str()).collect();
            at.sort_unstable();
            at.join(" ")
        };
        assert_eq!(naming("pty.pause("), "control.rs");
        // Nor may anything else let a paused member go on (`nothing_but_the_request_for_it_resumes_a_member`).
        assert_eq!(naming("pty.resume("), "control.rs");
        assert_eq!(naming("contained.resume("), "pty.rs");
        assert_eq!(files.iter().map(|(_, code)| code.matches("pty.resume(").count()).sum::<usize>(), 1, "in halt_member");
        assert_eq!(naming("control::intervene("), "run_routes.rs");
    }

    #[tokio::test]
    async fn a_pause_or_resume_that_failed_is_an_answer_and_not_told_as_done() {
        let hooks = crate::pty::TestHooks {
            halt: Some(Arc::new(|pause| Some(crate::containment::Halt::Failed(if pause { "停不住" } else { "动不了" }.into())))),
            ..Default::default()
        };
        let make = |events| crate::pty::PtyManager::with_test_tuning(events, crate::pty::ConfirmTiming::DEFAULT, hooks);
        let (_dir, state) = super::super::exit_confirm::test_state_with_pty("control-pause-failed", make);
        let (tid, mut events) = stored_thread(&state, "failed", "RUNNING").await;
        working(&state, &tid);
        state.pty.create(node(&tid, STAYS)).unwrap();
        assert_eq!(act(&state, &tid, "pause").await.unwrap_err(), (409, Some("THREAD_NOT_PAUSABLE"), "停不住".into()));
        assert!(!state.pty.is_paused(&tid));
        state.pty.set_paused_for_test(&tid);
        assert_eq!(act(&state, &tid, "resume").await.unwrap_err(), (409, Some("THREAD_NOT_RESUMED"), "动不了".into()));
        assert!(state.pty.is_paused(&tid), "it still stands");
        assert_eq!(told(&mut events), (vec![], String::new()));
        state.pty.abandon_all(Duration::from_secs(10)).await;
        super::super::exit_confirm::clear_for_test(&state);
    }

    /// The same with a real member that was started without containment. macOS has no degraded terminal.
    #[cfg(not(target_os = "macos"))]
    #[tokio::test]
    async fn a_degraded_member_is_never_called_paused() {
        let (_dir, state) = super::super::exit_confirm::test_state("control-pause-degraded");
        let (tid, mut events) = stored_thread(&state, "pause-degraded", "RUNNING").await;
        working(&state, &tid);
        {
            let _denied = crate::containment::denied::deny();
            state.pty.create(node(&tid, STAYS)).unwrap();
        }
        let (http, code, why) = act(&state, &tid, "pause").await.unwrap_err();
        assert_eq!((http, code), (409, Some("THREAD_NOT_PAUSABLE")));
        assert!(why.ends_with("没法保证全部停住"), "{why}");
        // Nor is there anything to resume: it runs, as the page says of it.
        for thread in [act(&state, &tid, "resume").await.unwrap(), get_thread(&state, &tid).await.unwrap()] {
            assert_eq!((thread.get("paused"), thread.get("pausedAt"), thread.get("partlyPaused")), (None, None, None));
        }
        assert_eq!(told(&mut events), (vec![], String::new()));
        state.pty.abandon_all(Duration::from_secs(10)).await;
        super::super::exit_confirm::clear_for_test(&state);
    }

    /// Done in part: that is what everybody is told, neither paused nor running, until it is done whole.
    #[tokio::test]
    async fn a_member_of_whom_a_part_stands_is_called_so_until_all_of_it_goes_on() {
        use crate::containment::{Halt, Partly};
        let next: Arc<std::sync::Mutex<Option<Halt>>> = Arc::default();
        let said = next.clone();
        let hooks = crate::pty::TestHooks { halt: Some(Arc::new(move |_| said.lock().unwrap().take())), ..Default::default() };
        let make = |events| crate::pty::PtyManager::with_test_tuning(events, crate::pty::ConfirmTiming::DEFAULT, hooks);
        let (_dir, state) = super::super::exit_confirm::test_state_with_pty("control-partly", make);
        let (tid, mut events) = stored_thread(&state, "partly", "RUNNING").await;
        working(&state, &tid);
        state.pty.create(node(&tid, STAYS)).unwrap();
        let part = |left: &[u32], why: &str| *next.lock().unwrap() = Some(Halt::Partly(Partly { left: left.to_vec(), why: why.into() }));
        *state.cli_store.write().unwrap() = vec![json!({"id": "claude", "name": "Claude", "installed": true})];
        state.orchestrator.set_overlay("claude", Some(crate::orchestrator::Overlay { status: "RUNNING", progress: 25, title: None }));
        let shown = || async {
            let mut thread = get_thread(&state, &tid).await.unwrap();
            super::super::exit_confirm::overlay_thread(&state, &mut thread);
            // The list of members says the same, for whoever looks at another conversation.
            let agents = state.agents(None).await.unwrap();
            let listed = agents.iter().find(|a| a["id"] == "claude").expect("listed");
            assert_eq!(
                (listed.get("currentTaskPaused"), listed.get("currentTaskPartlyPaused")),
                (thread.get("paused"), thread.get("partlyPaused"))
            );
            (thread.get("paused").cloned(), thread.get("partlyPaused").cloned())
        };
        for asked in ["resume", "pause"] {
            if asked == "resume" {
                act(&state, &tid, "pause").await.unwrap();
            }
            told(&mut events);
            part(&[12, 34], "没放开");
            assert_eq!(act(&state, &tid, asked).await.unwrap_err(), (409, Some("THREAD_PARTLY_PAUSED"), "没放开".into()));
            assert_eq!(shown().await, (None, Some(json!({"pids": [12, 34], "reason": "没放开"}))), "{asked}");
            let (paused, line) = told(&mut events);
            assert!(
                paused == [false] && line.contains("可能有进程还停着：没放开") && !line.contains("已恢复"),
                "{asked}: {paused:?} {line}"
            );
            type_it(&state, &tid).await.unwrap();
            assert!(told(&mut events).1.contains("不一定会马上读到"));
            // Once more, and again a part of it.
            part(&[34], "还是没放开");
            act(&state, &tid, "resume").await.unwrap_err();
            assert_eq!(shown().await.1, Some(json!({"pids": [34], "reason": "还是没放开"})));
            // Nobody at all this time: it is as it was.
            *next.lock().unwrap() = Some(Halt::Failed("动不了".into()));
            assert_eq!(act(&state, &tid, "resume").await.unwrap_err().1, Some("THREAD_PARTLY_PAUSED"));
            assert_eq!(shown().await.1, Some(json!({"pids": [34], "reason": "还是没放开"})));
            // Nor is it said to be done already.
            assert!(act(&state, &tid, "resume").await.unwrap().get("partlyPaused").is_none());
            assert_eq!(shown().await, (None, None), "{asked}");
            assert!(told(&mut events).1.contains("线程已恢复运行"));
        }
        // From there it can be paused as a whole, too; and a pause that failed and was taken back whole leaves nobody.
        for whole in [true, false] {
            part(&[], "没看清");
            act(&state, &tid, "pause").await.unwrap_err();
            assert_eq!(shown().await.1, Some(json!({"pids": [], "reason": "没看清"})));
            if whole {
                assert_eq!(act(&state, &tid, "pause").await.unwrap()["paused"], true);
                assert_eq!(shown().await, (Some(json!(true)), None));
                act(&state, &tid, "resume").await.unwrap();
            } else {
                *next.lock().unwrap() = Some(Halt::Failed("停不住".into()));
                told(&mut events);
                act(&state, &tid, "pause").await.unwrap_err();
                assert_eq!(told(&mut events).0, [false], "told, since something is different now");
                assert_eq!(shown().await, (None, None));
            }
        }
        state.pty.abandon_all(Duration::from_secs(10)).await;
        super::super::exit_confirm::clear_for_test(&state);
    }

    #[tokio::test]
    async fn what_does_not_run_is_not_called_paused_resumed_or_stopped() {
        let (_dir, state) = super::super::exit_confirm::test_state("control-nobody");
        // Without a worker, whatever the stored status says.
        for status in ["FAILED", "DONE", "RUNNING", "PENDING", "DISPATCHING"] {
            let (tid, mut events) = stored_thread(&state, "none", status).await;
            for action in ["pause", "resume", "abort"] {
                // Aborting what has failed: it is over, and the answer shows how.
                let over = action == "abort" && status == "FAILED";
                let code = if action == "abort" { "TASK_NOT_STOPPABLE" } else { "THREAD_NOT_RUNNING" };
                match act(&state, &tid, action).await {
                    Ok(thread) => assert!(over && thread["status"] == status, "{action} {status}: {thread}"),
                    Err((http, told, _)) => {
                        assert!(!over, "{action} {status}");
                        assert_eq!((http, told), (409, Some(code)), "{action} {status}");
                    }
                }
            }
            assert_eq!(told(&mut events), (vec![], String::new()), "{status}");
            assert_eq!(get_thread(&state, &tid).await.unwrap()["status"], status);
        }
        // A worker without a process that could be paused: getting ready, finishing, or an API model.
        let (tid, mut events) = stored_thread(&state, "no-terminal", "RUNNING").await;
        let rt = working(&state, &tid);
        assert_eq!(act(&state, &tid, "pause").await.unwrap_err().1, Some("THREAD_NOT_PAUSABLE"));
        act(&state, &tid, "resume").await.unwrap();
        rt.cancel();
        assert_eq!(act(&state, &tid, "pause").await.unwrap_err().1, Some("THREAD_NOT_RUNNING"));
        let (http, code, _) = act(&state, &tid, "freeze").await.unwrap_err();
        assert_eq!((http, code), (400, Some("INVALID_INTERVENE")));
        assert_eq!(told(&mut events), (vec![], String::new()));
        super::super::exit_confirm::clear_for_test(&state);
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

#[cfg(test)]
#[path = "control_stop_tests.rs"]
mod stop_tests;

#[cfg(test)]
#[path = "control_stop2d_tests.rs"]
mod stop2d_tests;

#[cfg(test)]
#[path = "control_stop2e_tests.rs"]
mod stop2e_tests;

#[cfg(test)]
#[path = "control_stop2e_entries_tests.rs"]
mod stop2e_entries_tests;

#[cfg(test)]
#[path = "accstop2e_tests.rs"]
mod accstop2e_tests;
