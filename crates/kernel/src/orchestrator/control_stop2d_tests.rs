use std::time::Duration;

use serde_json::{Value, json};

use super::*;

async fn stop2d_session(state: &Shared) -> String {
    let ws = state.workspace.clone();
    state
        .db
        .call(move |conn| {
            let session = crate::repo::create_session(
                conn,
                crate::repo::NewSession {
                    title: Some("stop2d-test".into()),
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

async fn set_status(state: &Shared, sid: &str, status: &str) {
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

async fn status_of(state: &Shared, sid: &str) -> String {
    let sid = sid.to_string();
    state.db.call(move |conn| Ok(crate::repo::get_session(conn, &sid)?.unwrap()["planStatus"].as_str().unwrap().to_string())).await.unwrap()
}

async fn system_messages(state: &Shared, sid: &str) -> Vec<Value> {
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

fn drain(events: &mut tokio::sync::mpsc::UnboundedReceiver<Value>) -> Vec<Value> {
    std::iter::from_fn(|| events.try_recv().ok()).collect()
}

/// Entries with a synchronous caller (plan approval with CARD_BEFORE, recovery resume, MCP dispatch_worker)
/// must NOT write an extra conversation message when overtaken by a stop in `dispatch::not_started`.
#[tokio::test(flavor = "multi_thread")]
async fn sync_waiter_entries_overtaken_by_stop_write_no_extra_conversation_message() {
    let (_dir, state) = super::super::exit_confirm::test_state("stop2d-sync-waiters");
    let task = json!({"id": "t1", "agentId": "claude", "title": "task", "executionSpec": "do work"});

    // 1. Plan approval (`CARD_BEFORE` present on stored run snapshot)
    {
        let sid = stop2d_session(&state).await;
        let asked = super::super::stopping::Asked::now(&state, &sid);
        let sid_db = sid.clone();
        state
            .db
            .call(move |conn| {
                super::super::runs::save_run(
                    conn,
                    "run-sync-approve",
                    &json!({
                        "sessionId": sid_db,
                        "phase": "PREPARING",
                        "threadIds": [],
                        "planId": "plan-sync-1",
                        super::super::take_back::CARD_BEFORE: {"planId": "plan-sync-1", "status": "PENDING"},
                    }),
                )?;
                Ok(())
            })
            .await
            .unwrap();
        let _ = stop_session(&state, &sid).await.unwrap();
        let mut events = state.hub.tap_for_test();
        let opts = super::super::dispatch::DispatchOptions { run_id: "run-sync-approve".into(), ..Default::default() };
        let res = super::super::stopping::on_behalf(
            asked,
            super::super::dispatch::dispatch(&state, &sid, std::slice::from_ref(&task), "goal", opts),
        )
        .await;
        assert_eq!(res, Err(super::super::stopping::NOT_STARTED.to_string()));
        assert!(system_messages(&state, &sid).await.is_empty(), "approval sync caller must not add a SYSTEM_EVENT");
        assert!(!drain(&mut events).iter().any(|e| e["type"] == "MESSAGE_ADDED"));
    }

    // 2. Recovery resume (`opts.recovery.is_some()`)
    {
        let sid = stop2d_session(&state).await;
        let asked = super::super::stopping::Asked::now(&state, &sid);
        let _ = stop_session(&state, &sid).await.unwrap();
        let mut events = state.hub.tap_for_test();
        let opts = super::super::dispatch::DispatchOptions {
            run_id: "run-sync-resume".into(),
            recovery: Some((None, vec![])),
            ..Default::default()
        };
        let res = super::super::stopping::on_behalf(
            asked,
            super::super::dispatch::dispatch(&state, &sid, std::slice::from_ref(&task), "goal", opts),
        )
        .await;
        assert_eq!(res, Err(super::super::stopping::NOT_STARTED.to_string()));
        assert!(system_messages(&state, &sid).await.is_empty(), "recovery resume sync caller must not add a SYSTEM_EVENT");
        assert!(!drain(&mut events).iter().any(|e| e["type"] == "MESSAGE_ADDED"));
    }

    // 3. MCP `dispatch_worker` (`opts.way == Some(Way::Mcp)`)
    {
        let sid = stop2d_session(&state).await;
        let asked = super::super::stopping::Asked::now(&state, &sid);
        let _ = stop_session(&state, &sid).await.unwrap();
        let mut events = state.hub.tap_for_test();
        let opts = super::super::dispatch::DispatchOptions {
            run_id: "run-sync-mcp".into(),
            way: Some(crate::org::effective::Way::Mcp),
            ..Default::default()
        };
        let res = super::super::stopping::on_behalf(asked, super::super::dispatch::dispatch(&state, &sid, &[task], "goal", opts)).await;
        assert_eq!(res, Err(super::super::stopping::NOT_STARTED.to_string()));
        assert!(system_messages(&state, &sid).await.is_empty(), "MCP sync caller must not add a SYSTEM_EVENT");
        assert!(!drain(&mut events).iter().any(|e| e["type"] == "MESSAGE_ADDED"));
    }

    super::super::exit_confirm::clear_for_test(&state);
}

/// When DB is busy during `tell_not_started`, the notice is persisted to `<data>/late-verdicts`
/// and replayed once the DB unlocks, writing exactly one message and emitting `MESSAGE_ADDED` once.
#[tokio::test(flavor = "multi_thread")]
async fn intercepted_background_start_while_db_busy_replays_notice_once() {
    let (data, state) = super::super::exit_confirm::test_state("stop2d-not-started-busy");
    let sid = stop2d_session(&state).await;
    state
        .db
        .call(|conn| {
            conn.busy_timeout(Duration::ZERO)?;
            Ok(())
        })
        .await
        .unwrap();
    let mut events = state.hub.tap_for_test();
    let other = crate::db::open_database(&data).unwrap().conn;
    other.execute_batch("BEGIN IMMEDIATE").unwrap();

    let stored_now = super::super::stopping::tell_not_started(&state, &sid, "run-busy-mention").await;
    assert!(!stored_now, "must fall back to late replay while DB is busy");

    other.execute_batch("COMMIT").unwrap();
    let wait = async {
        while let Some(ev) = events.recv().await {
            if ev["type"] == "MESSAGE_ADDED" && ev["message"]["content"] == super::super::stopping::NOT_STARTED {
                return;
            }
        }
    };
    tokio::time::timeout(Duration::from_secs(15), wait).await.expect("intercepted notice must replay after unlock");

    let stop_path = super::super::late::file_named(&data, &format!("stop:{sid}"));
    tokio::time::timeout(Duration::from_secs(5), async {
        while stop_path.exists() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("pending stop file must be removed after replay");

    let msgs = system_messages(&state, &sid).await;
    assert_eq!(msgs.len(), 1, "must persist exactly one notice: {msgs:?}");
    assert_eq!(msgs[0]["content"], super::super::stopping::NOT_STARTED);
    super::super::exit_confirm::clear_for_test(&state);
}

/// Real DB-busy replay (`later()`) for every entry starting AFTER a silent stop was queued and
/// BEFORE replay runs:
/// (1) unattended "start now" (no new USER_TEXT, `is_planning == true`),
/// (2) scheduled task due (new USER_TEXT + PLANNING),
/// (3) `@member` (new USER_TEXT + EXECUTING),
/// (4) plan approval (PREPARING run + EXECUTING),
/// (5) recovery resume (PREPARING run + EXECUTING).
#[tokio::test(flavor = "multi_thread")]
async fn queued_silent_stop_replay_preserves_all_entries_started_before_replay() {
    // 1. Unattended "start now" (no new USER_TEXT, protected by in-memory `is_planning` under write lock)
    {
        let (data, state) = super::super::exit_confirm::test_state("stop2d-replay-unattended");
        let sid = stop2d_session(&state).await;
        let sid_db = sid.clone();
        state
            .db
            .call(move |conn| {
                conn.busy_timeout(Duration::ZERO)?;
                super::super::store::add_message(conn, &sid_db, ("user", "定时任务"), "USER_TEXT", "old origin")?;
                conn.execute("UPDATE sessions SET plan_status = 'EXECUTING' WHERE id = ?", [&sid_db])?;
                Ok(())
            })
            .await
            .unwrap();
        let other = crate::db::open_database(&data).unwrap().conn;
        other.execute_batch("BEGIN IMMEDIATE").unwrap();
        let h = stop_session(&state, &sid).await.unwrap();
        assert!(!h.stopped && !h.stored);

        // Before replay: unattended::start enters UnderWay::begin and sets PLANNING (reusing old origin).
        let planning = super::super::planning::UnderWay::begin(&state, &sid);
        other.execute("UPDATE sessions SET plan_status = 'PLANNING' WHERE id = ?", [&sid]).unwrap();
        other.execute_batch("COMMIT").unwrap();

        let stop_path = super::super::late::file_named(&data, &format!("stop:{sid}"));
        tokio::time::timeout(Duration::from_secs(15), async {
            while stop_path.exists() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("replay must settle");
        assert_eq!(status_of(&state, &sid).await, "PLANNING", "unattended planning must survive live replay");
        set_status(&state, &sid, "AWAITING_PLAN_APPROVAL").await;
        planning.over().await;
        assert_eq!(status_of(&state, &sid).await, "AWAITING_PLAN_APPROVAL");
        super::super::exit_confirm::clear_for_test(&state);
    }

    // 2. Scheduled task due & 3. `@member`: new USER_TEXT after click protects PLANNING / EXECUTING
    for (label, target_status) in [("scheduled", "PLANNING"), ("mention", "EXECUTING")] {
        let (data, state) = super::super::exit_confirm::test_state(&format!("stop2d-replay-{label}"));
        let sid = stop2d_session(&state).await;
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
        let other = crate::db::open_database(&data).unwrap().conn;
        other.execute_batch("BEGIN IMMEDIATE").unwrap();
        let h = stop_session(&state, &sid).await.unwrap();
        assert!(!h.stopped && !h.stored);

        let newer_ts = crate::util::now_ms() + 1000;
        other
            .execute(
                "INSERT INTO messages (id, session_id, sender_id, sender_name, type, content, timestamp) VALUES (?1, ?2, 'user', '指挥官', 'USER_TEXT', 'new turn', ?3)",
                rusqlite::params![format!("msg_{label}_new"), &sid, newer_ts],
            )
            .unwrap();
        other.execute("UPDATE sessions SET plan_status = ?1 WHERE id = ?2", [target_status, &sid]).unwrap();
        other.execute_batch("COMMIT").unwrap();

        let stop_path = super::super::late::file_named(&data, &format!("stop:{sid}"));
        tokio::time::timeout(Duration::from_secs(15), async {
            while stop_path.exists() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("replay must settle");
        assert_eq!(status_of(&state, &sid).await, target_status, "{label} must survive replay");
        super::super::exit_confirm::clear_for_test(&state);
    }

    // 4. Plan approval & 5. Recovery resume: PREPARING run in DB protects EXECUTING
    for label in ["approve", "recovery-resume"] {
        let (data, state) = super::super::exit_confirm::test_state(&format!("stop2d-replay-{label}"));
        let sid = stop2d_session(&state).await;
        let sid_db = sid.clone();
        state
            .db
            .call(move |conn| {
                conn.busy_timeout(Duration::ZERO)?;
                conn.execute("UPDATE sessions SET plan_status = 'PLANNING' WHERE id = ?", [&sid_db])?;
                Ok(())
            })
            .await
            .unwrap();
        let other = crate::db::open_database(&data).unwrap().conn;
        other.execute_batch("BEGIN IMMEDIATE").unwrap();
        let h = stop_session(&state, &sid).await.unwrap();
        assert!(!h.stopped && !h.stored);

        let run_id = format!("run-{label}");
        super::super::runs::save_run(&other, &run_id, &json!({"sessionId": sid, "phase": "PREPARING", "threadIds": []})).unwrap();
        other.execute("UPDATE sessions SET plan_status = 'EXECUTING' WHERE id = ?", [&sid]).unwrap();
        other.execute_batch("COMMIT").unwrap();

        let stop_path = super::super::late::file_named(&data, &format!("stop:{sid}"));
        tokio::time::timeout(Duration::from_secs(15), async {
            while stop_path.exists() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("replay must settle");
        assert_eq!(status_of(&state, &sid).await, "EXECUTING", "{label} must survive replay");
        super::super::exit_confirm::clear_for_test(&state);
    }
}

/// Blind-spot pin (`has_pending_idle_stop`): DB is busy and memory has NO run/worker/planner.
/// First click queues a silent reset (`stored: false`); second click hits `has_pending_idle_stop`
/// and returns immediately (`stored: true`) without queuing a duplicate click.
#[tokio::test(flavor = "multi_thread")]
async fn two_clicks_while_db_busy_and_memory_empty_hit_has_pending_idle_stop() {
    let (data, state) = super::super::exit_confirm::test_state("stop2d-pending-idle-stop");
    let sid = stop2d_session(&state).await;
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
    assert!(!state.orchestrator.is_planning(&sid));
    assert!(!state.orchestrator.registry().at_work(&sid));

    let other = crate::db::open_database(&data).unwrap().conn;
    other.execute_batch("BEGIN IMMEDIATE").unwrap();

    let first = stop_session(&state, &sid).await.unwrap();
    assert!(!first.stopped && !first.stored, "first click queues silent idle stop: {first:?}");
    assert!(super::super::late::has_pending_idle_stop(&data, &sid));

    let second = stop_session(&state, &sid).await.unwrap();
    assert!(!second.stopped && second.stored, "second click must short-circuit via has_pending_idle_stop: {second:?}");

    other.execute_batch("COMMIT").unwrap();
    let stop_path = super::super::late::file_named(&data, &format!("stop:{sid}"));
    tokio::time::timeout(Duration::from_secs(15), async {
        while stop_path.exists() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("pending silent stop must replay and clean up");

    assert_eq!(status_of(&state, &sid).await, "IDLE");
    assert!(system_messages(&state, &sid).await.is_empty());
    super::super::exit_confirm::clear_for_test(&state);
}

/// Blind-spot pin (`stop_session` read-failure branch, `session = None`):
/// Switch SQLite to `journal_mode = DELETE` and hold `BEGIN EXCLUSIVE` on a second connection so
/// `stop_session`'s read query fails (`session = None`).
/// (a) Stale `EXECUTING` -> resets to `IDLE` after unlock with 0 messages.
/// (b) Active `is_planning == true` -> write-lock check preserves `PLANNING` and emits 0 events.
/// (c) Non-working `AWAITING_PLAN_APPROVAL` -> stays unchanged and emits 0 `SESSION_UPDATED`.
#[tokio::test(flavor = "multi_thread")]
async fn stop_session_read_failure_branch_uses_write_lock_check_consistently() {
    for (label, initial, active_planning, expected_after) in [
        ("stale-executing", "EXECUTING", false, "IDLE"),
        ("active-planning", "PLANNING", true, "PLANNING"),
        ("awaiting-approval", "AWAITING_PLAN_APPROVAL", false, "AWAITING_PLAN_APPROVAL"),
    ] {
        let (data, state) = super::super::exit_confirm::test_state(&format!("stop2d-read-fail-{label}"));
        let sid = stop2d_session(&state).await;
        let sid_db = sid.clone();
        let init = initial.to_string();
        state
            .db
            .call(move |conn| {
                conn.busy_timeout(Duration::ZERO)?;
                conn.execute_batch("PRAGMA journal_mode = DELETE;")?;
                conn.execute("UPDATE sessions SET plan_status = ?1 WHERE id = ?2", [&init, &sid_db])?;
                Ok(())
            })
            .await
            .unwrap();

        let _planning = active_planning.then(|| super::super::planning::UnderWay::begin(&state, &sid));
        let mut events = state.hub.tap_for_test();

        let other = rusqlite::Connection::open(data.join("history.db")).unwrap();
        other.busy_timeout(Duration::ZERO).unwrap();
        other.execute_batch("BEGIN EXCLUSIVE").unwrap();

        // Sanity check: reading on the kernel DB actually fails while EXCLUSIVE lock is held.
        let sid_probe = sid.clone();
        assert!(state.db.call(move |conn| crate::repo::get_session(conn, &sid_probe)).await.is_err(), "{label}: read must fail");

        let h = stop_session(&state, &sid).await.unwrap();
        assert!(!h.stopped && !h.stored, "{label}: read failure must fall through to silent_idle replay: {h:?}");

        other.execute_batch("COMMIT").unwrap();
        drop(other);

        let stop_path = super::super::late::file_named(&data, &format!("stop:{sid}"));
        tokio::time::timeout(Duration::from_secs(15), async {
            while stop_path.exists() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("replay must complete after EXCLUSIVE lock releases");

        assert_eq!(status_of(&state, &sid).await, expected_after, "{label}");
        assert!(system_messages(&state, &sid).await.is_empty(), "{label}");
        let evs = drain(&mut events);
        if expected_after == initial {
            assert!(
                !evs.iter().any(|e| e["type"] == "SESSION_UPDATED"),
                "{label}: unchanged replay must not emit SESSION_UPDATED: {evs:?}"
            );
        } else {
            assert_eq!(
                evs.iter().filter(|e| e["type"] == "SESSION_UPDATED").count(),
                1,
                "{label}: reset must emit 1 SESSION_UPDATED: {evs:?}"
            );
        }
        drop(_planning);
        super::super::exit_confirm::clear_for_test(&state);
    }
}
