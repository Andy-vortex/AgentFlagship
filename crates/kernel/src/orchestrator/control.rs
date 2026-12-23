//! Stopping workers: thread intervention (`interveneThread`), `stopAll` and the shutdown of
//! ops-lifecycle.ts.

use std::sync::atomic::Ordering;
use std::time::Duration;

use serde_json::{Value, json};
use tokio::task::JoinHandle;

use super::managed::{get_thread, update_thread};
use crate::server::Shared;
use crate::util;

/// `interveneThread`: pause, resume, input, abort and retry of a worker thread.
pub async fn intervene(state: &Shared, thread_id: &str, action: &str, input: Option<&str>) -> Result<Value, String> {
    let thread = get_thread(state, thread_id).await.ok_or_else(|| format!("Thread not found: {thread_id}"))?;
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
            let Some(rt) = rt else { return Ok(current(thread).await) };
            rt.cancel();
            let (st, id) = (state.clone(), thread_id.to_string());
            tokio::spawn(async move { st.pty.stop(&id).await });
            let updated = update_thread(
                state,
                thread_id,
                json!({"status": "FAILED", "latestLine": "已由指挥官手动终止", "reworkReason": "用户手动终止"}),
            )
            .await;
            let mut result = updated.unwrap_or(thread);
            super::exit_confirm::overlay_thread(state, &mut result);
            Ok(result)
        }
        ("retry", _) => Err("请重新提交方案：旧任务可能已被依赖或纳入候选，不能单独重跑".into()),
        _ => {
            let mut result = thread;
            super::exit_confirm::overlay_thread(state, &mut result);
            Ok(result)
        }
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
        let mut lifecycles = vec![(
            None,
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_millis(300)).await;
                mark.store(true, Ordering::SeqCst);
            }),
        )];
        wait_for_tracked(&state, &mut lifecycles, Duration::from_millis(50)).await;
        assert!(!recorded.load(Ordering::SeqCst));
        assert_eq!(lifecycles.len(), 1);
        wait_for_tracked(&state, &mut lifecycles, Duration::from_secs(10)).await;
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
