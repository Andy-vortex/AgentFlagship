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
