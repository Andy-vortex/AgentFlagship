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
    let current = |fallback: Value| async move { get_thread(state, thread_id).await.unwrap_or(fallback) };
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
/// their exits. The worker lifecycles still running then are returned: the caller hands them to
/// `settle` once every terminal has stopped, before the database closes.
pub async fn shut_down(state: &Shared) -> Vec<JoinHandle<()>> {
    let registry = state.orchestrator.registry();
    for (_, ctl) in registry.all() {
        let _ = ctl.abort.send(true);
    }
    for rt in registry.runtimes() {
        rt.cancel();
        let (st, id) = (state.clone(), rt.thread_id.clone());
        tokio::spawn(async move { st.pty.stop(&id).await });
    }
    let mut lifecycles = registry.take_lifecycles();
    wait_for(&mut lifecycles, Duration::from_secs(2)).await;
    lifecycles
}

/// How long the shutdown waits, after the terminals have stopped, for workers to record their exits.
const SETTLE: Duration = Duration::from_secs(2);

/// A worker whose process exited while the terminals were being stopped records that exit (the
/// attempt's `exitedAt`, which recovery needs before it offers a resume) before the database
/// closes. A worker whose exit is still not confirmed after `SETTLE` stays unknown, as before.
pub async fn settle(mut lifecycles: Vec<JoinHandle<()>>) {
    wait_for(&mut lifecycles, SETTLE).await;
}

/// Waits up to `limit` for `handles`; keeps those still running.
async fn wait_for(handles: &mut Vec<JoinHandle<()>>, limit: Duration) {
    if handles.is_empty() {
        return;
    }
    let _ = tokio::time::timeout(limit, async {
        for handle in handles.iter_mut() {
            let _ = handle.await;
        }
    })
    .await;
    handles.retain(|handle| !handle.is_finished());
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::AtomicBool;

    use super::*;

    // The shutdown's two waits, scaled down: an exit recorded after the first wait is still awaited by the second.
    #[tokio::test]
    async fn an_exit_recorded_after_the_first_wait_is_still_awaited_by_the_second() {
        let recorded = Arc::new(AtomicBool::new(false));
        let mark = recorded.clone();
        let mut lifecycles = vec![tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(300)).await;
            mark.store(true, Ordering::SeqCst);
        })];
        wait_for(&mut lifecycles, Duration::from_millis(50)).await;
        assert!(!recorded.load(Ordering::SeqCst));
        assert_eq!(lifecycles.len(), 1);
        wait_for(&mut lifecycles, Duration::from_secs(10)).await;
        assert!(recorded.load(Ordering::SeqCst));
        assert!(lifecycles.is_empty());
    }

    #[tokio::test]
    async fn a_worker_that_never_records_its_exit_is_given_up_after_the_limit() {
        let started = std::time::Instant::now();
        let mut lifecycles = vec![tokio::spawn(std::future::pending::<()>())];
        wait_for(&mut lifecycles, Duration::from_millis(100)).await;
        assert_eq!(lifecycles.len(), 1);
        assert!(started.elapsed() < Duration::from_secs(5));
    }
}
