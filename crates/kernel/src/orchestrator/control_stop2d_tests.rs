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
        let opts = super::super::dispatch::DispatchOptions {
            run_id: "run-sync-approve".into(),
            caller: super::super::stopping::Caller::Sync,
            ..Default::default()
        };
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
            caller: super::super::stopping::Caller::Sync,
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
            caller: super::super::stopping::Caller::Sync,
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

// ============================================================================
// ACCSTOP2D independent attack & mutation-coverage tests
// ============================================================================

/// Q1: Concurrent stress test across multiple sessions — simultaneous `stop_session` (which calls
/// `stopping::in_memory_work` inside the SQLite `BEGIN IMMEDIATE` write transaction), planning
/// (`UnderWay::begin`/`over`), and run/runtime registration — using a Barrier + JoinSet completion
/// signal (no sleeps) to verify no lock-order deadlock or hang.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn acc2d_q1_concurrent_stop_dispatch_planning_no_deadlock() {
    let (_dir, state) = super::super::exit_confirm::test_state("acc2d-q1-concurrent");
    let mut sids = Vec::new();
    for _ in 0..4 {
        let sid = stop2d_session(&state).await;
        set_status(&state, &sid, "EXECUTING").await;
        sids.push(sid);
    }
    let barrier = Arc::new(tokio::sync::Barrier::new(sids.len() * 3));
    let mut set = tokio::task::JoinSet::new();

    for (idx, sid) in sids.iter().cloned().enumerate() {
        // Task A: repeated stop_session clicks
        {
            let st = state.clone();
            let sid = sid.clone();
            let b = barrier.clone();
            set.spawn(async move {
                b.wait().await;
                for _ in 0..10 {
                    let _ = stop_session(&st, &sid).await.unwrap();
                }
            });
        }
        // Task B: repeated planning UnderWay::begin + DB PLANNING write + over
        {
            let st = state.clone();
            let sid = sid.clone();
            let b = barrier.clone();
            set.spawn(async move {
                b.wait().await;
                for _ in 0..10 {
                    let p = super::super::planning::UnderWay::begin(&st, &sid);
                    set_status(&st, &sid, "PLANNING").await;
                    p.over().await;
                }
            });
        }
        // Task C: repeated registry run + runtime insert/remove + DB EXECUTING write
        {
            let st = state.clone();
            let sid = sid.clone();
            let b = barrier.clone();
            set.spawn(async move {
                b.wait().await;
                for round in 0..10 {
                    let rid = format!("run-acc2d-q1-{idx}-{round}");
                    let tid = format!("thr-acc2d-q1-{idx}-{round}");
                    let rt = Arc::new(Runtime::test_runtime(&tid, &sid));
                    st.orchestrator.registry().add_runtime(rt.clone());
                    let _ctl = insert_open_run_for_test(&st, &sid, &rid);
                    set_status(&st, &sid, "EXECUTING").await;
                    st.orchestrator.registry().drop_runtime(&rt);
                    st.orchestrator.registry().remove(&rid);
                }
            });
        }
    }

    tokio::time::timeout(Duration::from_secs(30), async {
        while let Some(res) = set.join_next().await {
            res.expect("concurrent task must not panic");
        }
    })
    .await
    .expect("concurrent stop + planning + dispatch must not deadlock or hang");

    super::super::exit_confirm::clear_for_test(&state);
}

/// Q2 (fixed): `tell_not_started` records the start in `not_started` on `Record::Stop` and merges into
/// `stop:<sid>.json` with a real stop click. When DB is busy:
/// - the pre-existing `PREPARING` run is settled directly as `INTERRUPTED` + `cancelled` + `settled`
///   + `summary: NOT_STARTED` (matching `dispatch::not_started`);
/// - the real click's `idle: true` still resets `planStatus` to `IDLE`;
/// - conversation has exactly 2 `SYSTEM_EVENT` messages in order (`STOPPED`, `NOT_STARTED`), with
///   NO extra `"恢复检查"` message.
#[tokio::test(flavor = "multi_thread")]
async fn tell_not_started_merges_with_real_stop_and_settles_preparing_run_without_recovery_message() {
    let (data, state) = super::super::exit_confirm::test_state("acc2d-q2-merge");
    let sid = stop2d_session(&state).await;
    let sid_db = sid.clone();
    state
        .db
        .call(move |conn| {
            conn.busy_timeout(Duration::ZERO)?;
            conn.execute("UPDATE sessions SET plan_status = 'EXECUTING' WHERE id = ?", [&sid_db])?;
            super::super::runs::save_run(conn, "run-acc2d-q2-auto", &json!({"sessionId": sid_db, "phase": "PREPARING", "threadIds": []}))?;
            Ok(())
        })
        .await
        .unwrap();

    let _ctl = insert_open_run_for_test(&state, &sid, "run-acc2d-q2-active");
    let other = crate::db::open_database(&data).unwrap().conn;
    other.execute_batch("BEGIN IMMEDIATE").unwrap();

    // 1. Real stop click queues `msg_stop_*` with `idle: true`.
    let h = stop_session(&state, &sid).await.unwrap();
    assert!(h.stopped && !h.stored);

    // 2. Intercepted auto-start calls `tell_not_started` for `run-acc2d-q2-auto` while DB is still busy.
    let stored_ns = super::super::stopping::tell_not_started(&state, &sid, "run-acc2d-q2-auto").await;
    assert!(!stored_ns);

    // Verify both clicks merged in the single stop file with distinct `idle` flags.
    assert!(super::super::late::has_pending_idle_stop(&data, &sid));

    other.execute_batch("COMMIT").unwrap();
    let stop_path = super::super::late::file_named(&data, &format!("stop:{sid}"));
    tokio::time::timeout(Duration::from_secs(15), async {
        while stop_path.exists() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("merged stop file must replay");

    assert_eq!(status_of(&state, &sid).await, "IDLE", "real click's idle reset must still take effect");
    let run = state.db.call(|conn| super::super::runs::get_run(conn, "run-acc2d-q2-auto")).await.unwrap().unwrap();
    assert_eq!(run["phase"], json!("INTERRUPTED"), "not_started run must be marked INTERRUPTED directly");
    assert_eq!(run["cancelled"], json!(true), "not_started run must be marked cancelled");
    assert_eq!(run["settled"], json!(true), "not_started run must be marked settled");
    assert_eq!(run["summary"], json!(super::super::stopping::NOT_STARTED));

    let msgs = system_messages(&state, &sid).await;
    assert_eq!(msgs.len(), 2, "must have exactly STOPPED + NOT_STARTED, no extra recovery message: {msgs:?}");
    assert_eq!(msgs[0]["content"], STOPPED, "real stop message must come first");
    assert_eq!(msgs[1]["content"], super::super::stopping::NOT_STARTED, "not_started must come second");
    super::super::exit_confirm::clear_for_test(&state);
}

/// Q3 (fixed, invariant 丁):
/// Typing "确认方案" in chat runs in the background (`chat::orchestrate` -> `confirm_plan` ->
/// `approve::approve_as(..., Caller::Background)`). When overtaken at `approve.rs:216` (before
/// `record_approval`):
/// - conversation persists exactly 1 `SYSTEM_EVENT` (`NOT_STARTED`, with an id of this one attempt);
/// - `MESSAGE_ADDED` is emitted exactly once;
/// - the pending plan card stays `PENDING` and carries `notBegun.why` (same shape as `take_back`).
#[tokio::test(flavor = "multi_thread")]
async fn typed_confirm_plan_overtaken_before_record_persists_one_notice_and_marks_card() {
    let (_dir, state) = super::super::exit_confirm::test_state("acc2d-q3-typed-confirm");
    state.cli_store.write().unwrap().push(json!({
        "id": "claude",
        "displayName": "Claude",
        "installed": true,
        "executablePath": "claude",
        "kind": "cli",
        "availableModels": ["claude-sonnet-4-5"]
    }));
    let repo_root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap().parent().unwrap().to_string_lossy().into_owned();
    let ws = repo_root.clone();
    let sid = state
        .db
        .call(move |conn| {
            let session = crate::repo::create_session(
                conn,
                crate::repo::NewSession {
                    title: Some("stop2d-typed-confirm".into()),
                    workspace_path: Some(ws.clone()),
                    supervisor_agent_id: None,
                    require_plan_approval: None,
                },
                &ws,
                "claude",
            )?;
            Ok(session["id"].as_str().unwrap().to_string())
        })
        .await
        .unwrap();

    // Seed a pending plan card with one executable task.
    let sid_db = sid.clone();
    let card_id = state
        .db
        .call(move |conn| {
            let origin = super::super::store::add_message(conn, &sid_db, ("user", "指挥官"), "USER_TEXT", "实现功能")?;
            let card = super::super::store::add_message(conn, &sid_db, ("claude", "Claude"), "PLAN_APPROVAL_CARD", "# 方案")?;
            let plan = json!({
                "planId": "plan-acc2d-typed",
                "status": "PENDING",
                "originMessageId": origin["id"],
                "originalGoal": "实现功能",
                "attachmentIds": [],
                "planMarkdown": "# 方案",
                "proposedTasks": [{"id": "t1", "agentId": "claude", "title": "task 1", "executionSpec": "do work"}],
                "revisionCount": 0,
                "feedbackHistory": []
            });
            let patch = super::super::store::MessagePatch { plan_payload: Some(plan), ..Default::default() };
            super::super::store::update_message(conn, card["id"].as_str().unwrap(), patch)?;
            super::super::store::set_status(conn, &sid_db, "AWAITING_PLAN_APPROVAL", None)?;
            Ok(card["id"].as_str().unwrap().to_string())
        })
        .await
        .unwrap();

    // Compute the valid `shown` digest for this card so `shown::check_plan` passes and reaches `approve.rs:216`.
    let card_view = super::super::shown::plan_card(&state, &sid, "plan-acc2d-typed", Some(&card_id), &Value::Null).await.unwrap();
    let shown = card_view["digest"].as_str().unwrap().to_string();

    // Simulate `spawn_directive`: capture `Asked::now`, then stop arrives before `approve` finishes.
    let asked = super::super::stopping::Asked::now(&state, &sid);
    let h = stop_session(&state, &sid).await.unwrap();
    assert!(!h.stopped && h.stored);

    let mut events = state.hub.tap_for_test();
    let req = super::super::plans::UserRequest { content: "确认方案".into(), shown: Some(shown), ..Default::default() };
    let res =
        super::super::stopping::on_behalf(asked, super::super::chat::orchestrate(&state, &sid, req, Vec::new(), "msg-user-confirm")).await;

    assert_eq!(res, Err(super::super::stopping::NOT_STARTED.to_string()));
    let msgs = system_messages(&state, &sid).await;
    assert_eq!(msgs.len(), 1, "must persist exactly 1 SYSTEM_EVENT: {msgs:?}");
    assert_eq!(msgs[0]["content"], super::super::stopping::NOT_STARTED);
    let of_this_run = format!("{}run_plan-acc2d-typed_", super::super::stopping::NOT_STARTED_CLICK);
    assert!(msgs[0]["id"].as_str().unwrap().starts_with(&of_this_run), "{msgs:?}");

    let evs = drain(&mut events);
    assert_eq!(
        evs.iter().filter(|e| e["type"] == "MESSAGE_ADDED" && e["message"]["content"] == super::super::stopping::NOT_STARTED).count(),
        1,
        "must emit MESSAGE_ADDED once: {evs:?}"
    );
    assert!(evs.iter().any(|e| e["type"] == "MESSAGE_UPDATED" && e["message"]["id"] == card_id), "must emit MESSAGE_UPDATED for card");

    let cid = card_id.clone();
    let card_after = state.db.call(move |conn| crate::repo::get_message(conn, &cid)).await.unwrap().unwrap();
    assert_eq!(card_after["planPayload"]["status"], json!("PENDING"));
    assert_eq!(card_after["planPayload"][super::super::take_back::NOT_BEGUN]["why"], json!(super::super::stopping::NOT_STARTED));
    super::super::exit_confirm::clear_for_test(&state);
}

/// Q4: Real-path check for MCP subprocess window — main kernel cannot see subprocess memory,
/// relies on DB `PREPARING` run written at `dispatch.rs:229` before `EXECUTING` at `dispatch.rs:338`.
/// (a) Replay before subprocess writes `PREPARING` only clears old stale status; subprocess then writes
///     `PREPARING` + `EXECUTING` and survives.
/// (b) Replay after subprocess writes `PREPARING` + `EXECUTING` sees `works_on == true` and preserves `EXECUTING`.
#[tokio::test(flavor = "multi_thread")]
async fn acc2d_q4_mcp_subprocess_window_before_and_after_preparing_write() {
    // (a) Replay happens before subprocess writes PREPARING (so subprocess has not set EXECUTING yet).
    {
        let (_data, state) = super::super::exit_confirm::test_state("acc2d-q4-mcp-before");
        let sid = stop2d_session(&state).await;
        set_status(&state, &sid, "EXECUTING").await;
        let rec = super::super::late::Record::Stop {
            session_id: sid.clone(),
            clicks: vec![super::super::late::Click::silent_idle(&sid, crate::util::now_ms())],
            runs: vec![],
            not_started: vec![],
        };
        let st = state.clone();
        let _ = state.db.call(move |conn| super::super::late::put_live(conn, &rec, &st)).await.unwrap();
        assert_eq!(status_of(&state, &sid).await, "IDLE");

        // Subprocess then persists PREPARING and sets EXECUTING (dispatch.rs:229 -> 338).
        let sid_db = sid.clone();
        state
            .db
            .call(move |conn| {
                super::super::runs::save_run(conn, "run-mcp-sub-1", &json!({"sessionId": sid_db, "phase": "PREPARING", "threadIds": []}))?;
                super::super::store::set_status(conn, &sid_db, "EXECUTING", Some(0.0))?;
                Ok(())
            })
            .await
            .unwrap();
        assert_eq!(status_of(&state, &sid).await, "EXECUTING");
        super::super::exit_confirm::clear_for_test(&state);
    }

    // (b) Subprocess wrote PREPARING + EXECUTING before replay runs (main kernel memory is empty).
    {
        let (data, state) = super::super::exit_confirm::test_state("acc2d-q4-mcp-after");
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

        // Subprocess commits PREPARING + EXECUTING before replay gets the write lock.
        super::super::runs::save_run(&other, "run-mcp-sub-2", &json!({"sessionId": sid, "phase": "PREPARING", "threadIds": []})).unwrap();
        other.execute("UPDATE sessions SET plan_status = 'EXECUTING' WHERE id = ?", [&sid]).unwrap();
        other.execute_batch("COMMIT").unwrap();

        let stop_path = super::super::late::file_named(&data, &format!("stop:{sid}"));
        tokio::time::timeout(Duration::from_secs(15), async {
            while stop_path.exists() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("replay must finish");
        assert_eq!(status_of(&state, &sid).await, "EXECUTING", "MCP PREPARING run must protect EXECUTING");
        super::super::exit_confirm::clear_for_test(&state);
    }
}

/// Q5: Non-silent stop click (with "已紧急终止..." message) stored late while DB is busy:
/// (a) User immediately sends a new message & starts planning -> replay keeps `PLANNING` and inserts
///     "已紧急终止..." ordered BEFORE the new user message.
/// (b) Unattended "start now" starts planning WITHOUT a new `USER_TEXT` -> `write_with` checks
///     `in_memory_work` and keeps `PLANNING`.
#[tokio::test(flavor = "multi_thread")]
async fn acc2d_q5_non_silent_stop_late_replay_preserves_new_planning_and_order() {
    // (a) New user message + planning
    {
        let (data, state) = super::super::exit_confirm::test_state("acc2d-q5-new-msg");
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
        let _ctl = insert_open_run_for_test(&state, &sid, "run-acc2d-q5-a");
        let other = crate::db::open_database(&data).unwrap().conn;
        other.execute_batch("BEGIN IMMEDIATE").unwrap();

        let h = stop_session(&state, &sid).await.unwrap();
        assert!(h.stopped && !h.stored);

        // User sends a new message and begins planning before DB unlocks.
        let planning = super::super::planning::UnderWay::begin(&state, &sid);
        let newer_ts = crate::util::now_ms() + 1000;
        other
            .execute(
                "INSERT INTO messages (id, session_id, sender_id, sender_name, type, content, timestamp) VALUES ('msg_q5_new', ?1, 'user', '指挥官', 'USER_TEXT', '新需求', ?2)",
                rusqlite::params![&sid, newer_ts],
            )
            .unwrap();
        other.execute("UPDATE sessions SET plan_status = 'PLANNING' WHERE id = ?", [&sid]).unwrap();
        other.execute_batch("COMMIT").unwrap();

        let stop_path = super::super::late::file_named(&data, &format!("stop:{sid}"));
        tokio::time::timeout(Duration::from_secs(15), async {
            while stop_path.exists() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("non-silent stop must replay");

        assert_eq!(status_of(&state, &sid).await, "PLANNING", "new planning must not be wiped to IDLE");
        let sid_m = sid.clone();
        let all = state.db.call(move |conn| crate::repo::list_messages(conn, &sid_m)).await.unwrap();
        assert_eq!(all.len(), 2, "{all:?}");
        assert_eq!(all[0]["content"], STOPPED, "stop message must appear before the new user message");
        assert_eq!(all[1]["content"], "新需求");
        set_status(&state, &sid, "AWAITING_PLAN_APPROVAL").await;
        planning.over().await;
        super::super::exit_confirm::clear_for_test(&state);
    }

    // (b) Unattended planning (no new USER_TEXT) after non-silent stop queued
    {
        let (data, state) = super::super::exit_confirm::test_state("acc2d-q5-unattended");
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
        let _ctl = insert_open_run_for_test(&state, &sid, "run-acc2d-q5-b");
        let other = crate::db::open_database(&data).unwrap().conn;
        other.execute_batch("BEGIN IMMEDIATE").unwrap();

        let h = stop_session(&state, &sid).await.unwrap();
        assert!(h.stopped && !h.stored);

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
        .expect("non-silent stop must replay");

        assert_eq!(status_of(&state, &sid).await, "PLANNING", "write_with must check in_memory_work on non-silent click");
        assert_eq!(system_messages(&state, &sid).await.len(), 1);
        set_status(&state, &sid, "AWAITING_PLAN_APPROVAL").await;
        planning.over().await;
        super::super::exit_confirm::clear_for_test(&state);
    }
}

/// Q6: When a pending `Record::Stop` is stored first by `in_order` (while storing a `Record::Plan`),
/// `tell_stop` emits `MESSAGE_ADDED` once; when the stop's own `later()` retries afterwards it sees
/// `Check::Stored` (`done.new == false`) and emits 0 duplicate events.
#[tokio::test(flavor = "multi_thread")]
async fn acc2d_q6_in_order_plan_emits_stop_once_and_later_emits_zero() {
    let (data, state) = super::super::exit_confirm::test_state("acc2d-q6-inorder");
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
    let (_pid, _rx) = state.orchestrator.start_planner(&sid);
    let mut events = state.hub.tap_for_test();
    let other = crate::db::open_database(&data).unwrap().conn;
    other.execute_batch("BEGIN IMMEDIATE").unwrap();

    let h = stop_session(&state, &sid).await.unwrap();
    assert!(h.stopped && !h.stored);

    // Unlock DB and immediately store a `Record::Plan` via `late::store` so `in_order` stores the stop first.
    other.execute_batch("COMMIT").unwrap();
    let payload = json!({
        "planId": "plan-acc2d-q6",
        "status": "PENDING",
        "planMarkdown": "# plan",
        "proposedTasks": [],
        "revisionCount": 0,
        "feedbackHistory": []
    });
    let plan_rec = super::super::late::plan(&sid, ("claude", "Claude"), None, "msg_plan_q6", &payload, None);
    let _ = super::super::late::store(&state, plan_rec, |tx, rec| super::super::late::put(tx, rec)).await.unwrap();

    let stop_path = super::super::late::file_named(&data, &format!("stop:{sid}"));
    tokio::time::timeout(Duration::from_secs(15), async {
        while stop_path.exists() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("stop file must be cleaned up by later()");

    let evs = drain(&mut events);
    let stop_added: Vec<&Value> = evs.iter().filter(|e| e["type"] == "MESSAGE_ADDED" && e["message"]["content"] == STOPPED).collect();
    assert_eq!(stop_added.len(), 1, "stop message must be emitted exactly once across in_order + later: {evs:?}");
    super::super::exit_confirm::clear_for_test(&state);
}

/// Q8: Under `PRAGMA journal_mode = DELETE` + external `BEGIN EXCLUSIVE` (read failure),
/// clicking stop 5 times queues once (`stored: false`), short-circuits clicks 2..=5 via
/// `has_pending_idle_stop` (`stored: true`), and upon unlock resets stale `EXECUTING` to `IDLE`
/// with 0 messages, 1 `SESSION_UPDATED`, and removes the pending stop file.
#[tokio::test(flavor = "multi_thread")]
async fn acc2d_q8_read_failure_five_clicks_settles_cleanly() {
    let (data, state) = super::super::exit_confirm::test_state("acc2d-q8-5clicks");
    let sid = stop2d_session(&state).await;
    let sid_db = sid.clone();
    state
        .db
        .call(move |conn| {
            conn.busy_timeout(Duration::ZERO)?;
            conn.execute_batch("PRAGMA journal_mode = DELETE;")?;
            conn.execute("UPDATE sessions SET plan_status = 'EXECUTING' WHERE id = ?", [&sid_db])?;
            Ok(())
        })
        .await
        .unwrap();
    let mut events = state.hub.tap_for_test();
    let other = rusqlite::Connection::open(data.join("history.db")).unwrap();
    other.busy_timeout(Duration::ZERO).unwrap();
    other.execute_batch("BEGIN EXCLUSIVE").unwrap();

    let h1 = stop_session(&state, &sid).await.unwrap();
    assert!(!h1.stopped && !h1.stored, "first click queues: {h1:?}");
    for i in 2..=5 {
        let hi = stop_session(&state, &sid).await.unwrap();
        assert!(!hi.stopped && hi.stored, "click {i} short-circuits: {hi:?}");
    }

    other.execute_batch("COMMIT").unwrap();
    drop(other);

    let stop_path = super::super::late::file_named(&data, &format!("stop:{sid}"));
    tokio::time::timeout(Duration::from_secs(15), async {
        while stop_path.exists() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("pending stop file must be removed after unlock");

    assert_eq!(status_of(&state, &sid).await, "IDLE");
    assert!(system_messages(&state, &sid).await.is_empty());
    let evs = drain(&mut events);
    assert_eq!(evs.iter().filter(|e| e["type"] == "SESSION_UPDATED").count(), 1, "{evs:?}");
    assert_eq!(evs.iter().filter(|e| e["type"] == "MESSAGE_ADDED").count(), 0, "{evs:?}");
    super::super::exit_confirm::clear_for_test(&state);
}

/// Q9: Additional positive paths matching baseline 2c794184:
/// (1) Real stop while DB is busy -> returns `stored: false`, after unlock emits
///     `["MESSAGE_ADDED", "SESSION_UPDATED", "AGENTS_UPDATED"]` with `STOPPED` content.
/// (2) After a stop, a fresh approval (`Asked::now` after the stop) is NOT overtaken by the earlier stop.
#[tokio::test(flavor = "multi_thread")]
async fn acc2d_q9_additional_positive_paths_match_baseline() {
    // (1) Real stop while DB busy -> exact post-unlock event sequence
    {
        let (data, state) = super::super::exit_confirm::test_state("acc2d-q9-busy-real");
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
        let _ctl = insert_open_run_for_test(&state, &sid, "run-acc2d-q9-busy");
        let mut events = state.hub.tap_for_test();
        let other = crate::db::open_database(&data).unwrap().conn;
        other.execute_batch("BEGIN IMMEDIATE").unwrap();

        let h = stop_session(&state, &sid).await.unwrap();
        assert!(h.stopped && !h.stored);
        assert!(drain(&mut events).is_empty(), "control::stop_session emits nothing before DB write");

        other.execute_batch("COMMIT").unwrap();
        let mut seq = Vec::new();
        tokio::time::timeout(Duration::from_secs(15), async {
            while let Some(ev) = events.recv().await {
                let kind = ev["type"].as_str().unwrap_or_default().to_string();
                seq.push(kind.clone());
                if kind == "AGENTS_UPDATED" {
                    break;
                }
            }
        })
        .await
        .expect("replayed stop must emit full event sequence");

        assert_eq!(seq, vec!["MESSAGE_ADDED", "SESSION_UPDATED", "AGENTS_UPDATED"]);
        let msgs = system_messages(&state, &sid).await;
        assert_eq!(msgs.len(), 1);
        assert_eq!(msgs[0]["content"], STOPPED);
        assert_eq!(status_of(&state, &sid).await, "IDLE");
        super::super::exit_confirm::clear_for_test(&state);
    }

    // (2) Stop followed immediately by a fresh approval request (epoch after stop is NOT overtaken)
    {
        let (_data, state) = super::super::exit_confirm::test_state("acc2d-q9-stop-then-approve");
        let sid = stop2d_session(&state).await;
        let _ctl = insert_open_run_for_test(&state, &sid, "run-acc2d-q9-old");
        let h = stop_session(&state, &sid).await.unwrap();
        assert!(h.stopped && h.stored);

        // Fresh Asked after the stop is not overtaken.
        let fresh = super::super::stopping::Asked::now(&state, &sid);
        let overtaken = super::super::stopping::on_behalf(fresh, async { super::super::stopping::overtaken(&state) }).await;
        assert!(!overtaken, "fresh approval after stop must not be overtaken");
        super::super::exit_confirm::clear_for_test(&state);
    }
}

/// Mutation coverage: `in_memory_work` checks worker, checks run, AND excludes runs stopped by this click;
/// `carry` and `in_order` pass live state; `tell_not_started` cancels PREPARING runs.
#[tokio::test(flavor = "multi_thread")]
async fn acc2d_mut_in_memory_work_and_live_wiring_guards() {
    // 1. Active worker in memory (no planner, no run, no DB run) prevents silent reset.
    {
        let (_data, state) = super::super::exit_confirm::test_state("acc2d-mut-worker");
        let sid = stop2d_session(&state).await;
        set_status(&state, &sid, "EXECUTING").await;
        let rt = Arc::new(Runtime::test_runtime("thr-mut-w", &sid));
        state.orchestrator.registry().add_runtime(rt.clone());
        let rec = super::super::late::Record::Stop {
            session_id: sid.clone(),
            clicks: vec![super::super::late::Click::silent_idle(&sid, crate::util::now_ms())],
            runs: vec![],
            not_started: vec![],
        };
        let st = state.clone();
        let _ = state.db.call(move |conn| super::super::late::put_live(conn, &rec, &st)).await.unwrap();
        assert_eq!(status_of(&state, &sid).await, "EXECUTING", "active worker must block idle reset");
        state.orchestrator.registry().drop_runtime(&rt);
        super::super::exit_confirm::clear_for_test(&state);
    }

    // 2. Active run in memory (no planner, no worker, no DB run) prevents silent reset.
    {
        let (_data, state) = super::super::exit_confirm::test_state("acc2d-mut-run");
        let sid = stop2d_session(&state).await;
        set_status(&state, &sid, "EXECUTING").await;
        let _ctl = insert_open_run_for_test(&state, &sid, "run-mut-live");
        let rec = super::super::late::Record::Stop {
            session_id: sid.clone(),
            clicks: vec![super::super::late::Click::silent_idle(&sid, crate::util::now_ms())],
            runs: vec![],
            not_started: vec![],
        };
        let st = state.clone();
        let _ = state.db.call(move |conn| super::super::late::put_live(conn, &rec, &st)).await.unwrap();
        assert_eq!(status_of(&state, &sid).await, "EXECUTING", "active run must block idle reset");
        state.orchestrator.registry().remove("run-mut-live");
        super::super::exit_confirm::clear_for_test(&state);
    }

    // 3. A run that is in `stopped` (e.g. Phase::Recording{wanted:true} claimed by this click) MUST be
    //    excluded by `in_memory_work` so the click still resets `EXECUTING` to `IDLE`.
    {
        let (_data, state) = super::super::exit_confirm::test_state("acc2d-mut-self-stopped");
        let sid = stop2d_session(&state).await;
        set_status(&state, &sid, "EXECUTING").await;
        let ctl = insert_open_run_for_test(&state, &sid, "run-mut-recording");
        let _rec_guard = ctl.stops.begin_recording().unwrap();
        assert_eq!(ctl.stops.stop(), super::super::stopping::Phase::Recording { wanted: true });
        assert!(!ctl.stops.stopped(), "Recording{{wanted:true}} is not Phase::Stopped yet");
        let said = super::super::store::text_message(&sid, ("system", "系统"), "SYSTEM_EVENT", STOPPED);
        let mut msg = crate::repo::message_value(said);
        msg["id"] = json!("msg_stop_mut_rec");
        let rec = super::super::late::Record::Stop {
            session_id: sid.clone(),
            clicks: vec![super::super::late::Click { message: msg, idle: true }],
            runs: vec!["run-mut-recording".into()],
            not_started: vec![],
        };
        let st = state.clone();
        let _ = state.db.call(move |conn| super::super::late::put_live(conn, &rec, &st)).await.unwrap();
        assert_eq!(status_of(&state, &sid).await, "IDLE", "self-stopped Recording run must not block IDLE reset");
        drop(_rec_guard);
        state.orchestrator.registry().remove("run-mut-recording");
        super::super::exit_confirm::clear_for_test(&state);
    }

    // 4. `carry` (direct DB write via `late::stop`) passes `live`: active `is_planning` survives.
    {
        let (_data, state) = super::super::exit_confirm::test_state("acc2d-mut-carry-live");
        let sid = stop2d_session(&state).await;
        let planning = super::super::planning::UnderWay::begin(&state, &sid);
        set_status(&state, &sid, "PLANNING").await;
        let stored =
            super::super::late::stop(&state, &sid, vec![super::super::late::Click::silent_idle(&sid, crate::util::now_ms())], vec![]).await;
        assert!(stored);
        assert_eq!(status_of(&state, &sid).await, "PLANNING", "carry must pass live to preserve PLANNING");
        set_status(&state, &sid, "AWAITING_PLAN_APPROVAL").await;
        planning.over().await;
        super::super::exit_confirm::clear_for_test(&state);
    }

    // 5. `in_order` (storing a `Record::Plan` while a silent stop file sits on disk) passes `live`:
    //    if `in_order` dropped `live`, it would wipe active `PLANNING` before `job` runs.
    {
        let (data, state) = super::super::exit_confirm::test_state("acc2d-mut-inorder-live");
        let sid = stop2d_session(&state).await;
        let planning = super::super::planning::UnderWay::begin(&state, &sid);
        set_status(&state, &sid, "PLANNING").await;
        let rec = super::super::late::Record::Stop {
            session_id: sid.clone(),
            clicks: vec![super::super::late::Click::silent_idle(&sid, crate::util::now_ms())],
            runs: vec![],
            not_started: vec![],
        };
        let path = super::super::late::file_named(&data, &format!("stop:{sid}"));
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, serde_json::to_vec(&rec).unwrap()).unwrap();

        let payload = json!({
            "planId": "plan-mut-inorder",
            "status": "PENDING",
            "planMarkdown": "# p",
            "proposedTasks": [],
            "revisionCount": 0,
            "feedbackHistory": []
        });
        let plan_rec = super::super::late::plan(&sid, ("claude", "Claude"), None, "msg_plan_mut_io", &payload, None);
        let sid_check = sid.clone();
        let status_seen_in_job = super::super::late::store(&state, plan_rec, move |tx, _rec| {
            Ok(crate::repo::get_session(tx, &sid_check)?.unwrap()["planStatus"].as_str().unwrap().to_string())
        })
        .await
        .unwrap();
        assert_eq!(status_seen_in_job, "PLANNING", "in_order must pass live so stop does not wipe PLANNING before job");
        set_status(&state, &sid, "AWAITING_PLAN_APPROVAL").await;
        planning.over().await;
        super::super::exit_confirm::clear_for_test(&state);
    }

    // 6. Direct `tell_not_started` cancels an uncancelled PREPARING run in DB.
    {
        let (_data, state) = super::super::exit_confirm::test_state("acc2d-mut-ns-runs");
        let sid = stop2d_session(&state).await;
        let sid_db = sid.clone();
        state
            .db
            .call(move |conn| {
                super::super::runs::save_run(
                    conn,
                    "run-mut-ns-prep",
                    &json!({"sessionId": sid_db, "phase": "PREPARING", "threadIds": []}),
                )?;
                Ok(())
            })
            .await
            .unwrap();
        assert!(super::super::stopping::tell_not_started(&state, &sid, "run-mut-ns-prep").await);
        let run = state.db.call(|conn| super::super::runs::get_run(conn, "run-mut-ns-prep")).await.unwrap().unwrap();
        assert_eq!(run["cancelled"], json!(true), "tell_not_started must end the PREPARING run as cancelled");
        super::super::exit_confirm::clear_for_test(&state);
    }

    // 7. No-op `carry` (already IDLE, silent click) emits 0 SESSION_UPDATED.
    {
        let (_data, state) = super::super::exit_confirm::test_state("acc2d-mut-noop-carry");
        let sid = stop2d_session(&state).await;
        assert_eq!(status_of(&state, &sid).await, "IDLE");
        let mut events = state.hub.tap_for_test();
        assert!(
            super::super::late::stop(&state, &sid, vec![super::super::late::Click::silent_idle(&sid, crate::util::now_ms())], vec![],)
                .await
        );
        assert!(drain(&mut events).is_empty(), "no-op carry must emit 0 events");
        super::super::exit_confirm::clear_for_test(&state);
    }
}
