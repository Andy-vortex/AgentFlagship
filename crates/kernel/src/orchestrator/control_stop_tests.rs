use std::sync::Arc;
use std::time::Duration;

use serde_json::{Value, json};

use super::super::stopping::Late;
use super::super::worker::Runtime;
use super::*;

async fn stop_test_session(state: &Shared) -> String {
    let ws = state.workspace.clone();
    state
        .db
        .call(move |conn| {
            let session = crate::repo::create_session(
                conn,
                crate::repo::NewSession {
                    title: Some("stop-test".into()),
                    workspace_path: Some(ws),
                    supervisor_agent_id: None,
                    require_plan_approval: None,
                },
                "/work",
                "claude",
            )?;
            Ok(session["id"].as_str().unwrap().to_string())
        })
        .await
        .unwrap()
}

fn insert_open_run(state: &Shared, sid: &str, run_id: &str) -> Arc<RunCtl> {
    insert_open_run_for_test(state, sid, run_id)
}

async fn stop_messages_of(state: &Shared, sid: &str) -> Vec<Value> {
    let sid = sid.to_string();
    state
        .db
        .call(move |conn| crate::repo::list_messages(conn, &sid))
        .await
        .unwrap()
        .into_iter()
        .filter(|m| m["type"] == "SYSTEM_EVENT")
        .collect()
}

fn stop_events(events: &mut tokio::sync::mpsc::UnboundedReceiver<Value>) -> Vec<Value> {
    std::iter::from_fn(|| events.try_recv().ok())
        .filter(|e| e["type"] == "MESSAGE_ADDED" && e["message"]["type"] == "SYSTEM_EVENT")
        .collect()
}

fn drain_events(events: &mut tokio::sync::mpsc::UnboundedReceiver<Value>) -> Vec<Value> {
    std::iter::from_fn(|| events.try_recv().ok()).collect()
}

async fn set_plan_status(state: &Shared, sid: &str, status: &str) {
    let sid = sid.to_string();
    let status = status.to_string();
    state
        .db
        .call(move |conn| {
            conn.execute("UPDATE sessions SET plan_status = ? WHERE id = ?", [&status, &sid])?;
            Ok(())
        })
        .await
        .unwrap();
}

async fn plan_status_of(state: &Shared, sid: &str) -> String {
    let sid = sid.to_string();
    state.db.call(move |conn| Ok(crate::repo::get_session(conn, &sid)?.unwrap()["planStatus"].as_str().unwrap().to_string())).await.unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn stop_session_with_active_run_writes_once_and_repeat_clicks_write_nothing() {
    let (_dir, state) = super::super::exit_confirm::test_state("stop2-repeat");
    let sid = stop_test_session(&state).await;
    let _ctl = insert_open_run(&state, &sid, "run-stop2-repeat");
    let rt = Arc::new(Runtime::test_runtime("t-stop2-repeat", &sid));
    state.orchestrator.registry().add_runtime(rt);
    let mut events = state.hub.tap_for_test();

    let first = stop_session(&state, &sid).await.unwrap();
    assert!(first.stopped && first.late.is_empty() && first.stored, "{first:?}");
    assert_eq!(stop_messages_of(&state, &sid).await.len(), 1);
    assert_eq!(stop_messages_of(&state, &sid).await[0]["content"], STOPPED);
    assert_eq!(stop_events(&mut events).len(), 1);

    for click in [2, 3] {
        let again = stop_session(&state, &sid).await.unwrap();
        assert!(!again.stopped && again.late.is_empty() && again.stored, "click {click}: {again:?}");
        assert_eq!(stop_messages_of(&state, &sid).await.len(), 1, "click {click}");
        assert_eq!(stop_events(&mut events).len(), 0, "click {click}");
    }
    super::super::exit_confirm::clear_for_test(&state);
}

#[tokio::test(flavor = "multi_thread")]
async fn stop_session_with_nothing_active_writes_zero_messages() {
    let (_dir, state) = super::super::exit_confirm::test_state("stop2-idle");
    let sid = stop_test_session(&state).await;
    let asked = super::super::stopping::Asked::now(&state, &sid);
    let mut events = state.hub.tap_for_test();

    let halted = stop_session(&state, &sid).await.unwrap();
    assert!(!halted.stopped && halted.late.is_empty() && halted.stored, "{halted:?}");
    assert!(asked.overtaken(&state.orchestrator.registry().stops), "brake epoch must still advance");
    assert_eq!(stop_messages_of(&state, &sid).await.len(), 0);
    assert_eq!(stop_events(&mut events).len(), 0);
    super::super::exit_confirm::clear_for_test(&state);
}

#[tokio::test(flavor = "multi_thread")]
async fn stop_session_with_only_planning_active_writes_once() {
    let (_dir, state) = super::super::exit_confirm::test_state("stop2-planning");
    let sid = stop_test_session(&state).await;
    let (_id, rx) = state.orchestrator.start_planner(&sid);
    let mut events = state.hub.tap_for_test();

    let first = stop_session(&state, &sid).await.unwrap();
    assert!(first.stopped && first.late.is_empty() && first.stored, "{first:?}");
    assert!(*rx.borrow(), "planner must be cancelled");
    assert_eq!(stop_messages_of(&state, &sid).await.len(), 1);
    assert_eq!(stop_messages_of(&state, &sid).await[0]["content"], STOPPED);
    assert_eq!(stop_events(&mut events).len(), 1);

    let second = stop_session(&state, &sid).await.unwrap();
    assert!(!second.stopped && second.late.is_empty() && second.stored, "{second:?}");
    assert_eq!(stop_messages_of(&state, &sid).await.len(), 1);
    assert_eq!(stop_events(&mut events).len(), 0);
    super::super::exit_confirm::clear_for_test(&state);
}

#[tokio::test(flavor = "multi_thread")]
async fn stop_session_with_late_merge_preserves_late_message() {
    let (_dir, state) = super::super::exit_confirm::test_state("stop2-late");
    let sid = stop_test_session(&state).await;
    let ctl = insert_open_run(&state, &sid, "run-stop2-late");
    assert!(!ctl.stops.begin_landing().unwrap().done(true));
    ctl.reported();
    let sid_db = sid.clone();
    state
        .db
        .call(move |conn| {
            super::super::runs::save_run(conn, "run-stop2-late", &json!({"sessionId": sid_db, "phase": "PUBLISHED", "threadIds": []}))?;
            super::super::store::set_status(conn, &sid_db, "COMPLETED", Some(100.0))?;
            Ok(())
        })
        .await
        .unwrap();

    let halted = stop_session(&state, &sid).await.unwrap();
    assert!(!halted.stopped, "{halted:?}");
    assert_eq!(halted.late, vec![Late::Merged]);
    assert_eq!(halted.told().as_deref(), Some("已经合入，来不及中止。"));
    let msgs = stop_messages_of(&state, &sid).await;
    assert_eq!(msgs.len(), 1, "{msgs:?}");
    assert_eq!(msgs[0]["content"], "已经合入，来不及中止。");
    super::super::exit_confirm::clear_for_test(&state);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn stop_session_concurrent_clicks_write_exactly_once() {
    let (_dir, state) = super::super::exit_confirm::test_state("stop2-concurrent");
    let mut failed_rounds = 0usize;
    let mut first_failure = String::new();
    for round in 0..50 {
        let sid = stop_test_session(&state).await;
        let _ctl = insert_open_run(&state, &sid, &format!("run-stop2-c-{round}"));
        let _guard = install_stop_race_seam(&sid);
        let (s1, id1) = (state.clone(), sid.clone());
        let (s2, id2) = (state.clone(), sid.clone());
        let (h1, h2) = tokio::join!(
            tokio::spawn(async move { stop_session(&s1, &id1).await.unwrap() }),
            tokio::spawn(async move { stop_session(&s2, &id2).await.unwrap() }),
        );
        let (h1, h2) = (h1.unwrap(), h2.unwrap());
        let msgs = stop_messages_of(&state, &sid).await;
        let claimed = usize::from(h1.stopped) + usize::from(h2.stopped);
        if claimed != 1 || msgs.len() != 1 || msgs[0]["content"] != STOPPED {
            failed_rounds += 1;
            if first_failure.is_empty() {
                first_failure = format!("round {round}: claimed={claimed}, msgs={}, h1={h1:?}, h2={h2:?}", msgs.len());
            }
        }
    }
    super::super::exit_confirm::clear_for_test(&state);
    assert_eq!(failed_rounds, 0, "failed {failed_rounds}/50 rounds (first: {first_failure})");
}

#[tokio::test(flavor = "multi_thread")]
async fn stop_session_after_restart_when_already_stopped_writes_zero_messages() {
    let dir = crate::util::test_dir("stop2-restart");
    let sid = {
        let state = super::super::exit_confirm::test_state_in(&dir, crate::pty::PtyManager::new);
        let sid = stop_test_session(&state).await;
        let _ctl = insert_open_run(&state, &sid, "run-stop2-restart");
        let first = stop_session(&state, &sid).await.unwrap();
        assert!(first.stopped && first.stored);
        assert_eq!(stop_messages_of(&state, &sid).await.len(), 1);
        super::super::exit_confirm::clear_for_test(&state);
        state.db.close();
        sid
    };
    let restarted = super::super::exit_confirm::test_state_in(&dir, crate::pty::PtyManager::new);
    let mut events = restarted.hub.tap_for_test();
    let after = stop_session(&restarted, &sid).await.unwrap();
    assert!(!after.stopped && after.late.is_empty() && after.stored, "{after:?}");
    assert_eq!(stop_messages_of(&restarted, &sid).await.len(), 1);
    assert_eq!(stop_events(&mut events).len(), 0);
    super::super::exit_confirm::clear_for_test(&restarted);
    restarted.db.close();
}

#[tokio::test(flavor = "multi_thread")]
async fn stop_session_after_restart_with_waiting_plan_writes_zero_messages() {
    let dir = crate::util::test_dir("stop2-restart-waiting-plan");
    let sid = {
        let state = super::super::exit_confirm::test_state_in(&dir, crate::pty::PtyManager::new);
        let sid = stop_test_session(&state).await;
        let plan_id = "msg_waiting_plan_restart";
        let payload = json!({"planId": "plan-restart-1", "planMarkdown": "# plan", "tasks": []});
        let record = super::super::late::plan(&sid, ("claude", "Claude"), None, plan_id, &payload, None);
        let path = super::super::late::file_named(&dir, &format!("plan:{plan_id}"));
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, serde_json::to_vec(&record).unwrap()).unwrap();

        let first = stop_session(&state, &sid).await.unwrap();
        assert!(first.stopped && first.stored, "{first:?}");
        assert_eq!(stop_messages_of(&state, &sid).await.len(), 1);
        super::super::exit_confirm::clear_for_test(&state);
        state.db.close();
        sid
    };
    let restarted = super::super::exit_confirm::test_state_in(&dir, crate::pty::PtyManager::new);
    let mut events = restarted.hub.tap_for_test();
    let after = stop_session(&restarted, &sid).await.unwrap();
    assert!(!after.stopped && after.late.is_empty() && after.stored, "after restart: {after:?}");
    assert_eq!(stop_messages_of(&restarted, &sid).await.len(), 1);
    assert_eq!(stop_events(&mut events).len(), 0);
    super::super::exit_confirm::clear_for_test(&restarted);
    restarted.db.close();
}

#[tokio::test(flavor = "multi_thread")]
async fn stop_session_second_click_while_db_busy_does_not_drop_first_clicks_pending_record() {
    let (data, state) = super::super::exit_confirm::test_state("stop2-busy-repeat");
    let sid = stop_test_session(&state).await;
    let sid_db = sid.clone();
    state
        .db
        .call(move |conn| {
            conn.busy_timeout(Duration::ZERO)?;
            conn.execute("UPDATE sessions SET plan_status = 'EXECUTING' WHERE id = ?", [&sid_db])?;
            Ok(())
        })
        .await
        .unwrap();
    let _ctl = insert_open_run(&state, &sid, "run-stop2-busy-repeat");
    let mut events = state.hub.tap_for_test();

    let other = crate::db::open_database(&data).unwrap().conn;
    other.execute_batch("BEGIN IMMEDIATE").unwrap();

    let first = stop_session(&state, &sid).await.unwrap();
    assert!(first.stopped && first.late.is_empty() && !first.stored, "first click while busy: {first:?}");

    let second = stop_session(&state, &sid).await.unwrap();
    assert!(!second.stopped && second.late.is_empty() && second.stored, "second click while busy: {second:?}");

    other.execute_batch("COMMIT").unwrap();

    let stored = async {
        while let Some(ev) = events.recv().await {
            if ev["type"] == "MESSAGE_ADDED" && ev["message"]["content"] == STOPPED {
                return;
            }
        }
    };
    tokio::time::timeout(Duration::from_secs(30), stored).await.expect("first click's pending stop message was lost");

    let msgs = stop_messages_of(&state, &sid).await;
    assert_eq!(msgs.len(), 1, "{msgs:?}");
    assert_eq!(msgs[0]["content"], STOPPED);
    let sid_check = sid.clone();
    let session = state.db.call(move |conn| crate::repo::get_session(conn, &sid_check)).await.unwrap().unwrap();
    assert_eq!(session["planStatus"], "IDLE");
    super::super::exit_confirm::clear_for_test(&state);
}

#[test]
fn claim_waiting_plans_scans_1000_files_outside_stop_claim_lock() {
    let dir = crate::util::test_dir("stop2-1000-files");
    let verdicts = dir.join("late-verdicts");
    std::fs::create_dir_all(&verdicts).unwrap();
    for i in 0..999 {
        let payload = json!({"planId": format!("plan-other-{i}"), "planMarkdown": "# other", "tasks": []});
        let record = super::super::late::plan("other-session", ("claude", "Claude"), None, &format!("msg_other_{i}"), &payload, None);
        let path = super::super::late::file_named(&dir, &format!("plan:msg_other_{i}"));
        std::fs::write(&path, serde_json::to_vec(&record).unwrap()).unwrap();
    }
    let target_payload = json!({"planId": "plan-target", "planMarkdown": "# target", "tasks": []});
    let target = super::super::late::plan("target-session", ("claude", "Claude"), None, "msg_target", &target_payload, None);
    let target_path = super::super::late::file_named(&dir, "plan:msg_target");
    std::fs::write(&target_path, serde_json::to_vec(&target).unwrap()).unwrap();

    let t0 = std::time::Instant::now();
    let first = super::super::late::claim_waiting_plans(&dir, "target-session");
    let elapsed = t0.elapsed();
    eprintln!("MEASURE claim_waiting_plans(1000 files, 1 match): {:.2} ms", elapsed.as_secs_f64() * 1000.0);
    assert!(first, "first claim must succeed");

    let t1 = std::time::Instant::now();
    let second = super::super::late::claim_waiting_plans(&dir, "target-session");
    let elapsed2 = t1.elapsed();
    eprintln!("MEASURE claim_waiting_plans(1000 files, 0 match): {:.2} ms", elapsed2.as_secs_f64() * 1000.0);
    assert!(!second, "second claim must return false");
}

#[tokio::test(flavor = "multi_thread")]
async fn stop_session_resets_stale_executing_to_idle_without_message_and_second_click_is_noop() {
    let (_dir, state) = super::super::exit_confirm::test_state("stop2c-stale-exec");
    let sid = stop_test_session(&state).await;
    set_plan_status(&state, &sid, "EXECUTING").await;
    let mut events = state.hub.tap_for_test();

    let first = stop_session(&state, &sid).await.unwrap();
    assert!(!first.stopped && first.late.is_empty() && first.stored, "{first:?}");
    assert_eq!(plan_status_of(&state, &sid).await, "IDLE");
    assert_eq!(stop_messages_of(&state, &sid).await.len(), 0);
    let ev1 = drain_events(&mut events);
    assert!(!ev1.iter().any(|e| e["type"] == "MESSAGE_ADDED"), "no MESSAGE_ADDED: {ev1:?}");
    assert!(
        ev1.iter().any(|e| e["type"] == "SESSION_UPDATED" && e["session"]["id"] == sid && e["session"]["planStatus"] == "IDLE"),
        "must emit SESSION_UPDATED with IDLE: {ev1:?}"
    );

    let second = stop_session(&state, &sid).await.unwrap();
    assert!(!second.stopped && second.late.is_empty() && second.stored, "{second:?}");
    assert_eq!(plan_status_of(&state, &sid).await, "IDLE");
    assert_eq!(stop_messages_of(&state, &sid).await.len(), 0);
    let ev2 = drain_events(&mut events);
    assert!(ev2.is_empty(), "second click must emit no events: {ev2:?}");
    super::super::exit_confirm::clear_for_test(&state);
}

#[tokio::test(flavor = "multi_thread")]
async fn stop_session_resets_stale_planning_to_idle_without_message_and_second_click_is_noop() {
    let (_dir, state) = super::super::exit_confirm::test_state("stop2c-stale-plan");
    let sid = stop_test_session(&state).await;
    set_plan_status(&state, &sid, "PLANNING").await;
    let mut events = state.hub.tap_for_test();

    let first = stop_session(&state, &sid).await.unwrap();
    assert!(!first.stopped && first.late.is_empty() && first.stored, "{first:?}");
    assert_eq!(plan_status_of(&state, &sid).await, "IDLE");
    assert_eq!(stop_messages_of(&state, &sid).await.len(), 0);
    let ev1 = drain_events(&mut events);
    assert!(!ev1.iter().any(|e| e["type"] == "MESSAGE_ADDED"), "no MESSAGE_ADDED: {ev1:?}");
    assert!(
        ev1.iter().any(|e| e["type"] == "SESSION_UPDATED" && e["session"]["id"] == sid && e["session"]["planStatus"] == "IDLE"),
        "must emit SESSION_UPDATED with IDLE: {ev1:?}"
    );

    let second = stop_session(&state, &sid).await.unwrap();
    assert!(!second.stopped && second.late.is_empty() && second.stored, "{second:?}");
    assert_eq!(plan_status_of(&state, &sid).await, "IDLE");
    assert_eq!(stop_messages_of(&state, &sid).await.len(), 0);
    let ev2 = drain_events(&mut events);
    assert!(ev2.is_empty(), "second click must emit no events: {ev2:?}");
    super::super::exit_confirm::clear_for_test(&state);
}

#[tokio::test(flavor = "multi_thread")]
async fn stop_session_with_executing_and_active_run_stops_and_writes_once() {
    let (_dir, state) = super::super::exit_confirm::test_state("stop2c-exec-run");
    let sid = stop_test_session(&state).await;
    set_plan_status(&state, &sid, "EXECUTING").await;
    let ctl = insert_open_run(&state, &sid, "run-stop2c-exec-run");
    let mut events = state.hub.tap_for_test();

    let halted = stop_session(&state, &sid).await.unwrap();
    assert!(halted.stopped && halted.late.is_empty() && halted.stored, "{halted:?}");
    assert!(ctl.stops.stopped());
    assert_eq!(plan_status_of(&state, &sid).await, "IDLE");
    let msgs = stop_messages_of(&state, &sid).await;
    assert_eq!(msgs.len(), 1);
    assert_eq!(msgs[0]["content"], STOPPED);
    assert_eq!(stop_events(&mut events).len(), 1);
    super::super::exit_confirm::clear_for_test(&state);
}

#[tokio::test(flavor = "multi_thread")]
async fn stop_session_with_executing_and_active_worker_stops_and_writes_once() {
    let (_dir, state) = super::super::exit_confirm::test_state("stop2c-exec-worker");
    let sid = stop_test_session(&state).await;
    set_plan_status(&state, &sid, "EXECUTING").await;
    let rt = Arc::new(Runtime::test_runtime("t-stop2c-exec-worker", &sid));
    state.orchestrator.registry().add_runtime(rt.clone());
    let mut events = state.hub.tap_for_test();

    let halted = stop_session(&state, &sid).await.unwrap();
    assert!(halted.stopped && halted.late.is_empty() && halted.stored, "{halted:?}");
    assert!(rt.aborted_by_user.load(Ordering::SeqCst));
    assert_eq!(plan_status_of(&state, &sid).await, "IDLE");
    let msgs = stop_messages_of(&state, &sid).await;
    assert_eq!(msgs.len(), 1);
    assert_eq!(msgs[0]["content"], STOPPED);
    assert_eq!(stop_events(&mut events).len(), 1);
    super::super::exit_confirm::clear_for_test(&state);
}

#[tokio::test(flavor = "multi_thread")]
async fn stop_session_with_executing_and_active_planner_stops_and_writes_once() {
    let (_dir, state) = super::super::exit_confirm::test_state("stop2c-exec-planner");
    let sid = stop_test_session(&state).await;
    set_plan_status(&state, &sid, "EXECUTING").await;
    let (_id, rx) = state.orchestrator.start_planner(&sid);
    let mut events = state.hub.tap_for_test();

    let halted = stop_session(&state, &sid).await.unwrap();
    assert!(halted.stopped && halted.late.is_empty() && halted.stored, "{halted:?}");
    assert!(*rx.borrow(), "planner must be cancelled");
    assert_eq!(plan_status_of(&state, &sid).await, "IDLE");
    let msgs = stop_messages_of(&state, &sid).await;
    assert_eq!(msgs.len(), 1);
    assert_eq!(msgs[0]["content"], STOPPED);
    assert_eq!(stop_events(&mut events).len(), 1);
    super::super::exit_confirm::clear_for_test(&state);
}

#[tokio::test(flavor = "multi_thread")]
async fn stop_session_does_not_reset_when_external_db_run_or_in_flight_planning_is_active() {
    let (_dir, state) = super::super::exit_confirm::test_state("stop2c-keep-busy");

    // Case 1: DB has an active uncancelled run (e.g. started by `--mcp-stdio` child process) not in this registry.
    let sid_ext = stop_test_session(&state).await;
    set_plan_status(&state, &sid_ext, "EXECUTING").await;
    let sid_db = sid_ext.clone();
    state
        .db
        .call(move |conn| {
            super::super::runs::save_run(conn, "run-mcp-external", &json!({"sessionId": sid_db, "phase": "RUNNING", "threadIds": []}))?;
            Ok(())
        })
        .await
        .unwrap();
    let mut events = state.hub.tap_for_test();
    let halted_ext = stop_session(&state, &sid_ext).await.unwrap();
    assert!(!halted_ext.stopped && halted_ext.late.is_empty() && halted_ext.stored, "{halted_ext:?}");
    assert_eq!(plan_status_of(&state, &sid_ext).await, "EXECUTING", "must not reset while external DB run is active");
    assert_eq!(stop_messages_of(&state, &sid_ext).await.len(), 0);
    assert!(drain_events(&mut events).is_empty());

    // Case 2: In-flight `direct::reply` / planning setup (`UnderWay` counted, no planner registered yet).
    let sid_direct = stop_test_session(&state).await;
    set_plan_status(&state, &sid_direct, "PLANNING").await;
    state.orchestrator.count_planning(&sid_direct, true);
    let halted_direct = stop_session(&state, &sid_direct).await.unwrap();
    state.orchestrator.count_planning(&sid_direct, false);
    assert!(!halted_direct.stopped && halted_direct.late.is_empty() && halted_direct.stored, "{halted_direct:?}");
    assert_eq!(plan_status_of(&state, &sid_direct).await, "PLANNING", "must not reset while UnderWay planning is in flight");
    assert_eq!(stop_messages_of(&state, &sid_direct).await.len(), 0);
    assert!(drain_events(&mut events).is_empty());

    super::super::exit_confirm::clear_for_test(&state);
}

#[tokio::test(flavor = "multi_thread")]
async fn stop_session_leaves_awaiting_plan_approval_and_completed_unchanged() {
    let (_dir, state) = super::super::exit_confirm::test_state("stop2c-non-working");
    for status in ["AWAITING_PLAN_APPROVAL", "COMPLETED"] {
        let sid = stop_test_session(&state).await;
        set_plan_status(&state, &sid, status).await;
        let mut events = state.hub.tap_for_test();

        let halted = stop_session(&state, &sid).await.unwrap();
        assert!(!halted.stopped && halted.late.is_empty() && halted.stored, "{status}: {halted:?}");
        assert_eq!(plan_status_of(&state, &sid).await, status, "must not alter {status}");
        assert_eq!(stop_messages_of(&state, &sid).await.len(), 0, "{status}");
        let ev = drain_events(&mut events);
        assert!(ev.is_empty(), "{status} must emit no events: {ev:?}");
    }
    super::super::exit_confirm::clear_for_test(&state);
}

// ============================================================================
// ACCSTOP2C independent attack tests (Q1–Q8)
// ============================================================================

/// `@member` preparation window — after `mention.rs:124` sets `planStatus = EXECUTING`,
/// before `dispatch::dispatch` registers a run (`is_planning == false`, no run in memory or DB).
/// Clicking stop advances `registry.stops` epoch and silently resets to `IDLE`; when
/// `dispatch::dispatch` runs next it is overtaken (`not_started`), does not dispatch, and persists
/// exactly one `SYSTEM_EVENT` explaining the stop (surviving reload; retries do not duplicate).
#[tokio::test(flavor = "multi_thread")]
async fn mention_prep_window_overtaken_by_stop_writes_one_persisted_notice() {
    let (_dir, state) = super::super::exit_confirm::test_state("stop2d-q1-mention-window");
    let sid = stop_test_session(&state).await;
    let asked = super::super::stopping::Asked::now(&state, &sid);
    set_plan_status(&state, &sid, "EXECUTING").await;
    assert!(!state.orchestrator.is_planning(&sid), "mention does not enter UnderWay::begin");
    assert!(!state.orchestrator.registry().at_work(&sid), "no run registered yet");

    let mut events = state.hub.tap_for_test();
    let halted = stop_session(&state, &sid).await.unwrap();
    assert!(!halted.stopped && halted.late.is_empty() && halted.stored, "{halted:?}");
    let ev_stop = drain_events(&mut events);
    assert_eq!(ev_stop.iter().filter(|e| e["type"] == "SESSION_UPDATED").count(), 1, "{ev_stop:?}");
    assert_eq!(ev_stop.iter().filter(|e| e["type"] == "MESSAGE_ADDED").count(), 0, "{ev_stop:?}");

    let task = json!({"id": "direct", "agentId": "claude", "title": "direct task", "executionSpec": "do work"});
    let opts = super::super::dispatch::DispatchOptions {
        run_id: "run-acc-q1-mention".into(),
        way: Some(crate::org::effective::Way::Mention),
        ..Default::default()
    };
    let dispatch_res =
        super::super::stopping::on_behalf(asked, super::super::dispatch::dispatch(&state, &sid, &[task], "do work", opts)).await;
    assert_eq!(dispatch_res, Err(super::super::stopping::NOT_STARTED.to_string()));
    assert!(state.orchestrator.registry().run("run-acc-q1-mention").is_none(), "dispatch must not register a run");
    assert_eq!(plan_status_of(&state, &sid).await, "IDLE");

    let ev_dispatch = drain_events(&mut events);
    let added: Vec<&Value> = ev_dispatch.iter().filter(|e| e["type"] == "MESSAGE_ADDED").collect();
    assert_eq!(added.len(), 1, "must emit exactly one MESSAGE_ADDED: {ev_dispatch:?}");
    assert_eq!(added[0]["message"]["content"], super::super::stopping::NOT_STARTED);

    // Reload from DB: message is persisted with deterministic id and survives refresh.
    let sid_all = sid.clone();
    let all_msgs = state.db.call(move |conn| crate::repo::list_messages(conn, &sid_all)).await.unwrap();
    assert_eq!(all_msgs.len(), 1, "must persist exactly one notice: {all_msgs:?}");
    assert_eq!(all_msgs[0]["type"], "SYSTEM_EVENT");
    assert_eq!(all_msgs[0]["content"], super::super::stopping::NOT_STARTED);
    assert_eq!(all_msgs[0]["id"], format!("{}run-acc-q1-mention", super::super::stopping::NOT_STARTED_CLICK));

    // Replaying / retrying the same intercepted start must not duplicate message or event.
    assert!(super::super::stopping::tell_not_started(&state, &sid, "run-acc-q1-mention").await);
    assert!(drain_events(&mut events).is_empty(), "duplicate tell_not_started must emit no events");
    assert_eq!(stop_messages_of(&state, &sid).await.len(), 1);
    super::super::exit_confirm::clear_for_test(&state);
}

/// Auto-start plan window after `end_planner` and `propose` DB commit, before `dispatch::dispatch`
/// registers the run (`is_planning == true`, DB has `PREPARING` run, no planner or runtime in memory).
/// Clicking stop advances epoch without wiping `PLANNING`; `dispatch` is overtaken and persists
/// exactly one `SYSTEM_EVENT` notice, and `UnderWay::over` leaves the session `IDLE`.
#[tokio::test(flavor = "multi_thread")]
async fn autostart_post_propose_window_overtaken_by_stop_writes_one_persisted_notice() {
    let (_dir, state) = super::super::exit_confirm::test_state("stop2d-q2-autostart-window");
    let sid = stop_test_session(&state).await;
    let asked = super::super::stopping::Asked::now(&state, &sid);
    let planning = super::super::planning::UnderWay::begin(&state, &sid);
    set_plan_status(&state, &sid, "PLANNING").await;
    let sid_db = sid.clone();
    state
        .db
        .call(move |conn| {
            super::super::runs::save_run(
                conn,
                "run-acc-q2-auto",
                &json!({"sessionId": sid_db, "phase": "PREPARING", "threadIds": [], "planId": "plan-q2"}),
            )?;
            Ok(())
        })
        .await
        .unwrap();

    let mut events = state.hub.tap_for_test();
    let halted = stop_session(&state, &sid).await.unwrap();
    assert!(!halted.stopped && halted.late.is_empty() && halted.stored, "{halted:?}");
    assert_eq!(plan_status_of(&state, &sid).await, "PLANNING");
    assert!(drain_events(&mut events).is_empty());

    let task = json!({"id": "t1", "agentId": "claude", "title": "auto task", "executionSpec": "do work"});
    let opts = super::super::dispatch::DispatchOptions { run_id: "run-acc-q2-auto".into(), ..Default::default() };
    let dispatch_res =
        super::super::stopping::on_behalf(asked, super::super::dispatch::dispatch(&state, &sid, &[task], "do work", opts)).await;
    planning.over().await;

    assert_eq!(dispatch_res, Err(super::super::stopping::NOT_STARTED.to_string()));
    assert!(state.orchestrator.registry().run("run-acc-q2-auto").is_none(), "dispatch must not register a run");
    assert_eq!(plan_status_of(&state, &sid).await, "IDLE");

    let ev_dispatch = drain_events(&mut events);
    let added: Vec<&Value> = ev_dispatch.iter().filter(|e| e["type"] == "MESSAGE_ADDED").collect();
    assert_eq!(added.len(), 1, "must emit exactly one MESSAGE_ADDED: {ev_dispatch:?}");
    assert_eq!(added[0]["message"]["content"], super::super::stopping::NOT_STARTED);

    let msgs = stop_messages_of(&state, &sid).await;
    assert_eq!(msgs.len(), 1, "must persist exactly one notice: {msgs:?}");
    assert_eq!(msgs[0]["content"], super::super::stopping::NOT_STARTED);
    super::super::exit_confirm::clear_for_test(&state);
}

/// Queued silent stop replays after `unattended::start` begins planning without inserting a new
/// `USER_TEXT`. Under the SQLite write lock, `put_live` inspects live in-memory `is_planning` and
/// preserves `PLANNING` so planning completes normally.
#[tokio::test(flavor = "multi_thread")]
async fn silent_stop_replay_preserves_active_unattended_planning() {
    let (_data, state) = super::super::exit_confirm::test_state("stop2d-q3-unattended-replay");
    let sid = stop_test_session(&state).await;
    let sid_db = sid.clone();
    let old_ts = state
        .db
        .call(move |conn| {
            let m = super::super::store::add_message(conn, &sid_db, ("user", "定时任务"), "USER_TEXT", "scheduled prompt")?;
            conn.execute("UPDATE sessions SET plan_status = 'EXECUTING' WHERE id = ?", [&sid_db])?;
            Ok(m["timestamp"].as_i64().unwrap())
        })
        .await
        .unwrap();

    let click_ts = old_ts + 10;
    let record = super::super::late::Record::Stop {
        session_id: sid.clone(),
        clicks: vec![super::super::late::Click::silent_idle(&sid, click_ts)],
        runs: vec![],
        not_started: vec![],
    };

    // Before replay runs, `unattended::start` begins planning (reuses `origin`, no new USER_TEXT).
    let planning = super::super::planning::UnderWay::begin(&state, &sid);
    set_plan_status(&state, &sid, "PLANNING").await;

    let rec_for_tx = record.clone();
    let st = state.clone();
    let put = state.db.call(move |conn| super::super::late::put_live(conn, &rec_for_tx, &st)).await.unwrap();
    assert_eq!(plan_status_of(&state, &sid).await, "PLANNING", "replay must preserve active unattended PLANNING (put={put:?})");

    // Planning finishes normally by moving to AWAITING_PLAN_APPROVAL.
    set_plan_status(&state, &sid, "AWAITING_PLAN_APPROVAL").await;
    planning.over().await;
    assert_eq!(plan_status_of(&state, &sid).await, "AWAITING_PLAN_APPROVAL");
    super::super::exit_confirm::clear_for_test(&state);
}

/// Q3 (safe entries): scheduled task inserts new USER_TEXT (`spoke_since == true`);
/// approve / recovery resume / mcp dispatch_worker insert a `PREPARING` run (`works_on == true`).
#[tokio::test(flavor = "multi_thread")]
async fn acc_q3_silent_stop_replay_respects_new_user_text_and_preparing_run() {
    let (_dir, state) = super::super::exit_confirm::test_state("acc-q3-safe-entries");

    let sid_sched = stop_test_session(&state).await;
    set_plan_status(&state, &sid_sched, "PLANNING").await;
    let sid_a = sid_sched.clone();
    let msg_ts = state
        .db
        .call(move |conn| {
            let m = super::super::store::add_message(conn, &sid_a, ("user", "定时任务"), "USER_TEXT", "due prompt")?;
            Ok(m["timestamp"].as_i64().unwrap())
        })
        .await
        .unwrap();
    let rec_a = super::super::late::Record::Stop {
        session_id: sid_sched.clone(),
        clicks: vec![super::super::late::Click::silent_idle(&sid_sched, msg_ts - 10)],
        runs: vec![],
        not_started: vec![],
    };
    state.db.call(move |conn| super::super::late::put(conn, &rec_a)).await.unwrap();
    assert_eq!(plan_status_of(&state, &sid_sched).await, "PLANNING");

    let sid_run = stop_test_session(&state).await;
    set_plan_status(&state, &sid_run, "EXECUTING").await;
    let sid_b = sid_run.clone();
    state
        .db
        .call(move |conn| {
            super::super::runs::save_run(conn, "run-q3-preparing", &json!({"sessionId": sid_b, "phase": "PREPARING", "threadIds": []}))?;
            Ok(())
        })
        .await
        .unwrap();
    let rec_b = super::super::late::Record::Stop {
        session_id: sid_run.clone(),
        clicks: vec![super::super::late::Click::silent_idle(&sid_run, crate::util::now_ms())],
        runs: vec![],
        not_started: vec![],
    };
    state.db.call(move |conn| super::super::late::put(conn, &rec_b)).await.unwrap();
    assert_eq!(plan_status_of(&state, &sid_run).await, "EXECUTING");
    super::super::exit_confirm::clear_for_test(&state);
}

/// Q4: Mixed silent + normal clicks in the same pending `Record::Stop` file while DB is busy,
/// 5 consecutive clicks, and `has_pending_idle_stop` on a corrupted file.
#[tokio::test(flavor = "multi_thread")]
async fn acc_q4_mixed_silent_and_real_clicks_and_corrupt_pending_file() {
    {
        let (data, state) = super::super::exit_confirm::test_state("acc-q4-silent-then-real");
        let sid = stop_test_session(&state).await;
        let sid_db = sid.clone();
        state
            .db
            .call(move |conn| {
                conn.busy_timeout(Duration::ZERO)?;
                conn.execute("UPDATE sessions SET plan_status = 'EXECUTING' WHERE id = ?", [&sid_db])?;
                Ok(())
            })
            .await
            .unwrap();
        let mut events = state.hub.tap_for_test();
        let other = crate::db::open_database(&data).unwrap().conn;
        other.execute_batch("BEGIN IMMEDIATE").unwrap();

        let h1 = stop_session(&state, &sid).await.unwrap();
        assert!(!h1.stopped && !h1.stored, "{h1:?}");

        let _ctl = insert_open_run(&state, &sid, "run-acc-q4-a");
        let h2 = stop_session(&state, &sid).await.unwrap();
        assert!(h2.stopped && !h2.stored, "{h2:?}");

        other.execute_batch("COMMIT").unwrap();
        let wait = async {
            let mut saw_msg = false;
            while let Some(ev) = events.recv().await {
                if ev["type"] == "MESSAGE_ADDED" && ev["message"]["content"] == STOPPED {
                    saw_msg = true;
                } else if saw_msg && ev["type"] == "AGENTS_UPDATED" {
                    return;
                }
            }
        };
        tokio::time::timeout(Duration::from_secs(30), wait).await.expect("real stop message must replay");
        let stop_path = super::super::late::file_named(&data, &format!("stop:{sid}"));
        tokio::time::timeout(Duration::from_secs(5), async {
            while stop_path.exists() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("pending stop file must be removed");
        assert_eq!(stop_messages_of(&state, &sid).await.len(), 1);
        assert_eq!(plan_status_of(&state, &sid).await, "IDLE");
        super::super::exit_confirm::clear_for_test(&state);
    }

    {
        let (data, state) = super::super::exit_confirm::test_state("acc-q4-five-clicks");
        let sid = stop_test_session(&state).await;
        let sid_db = sid.clone();
        state
            .db
            .call(move |conn| {
                conn.busy_timeout(Duration::ZERO)?;
                conn.execute("UPDATE sessions SET plan_status = 'EXECUTING' WHERE id = ?", [&sid_db])?;
                Ok(())
            })
            .await
            .unwrap();
        let _ctl = insert_open_run(&state, &sid, "run-acc-q4-b");
        let mut events = state.hub.tap_for_test();
        let other = crate::db::open_database(&data).unwrap().conn;
        other.execute_batch("BEGIN IMMEDIATE").unwrap();

        let h1 = stop_session(&state, &sid).await.unwrap();
        assert!(h1.stopped && !h1.stored);
        for i in 2..=5 {
            let hi = stop_session(&state, &sid).await.unwrap();
            assert!(!hi.stopped && hi.stored, "click {i}: {hi:?}");
        }
        other.execute_batch("COMMIT").unwrap();
        let wait = async {
            let mut saw_msg = false;
            while let Some(ev) = events.recv().await {
                if ev["type"] == "MESSAGE_ADDED" && ev["message"]["content"] == STOPPED {
                    saw_msg = true;
                } else if saw_msg && ev["type"] == "AGENTS_UPDATED" {
                    return;
                }
            }
        };
        tokio::time::timeout(Duration::from_secs(30), wait).await.expect("stop message must replay");
        let stop_path = super::super::late::file_named(&data, &format!("stop:{sid}"));
        tokio::time::timeout(Duration::from_secs(5), async {
            while stop_path.exists() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("pending stop file must be removed");
        assert_eq!(stop_messages_of(&state, &sid).await.len(), 1);
        assert_eq!(plan_status_of(&state, &sid).await, "IDLE");
        super::super::exit_confirm::clear_for_test(&state);
    }

    {
        let dir = crate::util::test_dir("acc-q4-corrupt");
        let path = super::super::late::file_named(&dir, "stop:sess-corrupt");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, b"{not valid json").unwrap();
        assert!(!super::super::late::has_pending_idle_stop(&dir, "sess-corrupt"));
    }
}

/// Q5: Restart with a pending silent stop file on disk -> `late::at_start` replays it cleanly;
/// when the user already sent a new `USER_TEXT` after the click, `at_start` does NOT reset `PLANNING` to `IDLE`.
#[tokio::test(flavor = "multi_thread")]
async fn acc_q5_restart_replays_silent_stop_and_respects_new_message() {
    {
        let dir = crate::util::test_dir("acc-q5-stale");
        let sid = {
            let state = super::super::exit_confirm::test_state_in(&dir, crate::pty::PtyManager::new);
            let sid = stop_test_session(&state).await;
            set_plan_status(&state, &sid, "PLANNING").await;
            let rec = super::super::late::Record::Stop {
                session_id: sid.clone(),
                clicks: vec![super::super::late::Click::silent_idle(&sid, crate::util::now_ms())],
                runs: vec![],
                not_started: vec![],
            };
            let path = super::super::late::file_named(&dir, &format!("stop:{sid}"));
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, serde_json::to_vec(&rec).unwrap()).unwrap();
            super::super::exit_confirm::clear_for_test(&state);
            state.db.close();
            sid
        };
        let restarted = super::super::exit_confirm::test_state_in(&dir, crate::pty::PtyManager::new);
        let _waiting = super::super::late::at_start(&dir, &restarted.db).await.unwrap();
        assert_eq!(plan_status_of(&restarted, &sid).await, "IDLE");
        assert_eq!(stop_messages_of(&restarted, &sid).await.len(), 0);
        assert!(!super::super::late::file_named(&dir, &format!("stop:{sid}")).exists());
        super::super::exit_confirm::clear_for_test(&restarted);
        restarted.db.close();
    }

    {
        let dir = crate::util::test_dir("acc-q5-spoke-since");
        let sid = {
            let state = super::super::exit_confirm::test_state_in(&dir, crate::pty::PtyManager::new);
            let sid = stop_test_session(&state).await;
            set_plan_status(&state, &sid, "PLANNING").await;
            let sid_m = sid.clone();
            let msg_ts = state
                .db
                .call(move |conn| {
                    let m = super::super::store::add_message(conn, &sid_m, ("user", "用户"), "USER_TEXT", "new turn")?;
                    Ok(m["timestamp"].as_i64().unwrap())
                })
                .await
                .unwrap();
            let rec = super::super::late::Record::Stop {
                session_id: sid.clone(),
                clicks: vec![super::super::late::Click::silent_idle(&sid, msg_ts - 50)],
                runs: vec![],
                not_started: vec![],
            };
            let path = super::super::late::file_named(&dir, &format!("stop:{sid}"));
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, serde_json::to_vec(&rec).unwrap()).unwrap();
            super::super::exit_confirm::clear_for_test(&state);
            state.db.close();
            sid
        };
        let restarted = super::super::exit_confirm::test_state_in(&dir, crate::pty::PtyManager::new);
        let _waiting = super::super::late::at_start(&dir, &restarted.db).await.unwrap();
        assert_eq!(plan_status_of(&restarted, &sid).await, "PLANNING");
        assert!(!super::super::late::file_named(&dir, &format!("stop:{sid}")).exists());
        super::super::exit_confirm::clear_for_test(&restarted);
        restarted.db.close();
    }
}

/// Q7: Positive paths — exact `(message_contents, event_types)` sequence for:
/// (1) active worker, (2) active planner, (3) landing->stopped, (4) publishing->OnItsWay, (5) landed->Merged.
#[tokio::test(flavor = "multi_thread")]
async fn acc_q7_positive_paths_exact_message_and_event_sequences() {
    let (_dir, state) = super::super::exit_confirm::test_state("acc-q7-positive-seq");

    {
        let sid = stop_test_session(&state).await;
        set_plan_status(&state, &sid, "EXECUTING").await;
        let rt = Arc::new(Runtime::test_runtime("t-acc-q7-w", &sid));
        state.orchestrator.registry().add_runtime(rt);
        let mut events = state.hub.tap_for_test();
        let h = stop_session(&state, &sid).await.unwrap();
        assert!(h.stopped && h.late.is_empty() && h.stored);
        let evs: Vec<String> = drain_events(&mut events).into_iter().map(|e| e["type"].as_str().unwrap().to_string()).collect();
        assert_eq!(evs, vec!["MESSAGE_ADDED", "SESSION_UPDATED", "AGENTS_UPDATED"]);
        assert_eq!(stop_messages_of(&state, &sid).await[0]["content"], STOPPED);
    }

    {
        let sid = stop_test_session(&state).await;
        set_plan_status(&state, &sid, "PLANNING").await;
        let (_id, _rx) = state.orchestrator.start_planner(&sid);
        let mut events = state.hub.tap_for_test();
        let h = stop_session(&state, &sid).await.unwrap();
        assert!(h.stopped && h.late.is_empty() && h.stored);
        let evs: Vec<String> = drain_events(&mut events).into_iter().map(|e| e["type"].as_str().unwrap().to_string()).collect();
        assert_eq!(evs, vec!["MESSAGE_ADDED", "SESSION_UPDATED", "AGENTS_UPDATED"]);
        assert_eq!(stop_messages_of(&state, &sid).await[0]["content"], STOPPED);
    }

    {
        let sid = stop_test_session(&state).await;
        set_plan_status(&state, &sid, "EXECUTING").await;
        let ctl = insert_open_run(&state, &sid, "run-acc-q7-landing-stop");
        let landing = ctl.stops.begin_landing().unwrap();
        let mut events = state.hub.tap_for_test();
        let stop_task = {
            let st = state.clone();
            let id = sid.clone();
            tokio::spawn(async move { stop_session(&st, &id).await.unwrap() })
        };
        tokio::time::timeout(Duration::from_secs(5), async {
            while ctl.stops.phase() != (Phase::Landing { wanted: true }) {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("stop_session must reach Landing{wanted:true}");
        assert!(landing.done(false), "stop was wanted while landing");
        let h = stop_task.await.unwrap();
        assert!(h.stopped && h.late.is_empty() && h.stored, "{h:?}");
        let evs: Vec<String> = drain_events(&mut events).into_iter().map(|e| e["type"].as_str().unwrap().to_string()).collect();
        assert_eq!(evs, vec!["MESSAGE_ADDED", "SESSION_UPDATED", "AGENTS_UPDATED"]);
        assert_eq!(stop_messages_of(&state, &sid).await[0]["content"], STOPPED);
    }

    {
        let sid = stop_test_session(&state).await;
        let sid_db = sid.clone();
        state
            .db
            .call(move |conn| {
                super::super::runs::save_run(
                    conn,
                    "run-acc-q7-pub",
                    &json!({"sessionId": sid_db, "phase": "PUBLISHING", "threadIds": []}),
                )?;
                Ok(())
            })
            .await
            .unwrap();
        let mut events = state.hub.tap_for_test();
        let h = stop_session(&state, &sid).await.unwrap();
        assert!(!h.stopped && h.late == vec![Late::OnItsWay] && h.stored, "{h:?}");
        let evs: Vec<String> = drain_events(&mut events).into_iter().map(|e| e["type"].as_str().unwrap().to_string()).collect();
        assert_eq!(evs, vec!["MESSAGE_ADDED", "SESSION_UPDATED", "AGENTS_UPDATED"]);
        assert_eq!(stop_messages_of(&state, &sid).await[0]["content"], h.told().unwrap());
    }

    {
        let sid = stop_test_session(&state).await;
        let ctl = insert_open_run(&state, &sid, "run-acc-q7-landed");
        assert!(!ctl.stops.begin_landing().unwrap().done(true));
        ctl.reported();
        let sid_db = sid.clone();
        state
            .db
            .call(move |conn| {
                super::super::runs::save_run(
                    conn,
                    "run-acc-q7-landed",
                    &json!({"sessionId": sid_db, "phase": "PUBLISHED", "threadIds": []}),
                )?;
                super::super::store::set_status(conn, &sid_db, "COMPLETED", Some(100.0))?;
                Ok(())
            })
            .await
            .unwrap();
        let mut events = state.hub.tap_for_test();
        let h = stop_session(&state, &sid).await.unwrap();
        assert!(!h.stopped && h.late == vec![Late::Merged] && h.stored, "{h:?}");
        let evs: Vec<String> = drain_events(&mut events).into_iter().map(|e| e["type"].as_str().unwrap().to_string()).collect();
        assert_eq!(evs, vec!["MESSAGE_ADDED", "SESSION_UPDATED", "AGENTS_UPDATED"]);
        assert_eq!(stop_messages_of(&state, &sid).await[0]["content"], "已经合入，来不及中止。");
    }

    super::super::exit_confirm::clear_for_test(&state);
}

/// When a queued silent stop replays after status already became IDLE (`check` returns `Check::Stored`,
/// `done.new == false`), `later()` removes the file and emits NO `SESSION_UPDATED`.
#[tokio::test(flavor = "multi_thread")]
async fn noop_silent_stop_replay_emits_no_session_updated() {
    let (data, state) = super::super::exit_confirm::test_state("stop2d-q8-session-updated");
    let sid = stop_test_session(&state).await;
    let sid_db = sid.clone();
    state
        .db
        .call(move |conn| {
            conn.busy_timeout(Duration::ZERO)?;
            conn.execute("UPDATE sessions SET plan_status = 'EXECUTING' WHERE id = ?", [&sid_db])?;
            Ok(())
        })
        .await
        .unwrap();
    let mut events = state.hub.tap_for_test();
    let other = crate::db::open_database(&data).unwrap().conn;
    other.execute_batch("BEGIN IMMEDIATE").unwrap();

    let h = stop_session(&state, &sid).await.unwrap();
    assert!(!h.stopped && !h.stored);

    other.execute("UPDATE sessions SET plan_status = 'IDLE' WHERE id = ?", [&sid]).unwrap();
    other.execute_batch("COMMIT").unwrap();

    let stop_path = super::super::late::file_named(&data, &format!("stop:{sid}"));
    tokio::time::timeout(Duration::from_secs(15), async {
        while stop_path.exists() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("noop stop replay must clean up its pending file");

    let evs = drain_events(&mut events);
    assert!(
        !evs.iter().any(|e| e["type"] == "SESSION_UPDATED" && e["session"]["id"] == sid),
        "noop replay must not emit SESSION_UPDATED: {evs:?}"
    );
    super::super::exit_confirm::clear_for_test(&state);
}

/// Mutation coverage: `in_memory_work` checks `registry.at_work(session_id)`.
#[tokio::test(flavor = "multi_thread")]
async fn acc_m5_in_memory_registry_at_work_prevents_silent_reset() {
    let (_dir, state) = super::super::exit_confirm::test_state("acc-m5-registry-at-work");
    let sid = stop_test_session(&state).await;
    set_plan_status(&state, &sid, "EXECUTING").await;
    let ctl = insert_open_run(&state, &sid, "run-acc-m5");
    ctl.stops.close();
    assert!(state.orchestrator.registry().at_work(&sid), "registry.at_work must be true while !feedback");

    let mut events = state.hub.tap_for_test();
    let h = stop_session(&state, &sid).await.unwrap();
    assert!(!h.stopped && h.late.is_empty() && h.stored, "{h:?}");
    assert_eq!(plan_status_of(&state, &sid).await, "EXECUTING");
    assert!(drain_events(&mut events).is_empty());
    super::super::exit_confirm::clear_for_test(&state);
}
