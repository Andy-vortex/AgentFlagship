//! STOP2E tests: explicit `stopping::Caller`, typed-confirm & every real entry interception matrix,
//! and late-write vs non-busy item-for-item parity without spurious recovery messages.

use std::sync::Arc;
use std::time::Duration;

use serde_json::{Value, json};

use super::*;

/// A session on a Git project of its own, which is there as long as the first of the two is kept.
async fn test_session_with_repo(state: &Shared, title: &str, require_plan_approval: Option<bool>) -> (crate::util::TestDir, String) {
    state.cli_store.write().unwrap().push(json!({
        "id": "claude",
        "displayName": "Claude",
        "installed": true,
        "executablePath": "claude",
        "kind": "cli",
        "availableModels": ["claude-sonnet-4-5"]
    }));
    let project = super::super::local_run_tests::git_repo("stop2e-project").await;
    let ws = project.to_string_lossy().into_owned();
    let title = title.to_string();
    let sid = state
        .db
        .call(move |conn| {
            let session = crate::repo::create_session(
                conn,
                crate::repo::NewSession {
                    title: Some(title),
                    workspace_path: Some(ws.clone()),
                    supervisor_agent_id: None,
                    require_plan_approval,
                },
                &ws,
                "claude",
            )?;
            Ok(session["id"].as_str().unwrap().to_string())
        })
        .await
        .unwrap();
    (project, sid)
}

pub(super) async fn seed_pending_card(state: &Shared, sid: &str, plan_id: &str) -> (String, String) {
    let sid_db = sid.to_string();
    let pid = plan_id.to_string();
    let card_id = state
        .db
        .call(move |conn| {
            let origin = super::super::store::add_message(conn, &sid_db, ("user", "指挥官"), "USER_TEXT", "实现功能")?;
            let card = super::super::store::add_message(conn, &sid_db, ("claude", "Claude"), "PLAN_APPROVAL_CARD", "# 方案")?;
            let plan = json!({
                "planId": pid,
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
    let card_view = super::super::shown::plan_card(state, sid, plan_id, Some(&card_id), &Value::Null).await.unwrap();
    let shown = card_view["digest"].as_str().unwrap().to_string();
    (card_id, shown)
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

async fn status_of(state: &Shared, sid: &str) -> String {
    let sid = sid.to_string();
    state.db.call(move |conn| Ok(crate::repo::get_session(conn, &sid)?.unwrap()["planStatus"].as_str().unwrap().to_string())).await.unwrap()
}

fn drain(events: &mut tokio::sync::mpsc::UnboundedReceiver<Value>) -> Vec<Value> {
    std::iter::from_fn(|| events.try_recv().ok()).collect()
}

/// What `tell_not_started` puts down of a run.
fn unstarted_run(run_id: &str) -> super::super::stopping::Unstarted {
    super::super::stopping::Unstarted {
        notice: format!("{}{run_id}", super::super::stopping::NOT_STARTED_CLICK),
        run_id: Some(run_id.into()),
        card: None,
    }
}

/// Typed confirmation overtaken at `dispatch.rs:224` (after `record_approval` wrote `CARD_BEFORE`):
/// - persists exactly 1 `SYSTEM_EVENT` (`NOT_STARTED`) in conversation;
/// - emits `MESSAGE_ADDED` once;
/// - `take_back` returns the card to `PENDING` with `notBegun.why` (same shape as button approval);
/// - session returns to `AWAITING_PLAN_APPROVAL` and run is settled `notBegun`.
#[tokio::test(flavor = "multi_thread")]
async fn typed_confirm_plan_overtaken_at_dispatch_persists_one_notice_and_takes_back_card() {
    let (_dir, state) = super::super::exit_confirm::test_state("stop2e-typed-dispatch-224");
    let (_project, sid) = test_session_with_repo(&state, "typed-224", None).await;
    let (card_id, shown) = seed_pending_card(&state, &sid, "plan-typed-224").await;

    let pause = Arc::new(super::super::wrap_up::Pause {
        at: super::super::wrap_up::At::Approved,
        reached: tokio::sync::Notify::new(),
        go: tokio::sync::Notify::new(),
    });
    *state.orchestrator.registry().verdicts.pause.lock().unwrap() = Some(pause.clone());

    let asked = super::super::stopping::Asked::now(&state, &sid);
    let mut events = state.hub.tap_for_test();
    let st = state.clone();
    let sid_t = sid.clone();
    let req = super::super::plans::UserRequest { content: "确认方案".into(), shown: Some(shown), ..Default::default() };
    let handle = tokio::spawn(async move {
        super::super::stopping::on_behalf(asked, super::super::chat::orchestrate(&st, &sid_t, req, Vec::new(), "msg-u-224")).await
    });

    tokio::time::timeout(Duration::from_secs(15), pause.reached.notified()).await.expect("must reach At::Approved");
    *state.orchestrator.registry().verdicts.pause.lock().unwrap() = None;

    // Stop arrives AFTER `record_approval` (CARD_BEFORE is on the run) and BEFORE `dispatch::dispatch` registers the run.
    let h = stop_session(&state, &sid).await.unwrap();
    assert!(!h.stopped && h.stored);
    pause.go.notify_one();

    let res = tokio::time::timeout(Duration::from_secs(15), handle).await.expect("task must finish").unwrap();
    assert!(res.as_ref().is_err_and(|e| e.contains(super::super::stopping::NOT_STARTED)), "{res:?}");

    let msgs = system_messages(&state, &sid).await;
    assert_eq!(msgs.len(), 1, "typed confirm overtaken at dispatch.rs:224 must persist exactly 1 SYSTEM_EVENT: {msgs:?}");
    assert_eq!(msgs[0]["content"], super::super::stopping::NOT_STARTED);
    let of_this_run = format!("{}run_plan-typed-224_", super::super::stopping::NOT_STARTED_CLICK);
    assert!(msgs[0]["id"].as_str().unwrap().starts_with(&of_this_run), "{msgs:?}");

    let evs = drain(&mut events);
    assert_eq!(
        evs.iter().filter(|e| e["type"] == "MESSAGE_ADDED" && e["message"]["content"] == super::super::stopping::NOT_STARTED).count(),
        1,
        "must emit MESSAGE_ADDED once"
    );

    let cid = card_id.clone();
    let card_after = state.db.call(move |conn| crate::repo::get_message(conn, &cid)).await.unwrap().unwrap();
    assert_eq!(card_after["planPayload"]["status"], json!("PENDING"));
    assert_eq!(card_after["planPayload"][super::super::take_back::NOT_BEGUN]["why"], json!(super::super::stopping::NOT_STARTED));
    assert_eq!(status_of(&state, &sid).await, "AWAITING_PLAN_APPROVAL");
    super::super::exit_confirm::clear_for_test(&state);
}

/// Button approval (`Caller::Sync`) at BOTH interception points (`approve.rs:216` and `dispatch.rs:224`):
/// synchronous response carries `NOT_STARTED` and conversation gets ZERO `SYSTEM_EVENT` messages.
#[tokio::test(flavor = "multi_thread")]
async fn button_approval_sync_caller_overtaken_at_216_and_224_writes_zero_conversation_messages() {
    // Point 216: before `record_approval`
    {
        let (_dir, state) = super::super::exit_confirm::test_state("stop2e-btn-216");
        let (_project, sid) = test_session_with_repo(&state, "btn-216", None).await;
        let (card_id, shown) = seed_pending_card(&state, &sid, "plan-btn-216").await;

        let asked = super::super::stopping::Asked::now(&state, &sid);
        let _ = stop_session(&state, &sid).await.unwrap();
        let mut events = state.hub.tap_for_test();
        let req = json!({"planId": "plan-btn-216", "messageId": card_id, "revisionCount": 0, "shown": shown});
        let res = super::super::stopping::on_behalf(
            asked,
            super::super::approve::approve_as(&state, &sid, &req, super::super::stopping::Caller::Sync),
        )
        .await;
        assert_eq!(res.unwrap_err().message, super::super::stopping::NOT_STARTED);
        assert!(system_messages(&state, &sid).await.is_empty(), "sync button approval at 216 must write 0 SYSTEM_EVENT");
        assert!(!drain(&mut events).iter().any(|e| e["type"] == "MESSAGE_ADDED"));
        super::super::exit_confirm::clear_for_test(&state);
    }

    // Point 224: after `record_approval` (paused at `At::Approved`)
    {
        let (_dir, state) = super::super::exit_confirm::test_state("stop2e-btn-224");
        let (_project, sid) = test_session_with_repo(&state, "btn-224", None).await;
        let (card_id, shown) = seed_pending_card(&state, &sid, "plan-btn-224").await;

        let pause = Arc::new(super::super::wrap_up::Pause {
            at: super::super::wrap_up::At::Approved,
            reached: tokio::sync::Notify::new(),
            go: tokio::sync::Notify::new(),
        });
        *state.orchestrator.registry().verdicts.pause.lock().unwrap() = Some(pause.clone());

        let asked = super::super::stopping::Asked::now(&state, &sid);
        let mut events = state.hub.tap_for_test();
        let st = state.clone();
        let sid_t = sid.clone();
        let req = json!({"planId": "plan-btn-224", "messageId": card_id.clone(), "revisionCount": 0, "shown": shown});
        let handle = tokio::spawn(async move {
            super::super::stopping::on_behalf(
                asked,
                super::super::approve::approve_as(&st, &sid_t, &req, super::super::stopping::Caller::Sync),
            )
            .await
        });
        tokio::time::timeout(Duration::from_secs(15), pause.reached.notified()).await.expect("must reach At::Approved");
        *state.orchestrator.registry().verdicts.pause.lock().unwrap() = None;

        let _ = stop_session(&state, &sid).await.unwrap();
        pause.go.notify_one();

        let err = tokio::time::timeout(Duration::from_secs(15), handle).await.unwrap().unwrap().unwrap_err();
        assert!(err.message.contains(super::super::stopping::NOT_STARTED), "{}", err.message);
        assert!(system_messages(&state, &sid).await.is_empty(), "sync button approval at 224 must write 0 SYSTEM_EVENT");
        assert!(!drain(&mut events).iter().any(|e| e["type"] == "MESSAGE_ADDED"));
        let cid = card_id.clone();
        let card_after = state.db.call(move |conn| crate::repo::get_message(conn, &cid)).await.unwrap().unwrap();
        assert_eq!(card_after["planPayload"]["status"], json!("PENDING"));
        assert_eq!(card_after["planPayload"][super::super::take_back::NOT_BEGUN]["why"], json!(super::super::stopping::NOT_STARTED));
        super::super::exit_confirm::clear_for_test(&state);
    }
}

/// Real entry tests for `@member` (`chat::orchestrate` -> `mention::dispatch`),
/// MCP `dispatch_worker` (`mcp::tools::dispatch_worker`), and `recovery_ops::confirm`.
#[tokio::test(flavor = "multi_thread")]
async fn real_entries_mention_mcp_and_recovery_confirm_respect_caller_mode_when_overtaken() {
    // 1. Real `@member` via `chat::orchestrate` -> `mention::dispatch` -> `dispatch.rs:224` (Background)
    {
        let (_dir, state) = super::super::exit_confirm::test_state("stop2e-real-mention");
        let (_project, sid) = test_session_with_repo(&state, "real-mention", None).await;
        let asked = super::super::stopping::Asked::now(&state, &sid);
        let _ = stop_session(&state, &sid).await.unwrap();
        let mut events = state.hub.tap_for_test();

        let req = super::super::plans::UserRequest { content: "@claude 检查一下 README".into(), ..Default::default() };
        let res = super::super::stopping::on_behalf(asked, super::super::chat::orchestrate(&state, &sid, req, Vec::new(), "msg-m-1")).await;
        assert_eq!(res, Err(super::super::stopping::NOT_STARTED.to_string()));
        let msgs = system_messages(&state, &sid).await;
        assert_eq!(msgs.len(), 1, "real @member overtaken must persist 1 SYSTEM_EVENT: {msgs:?}");
        assert_eq!(msgs[0]["content"], super::super::stopping::NOT_STARTED);
        assert_eq!(drain(&mut events).iter().filter(|e| e["type"] == "MESSAGE_ADDED").count(), 1);
        assert_eq!(status_of(&state, &sid).await, "IDLE");
        super::super::exit_confirm::clear_for_test(&state);
    }

    // 2. Real `mcp::tools::dispatch_worker` (Sync) -> 0 conversation messages
    {
        let (_dir, state) = super::super::exit_confirm::test_state("stop2e-real-mcp");
        let (_project, sid) = test_session_with_repo(&state, "real-mcp", Some(false)).await;
        let asked = super::super::stopping::Asked::now(&state, &sid);
        let _ = stop_session(&state, &sid).await.unwrap();
        let mut events = state.hub.tap_for_test();

        let args = json!({
            "agent_id": "claude",
            "task_title": "check",
            "execution_spec": "do work",
            "target_files": []
        });
        let err = super::super::stopping::on_behalf(asked, crate::mcp::tools::dispatch_worker(&state, &args, &sid)).await.unwrap_err();
        assert_eq!(err.message, super::super::stopping::NOT_STARTED);
        assert!(system_messages(&state, &sid).await.is_empty(), "MCP sync caller must write 0 SYSTEM_EVENT");
        assert!(!drain(&mut events).iter().any(|e| e["type"] == "MESSAGE_ADDED"));
        super::super::exit_confirm::clear_for_test(&state);
    }

    // 3. Real `recovery_ops::confirm` overtaken at `recovery_ops.rs:311` (Sync) -> 0 conversation messages
    {
        let (_dir, state) = super::super::exit_confirm::test_state("stop2e-real-recovery");
        state.cli_store.write().unwrap().push(json!({
            "id": "claude",
            "displayName": "Claude",
            "installed": true,
            "executablePath": "claude",
            "kind": "cli",
            "availableModels": ["claude-sonnet-4-5"]
        }));
        let repo = super::super::git_silence_tests::git_project("stop2e-rec-repo").await;
        let ws = repo.to_string_lossy().into_owned();
        let sid = state
            .db
            .call(move |conn| {
                let session = crate::repo::create_session(
                    conn,
                    crate::repo::NewSession {
                        title: Some("real-recovery".into()),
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
        let (card_id, shown) = seed_pending_card(&state, &sid, "plan-rec-311").await;
        let pause = Arc::new(super::super::wrap_up::Pause {
            at: super::super::wrap_up::At::Approved,
            reached: tokio::sync::Notify::new(),
            go: tokio::sync::Notify::new(),
        });
        *state.orchestrator.registry().verdicts.pause.lock().unwrap() = Some(pause.clone());
        let st = state.clone();
        let sid_t = sid.clone();
        let req = json!({"planId": "plan-rec-311", "messageId": card_id, "revisionCount": 0, "shown": shown});
        let app_task = tokio::spawn(async move {
            let _ = super::super::approve::approve_as(&st, &sid_t, &req, super::super::stopping::Caller::Sync).await;
        });
        tokio::time::timeout(Duration::from_secs(15), pause.reached.notified()).await.expect("must reach At::Approved");
        *state.orchestrator.registry().verdicts.pause.lock().unwrap() = None;
        // Stop so `dispatch` does not start a worker, then release and convert the run to an interrupted resumable run.
        let _ = stop_session(&state, &sid).await.unwrap();
        pause.go.notify_one();
        let _ = tokio::time::timeout(Duration::from_secs(15), app_task).await;

        let run_id = "run_plan-rec-311";
        let sid_db = sid.clone();
        let (rev, orig_sha) = state
            .db
            .call(move |conn| {
                let card =
                    crate::repo::list_messages(conn, &sid_db)?.into_iter().find(|m| m["planPayload"]["planId"] == "plan-rec-311").unwrap();
                let mut run = super::super::runs::get_run(conn, run_id)?.unwrap();
                let mut plan = card["planPayload"].clone();
                plan["status"] = json!("APPROVED");
                plan["runId"] = json!(run_id);
                plan["proposedTasks"] = run["tasks"].clone();
                if let Some(m) = plan.as_object_mut() {
                    m.remove(super::super::take_back::NOT_BEGUN);
                }
                super::super::store::update_message(
                    conn,
                    card["id"].as_str().unwrap(),
                    super::super::store::MessagePatch { plan_payload: Some(plan), ..Default::default() },
                )?;
                run["phase"] = json!("INTERRUPTED");
                run["interruptedPhase"] = json!("PREPARING");
                run["settled"] = json!(true);
                run["cancelled"] = json!(false);
                run["attempts"] = json!([]);
                if let Some(m) = run.as_object_mut() {
                    m.remove(super::super::take_back::NOT_BEGUN);
                    m.remove(super::super::take_back::CARD_BEFORE);
                }
                crate::repo::write_setting(conn, &super::super::runs::run_key(run_id), &run)?;
                Ok((run["revision"].clone(), run["originalSha"].clone()))
            })
            .await
            .unwrap();

        let asked = super::super::stopping::Asked::now(&state, &sid);
        let _ = stop_session(&state, &sid).await.unwrap();
        let mut events = state.hub.tap_for_test();

        let err = super::super::stopping::on_behalf(
            asked,
            super::super::recovery_ops::confirm(
                &state,
                &sid,
                run_id,
                &json!({"action": "resume", "revision": rev, "expectedSha": orig_sha, "idempotencyKey": "idem-rec-311"}),
            ),
        )
        .await
        .unwrap_err();
        assert_eq!(err.message, super::super::stopping::NOT_STARTED);
        assert!(system_messages(&state, &sid).await.is_empty(), "recovery_ops::confirm sync caller must write 0 SYSTEM_EVENT");
        assert!(!drain(&mut events).iter().any(|e| e["type"] == "MESSAGE_ADDED"));
        super::super::exit_confirm::clear_for_test(&state);
    }
}

/// Invariant 丁 item-for-item parity: running the exact same overtaken auto-start scenario with
/// (a) a free DB and (b) a busy DB that replays via `later()` produces identical:
/// - conversation messages (count, type, senderName, content, deterministic id),
/// - run record (`phase`, `cancelled`, `settled`, `summary`),
/// - session `planStatus`.
#[tokio::test(flavor = "multi_thread")]
async fn not_started_busy_vs_non_busy_outcomes_match_item_for_item() {
    async fn run_case(tag: &str, busy: bool) -> (Vec<(String, String, String, String)>, (Value, Value, Value, Value), String) {
        let (data, state) = super::super::exit_confirm::test_state(tag);
        let (_project, sid) = test_session_with_repo(&state, tag, Some(false)).await;
        let run_id = "run-parity-auto";
        let sid_db = sid.clone();
        state
            .db
            .call(move |conn| {
                conn.busy_timeout(Duration::ZERO)?;
                super::super::runs::save_run(
                    conn,
                    run_id,
                    &json!({"sessionId": sid_db, "phase": "PREPARING", "threadIds": [], "planId": "plan-parity"}),
                )?;
                conn.execute("UPDATE sessions SET plan_status = 'EXECUTING' WHERE id = ?", [&sid_db])?;
                Ok(())
            })
            .await
            .unwrap();

        let asked = super::super::stopping::Asked::now(&state, &sid);
        // Advance stop epoch without writing a stop message (clean comparison of `not_started` alone).
        state.orchestrator.registry().stops.stop(&sid);

        let other = if busy {
            let conn = crate::db::open_database(&data).unwrap().conn;
            conn.execute_batch("BEGIN IMMEDIATE").unwrap();
            Some(conn)
        } else {
            None
        };

        let task = json!({"id": "t1", "agentId": "claude", "title": "task", "executionSpec": "do work"});
        let opts = super::super::dispatch::DispatchOptions {
            run_id: run_id.into(),
            caller: super::super::stopping::Caller::Background,
            ..Default::default()
        };
        let res = super::super::stopping::on_behalf(asked, super::super::dispatch::dispatch(&state, &sid, &[task], "goal", opts)).await;
        assert_eq!(res, Err(super::super::stopping::NOT_STARTED.to_string()));

        if let Some(other) = other {
            other.execute_batch("COMMIT").unwrap();
            let stop_path = super::super::late::file_named(&data, &format!("stop:{sid}"));
            tokio::time::timeout(Duration::from_secs(15), async {
                while stop_path.exists() {
                    tokio::task::yield_now().await;
                }
            })
            .await
            .expect("busy-DB not_started file must replay");
        }

        let msgs: Vec<(String, String, String, String)> = system_messages(&state, &sid)
            .await
            .into_iter()
            .map(|m| {
                (
                    m["id"].as_str().unwrap().to_string(),
                    m["type"].as_str().unwrap().to_string(),
                    m["senderName"].as_str().unwrap().to_string(),
                    m["content"].as_str().unwrap().to_string(),
                )
            })
            .collect();
        let run = state.db.call(move |conn| super::super::runs::get_run(conn, run_id)).await.unwrap().unwrap();
        let run_tuple = (run["phase"].clone(), run["cancelled"].clone(), run["settled"].clone(), run["summary"].clone());
        let status = status_of(&state, &sid).await;
        super::super::exit_confirm::clear_for_test(&state);
        (msgs, run_tuple, status)
    }

    let non_busy = run_case("stop2e-parity-free", false).await;
    let busy = run_case("stop2e-parity-busy", true).await;

    assert_eq!(busy, non_busy, "busy-DB late replay must match non-busy outcome item for item");
    assert_eq!(busy.0.len(), 1);
    assert_eq!(busy.0[0].3, super::super::stopping::NOT_STARTED);
    assert_eq!(busy.1, (json!("INTERRUPTED"), json!(true), json!(true), json!(super::super::stopping::NOT_STARTED)));
    assert_eq!(busy.2, "IDLE");
}

/// Combinations of real stop + `tell_not_started`:
/// (1) Reverse arrival order (`tell_not_started` queued first, then real stop queued while DB busy);
/// (2) Restart replay from disk (`late::at_start`) settles `not_started` run with 0 extra recovery messages;
/// (3) Double replay (crash before file delete) writes nothing on the second pass;
/// (4) Real stop with `runs: [real_run]` (without `not_started`) STILL calls `interrupt` -> recovery message.
#[tokio::test(flavor = "multi_thread")]
async fn stop_and_not_started_combinations_restart_double_replay_and_real_stop_interrupt() {
    // (1) Reverse arrival order: `tell_not_started` first, then real stop click while DB busy
    {
        let (data, state) = super::super::exit_confirm::test_state("stop2e-combo-reverse");
        let (_project, sid) = test_session_with_repo(&state, "combo-reverse", None).await;
        let sid_db = sid.clone();
        state
            .db
            .call(move |conn| {
                conn.busy_timeout(Duration::ZERO)?;
                conn.execute("UPDATE sessions SET plan_status = 'EXECUTING' WHERE id = ?", [&sid_db])?;
                super::super::runs::save_run(conn, "run-rev-ns", &json!({"sessionId": sid_db, "phase": "PREPARING", "threadIds": []}))?;
                Ok(())
            })
            .await
            .unwrap();
        let _ctl = insert_open_run_for_test(&state, &sid, "run-rev-real");
        let other = crate::db::open_database(&data).unwrap().conn;
        other.execute_batch("BEGIN IMMEDIATE").unwrap();

        assert!(!super::super::stopping::tell_not_started(&state, &sid, "run-rev-ns").await);
        let h = stop_session(&state, &sid).await.unwrap();
        assert!(h.stopped && !h.stored);

        other.execute_batch("COMMIT").unwrap();
        let stop_path = super::super::late::file_named(&data, &format!("stop:{sid}"));
        tokio::time::timeout(Duration::from_secs(15), async {
            while stop_path.exists() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("merged file must replay");

        let msgs = system_messages(&state, &sid).await;
        assert_eq!(msgs.len(), 2, "must have NOT_STARTED then STOPPED, no extra recovery message: {msgs:?}");
        assert_eq!(msgs[0]["content"], super::super::stopping::NOT_STARTED);
        assert_eq!(msgs[1]["content"], STOPPED);
        let run = state.db.call(|conn| super::super::runs::get_run(conn, "run-rev-ns")).await.unwrap().unwrap();
        assert_eq!((&run["phase"], &run["cancelled"], &run["settled"]), (&json!("INTERRUPTED"), &json!(true), &json!(true)));
        super::super::exit_confirm::clear_for_test(&state);
    }

    // (2) Restart replay from disk (`late::at_start`)
    {
        let dir = crate::util::test_dir("stop2e-combo-restart");
        let (_project, sid) = {
            let state = super::super::exit_confirm::test_state_in(&dir, crate::pty::PtyManager::new);
            let (project, sid) = test_session_with_repo(&state, "combo-restart", None).await;
            let sid_db = sid.clone();
            state
                .db
                .call(move |conn| {
                    conn.execute("UPDATE sessions SET plan_status = 'EXECUTING' WHERE id = ?", [&sid_db])?;
                    super::super::runs::save_run(
                        conn,
                        "run-restart-ns",
                        &json!({"sessionId": sid_db, "phase": "PREPARING", "threadIds": []}),
                    )?;
                    Ok(())
                })
                .await
                .unwrap();
            let said = super::super::store::text_message(&sid, ("system", "系统"), "SYSTEM_EVENT", super::super::stopping::NOT_STARTED);
            let mut msg = crate::repo::message_value(said);
            msg["id"] = json!(format!("{}run-restart-ns", super::super::stopping::NOT_STARTED_CLICK));
            let rec = super::super::late::Record::Stop {
                session_id: sid.clone(),
                clicks: vec![super::super::late::Click { message: msg, idle: false }],
                runs: vec![],
                not_started: vec![unstarted_run("run-restart-ns")],
            };
            let path = super::super::late::file_named(&dir, &format!("stop:{sid}"));
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, serde_json::to_vec(&rec).unwrap()).unwrap();
            super::super::exit_confirm::clear_for_test(&state);
            state.db.close();
            (project, sid)
        };
        let restarted = super::super::exit_confirm::test_state_in(&dir, crate::pty::PtyManager::new);
        let _waiting = super::super::late::at_start(&dir, &restarted.db).await.unwrap();
        let msgs = system_messages(&restarted, &sid).await;
        assert_eq!(msgs.len(), 1, "at_start must write only NOT_STARTED, no recovery message: {msgs:?}");
        assert_eq!(msgs[0]["content"], super::super::stopping::NOT_STARTED);
        let run = restarted.db.call(|conn| super::super::runs::get_run(conn, "run-restart-ns")).await.unwrap().unwrap();
        assert_eq!((&run["phase"], &run["cancelled"], &run["settled"]), (&json!("INTERRUPTED"), &json!(true), &json!(true)));
        assert_eq!(status_of(&restarted, &sid).await, "IDLE");
        super::super::exit_confirm::clear_for_test(&restarted);
        restarted.db.close();
    }

    // (3) Double replay (crash before file delete): second `put_live` writes 0 new messages
    {
        let (_dir, state) = super::super::exit_confirm::test_state("stop2e-combo-double");
        let (_project, sid) = test_session_with_repo(&state, "combo-double", None).await;
        let sid_db = sid.clone();
        state
            .db
            .call(move |conn| {
                super::super::runs::save_run(conn, "run-dbl-ns", &json!({"sessionId": sid_db, "phase": "PREPARING", "threadIds": []}))?;
                Ok(())
            })
            .await
            .unwrap();
        let said = super::super::store::text_message(&sid, ("system", "系统"), "SYSTEM_EVENT", super::super::stopping::NOT_STARTED);
        let mut msg = crate::repo::message_value(said);
        msg["id"] = json!(format!("{}run-dbl-ns", super::super::stopping::NOT_STARTED_CLICK));
        let rec = super::super::late::Record::Stop {
            session_id: sid.clone(),
            clicks: vec![super::super::late::Click { message: msg, idle: false }],
            runs: vec![],
            not_started: vec![unstarted_run("run-dbl-ns")],
        };
        let (r1, st1) = (rec.clone(), state.clone());
        let p1 = state.db.call(move |conn| super::super::late::put_live(conn, &r1, &st1)).await.unwrap();
        let (r2, st2) = (rec.clone(), state.clone());
        let p2 = state.db.call(move |conn| super::super::late::put_live(conn, &r2, &st2)).await.unwrap();
        assert_ne!(p1, p2, "second replay must be a no-op");
        assert_eq!(system_messages(&state, &sid).await.len(), 1, "double replay must not duplicate message");
        super::super::exit_confirm::clear_for_test(&state);
    }

    // (4) Real stop with `runs: [real_run]` STILL triggers `later()` -> `interrupt` -> recovery message
    {
        let (data, state) = super::super::exit_confirm::test_state("stop2e-combo-real-interrupt");
        let (_project, sid) = test_session_with_repo(&state, "combo-real-int", None).await;
        let sid_db = sid.clone();
        state
            .db
            .call(move |conn| {
                conn.busy_timeout(Duration::ZERO)?;
                conn.execute("UPDATE sessions SET plan_status = 'EXECUTING' WHERE id = ?", [&sid_db])?;
                super::super::runs::save_run(
                    conn,
                    "run-real-stopped-int",
                    &json!({"sessionId": sid_db, "phase": "RUNNING", "threadIds": []}),
                )?;
                Ok(())
            })
            .await
            .unwrap();
        let other = crate::db::open_database(&data).unwrap().conn;
        other.execute_batch("BEGIN IMMEDIATE").unwrap();

        let said = super::super::store::text_message(&sid, ("system", "系统"), "SYSTEM_EVENT", STOPPED);
        let mut msg = crate::repo::message_value(said);
        msg["id"] = json!(format!("{}real_int", super::super::late::CLICK));
        let stored = super::super::late::stop(
            &state,
            &sid,
            vec![super::super::late::Click { message: msg, idle: true }],
            vec!["run-real-stopped-int".into()],
        )
        .await;
        assert!(!stored);

        other.execute_batch("COMMIT").unwrap();
        let stop_path = super::super::late::file_named(&data, &format!("stop:{sid}"));
        tokio::time::timeout(Duration::from_secs(15), async {
            while stop_path.exists() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("real stop file must replay");

        tokio::time::timeout(Duration::from_secs(15), async {
            loop {
                let run = state.db.call(|conn| super::super::runs::get_run(conn, "run-real-stopped-int")).await.unwrap().unwrap();
                if run["phase"] == "INTERRUPTED" {
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("real stop with runs=[id] must still invoke interrupt() -> runs::recover_where");

        let msgs = system_messages(&state, &sid).await;
        assert!(
            msgs.iter().any(|m| m["senderName"] == "恢复检查" && m["content"] == "本轮执行已取消，已保留现场。"),
            "real stop must keep existing interrupt recovery message: {msgs:?}"
        );
        super::super::exit_confirm::clear_for_test(&state);
    }
}

// ---- a typed confirmation, by its real entry, with the database free, busy, and busy until a restart ----

const PLAN: &str = "plan-typed";
const PLAN_RUN: &str = "run_plan-typed";

#[derive(Clone, Copy, Debug, PartialEq)]
enum Database {
    Free,
    /// Taken by another program from before the stop until the confirmation has been refused.
    Busy,
    /// The same, and the kernel ends before the database is free again.
    BusyUntilRestart,
}

/// Where the stop overtakes the confirmation.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Point {
    /// Before `record_approval`.
    BeforeRecord,
    /// After it, before the run is registered.
    BeforeRegister,
}

/// Everything the user can see of it afterwards: the messages, the card, the run, the session's status.
#[derive(Debug, PartialEq)]
struct Outcome {
    messages: Vec<(String, String, String)>,
    card: Value,
    run: Value,
    status: String,
}

async fn outcome(state: &Shared, sid: &str, card_id: &str) -> Outcome {
    let (sid_db, card_id) = (sid.to_string(), card_id.to_string());
    let (messages, card, run) = state
        .db
        .call(move |conn| {
            Ok((
                crate::repo::list_messages(conn, &sid_db)?,
                crate::repo::get_message(conn, &card_id)?.unwrap(),
                super::super::runs::get_run(conn, PLAN_RUN)?.unwrap_or(Value::Null),
            ))
        })
        .await
        .unwrap();
    let text = |m: &Value, key: &str| m[key].as_str().unwrap_or_default().to_string();
    let kept =
        ["phase", "interruptedPhase", "cancelled", "settled", "summary", "notBegun", "cardBefore", "revision", "tasks", "originalSha"];
    let mut card = card["planPayload"].clone();
    card["originMessageId"] = Value::Null; // another one in every session
    Outcome {
        messages: messages
            .iter()
            .filter(|m| m["type"] == "SYSTEM_EVENT")
            .map(|m| (text(m, "type"), text(m, "senderName"), text(m, "content")))
            .collect(),
        card,
        run: if run.is_null() { run } else { kept.iter().map(|key| (key.to_string(), run[*key].clone())).collect() },
        status: status_of(state, sid).await,
    }
}

/// "确认方案" through `chat::orchestrate`, as `spawn_directive` has it carried out, until it is refused; `on_stop` runs
/// when the confirmation is at `point` and has the session stopped.
async fn typed_and_stopped(state: &Shared, sid: &str, card_id: &str, point: Point, on_stop: impl Future<Output = ()>) {
    let view = super::super::shown::plan_card(state, sid, PLAN, Some(card_id), &Value::Null).await.unwrap();
    let shown = view["digest"].as_str().map(str::to_string);
    let asked = super::super::stopping::Asked::now(state, sid);
    let (st, sid_t) = (state.clone(), sid.to_string());
    let typed = async move {
        let request = super::super::plans::UserRequest { content: "确认方案".into(), shown, ..Default::default() };
        super::super::stopping::on_behalf(asked, super::super::chat::orchestrate(&st, &sid_t, request, Vec::new(), "msg-typed")).await
    };
    let refused = match point {
        Point::BeforeRecord => {
            on_stop.await;
            typed.await
        }
        Point::BeforeRegister => {
            let pause = Arc::new(super::super::wrap_up::Pause {
                at: super::super::wrap_up::At::Approved,
                reached: tokio::sync::Notify::new(),
                go: tokio::sync::Notify::new(),
            });
            *state.orchestrator.registry().verdicts.pause.lock().unwrap() = Some(pause.clone());
            let typed = tokio::spawn(typed);
            tokio::time::timeout(Duration::from_secs(15), pause.reached.notified()).await.expect("must reach At::Approved");
            *state.orchestrator.registry().verdicts.pause.lock().unwrap() = None;
            on_stop.await;
            pause.go.notify_one();
            typed.await.unwrap()
        }
    };
    assert_eq!(refused, Err(super::super::stopping::NOT_STARTED.to_string()));
}

async fn replayed(state: &Shared, sid: &str) {
    let path = super::super::late::file_named(&state.data_dir, &format!("stop:{sid}"));
    let gone = async {
        while path.exists() {
            tokio::task::yield_now().await;
        }
    };
    tokio::time::timeout(Duration::from_secs(15), gone).await.expect("the stop must be stored once the database is free");
}

/// `real`: another run of the session is at work, so that the click itself is told as well.
async fn typed_outcome(point: Point, database: Database, real: bool) -> Outcome {
    let dir = crate::util::test_dir("stop2e-typed");
    let state = super::super::exit_confirm::test_state_in(&dir, crate::pty::PtyManager::new);
    let (_project, sid) = test_session_with_repo(&state, "typed", None).await;
    let (card_id, _) = seed_pending_card(&state, &sid, PLAN).await;
    state.db.call(|conn| Ok(conn.busy_timeout(Duration::ZERO)?)).await.unwrap();
    let _working = real.then(|| insert_open_run_for_test(&state, &sid, "run-at-work"));
    let mut other = None;
    let stop = async {
        if database != Database::Free {
            let conn = crate::db::open_database(&dir).unwrap().conn;
            conn.execute_batch("BEGIN IMMEDIATE").unwrap();
            other = Some(conn);
        }
        assert_eq!(stop_session(&state, &sid).await.unwrap().stopped, real);
    };
    typed_and_stopped(&state, &sid, &card_id, point, stop).await;
    let Some(other) = other else {
        let seen = outcome(&state, &sid, &card_id).await;
        super::super::exit_confirm::clear_for_test(&state);
        return seen;
    };
    let before = outcome(&state, &sid, &card_id).await;
    assert!(before.messages.is_empty(), "the database is taken: {before:?}");
    if database == Database::Busy {
        other.execute_batch("COMMIT").unwrap();
        replayed(&state, &sid).await;
        let seen = outcome(&state, &sid, &card_id).await;
        super::super::exit_confirm::clear_for_test(&state);
        return seen;
    }
    state.orchestrator.shut_down();
    super::super::exit_confirm::clear_for_test(&state);
    state.db.close();
    other.execute_batch("COMMIT").unwrap();
    drop(other);
    let restarted = super::super::exit_confirm::test_state_in(&dir, crate::pty::PtyManager::new);
    super::super::late::at_start(&dir, &restarted.db).await.unwrap();
    let seen = outcome(&restarted, &sid, &card_id).await;
    super::super::exit_confirm::clear_for_test(&restarted);
    restarted.db.close();
    seen
}

/// Invariant 丁 for the typed confirmation: at both points, alone and together with a click that stopped something,
/// a busy database and a restart leave the same messages, the same card, the same run and the same status.
#[tokio::test(flavor = "multi_thread")]
async fn a_typed_confirmation_ends_the_same_with_a_free_a_busy_and_a_restarted_database() {
    let not_started = super::super::stopping::NOT_STARTED;
    for point in [Point::BeforeRecord, Point::BeforeRegister] {
        for real in [false, true] {
            let free = typed_outcome(point, Database::Free, real).await;
            let told: Vec<&str> = free.messages.iter().map(|(_, _, content)| content.as_str()).collect();
            let expected = if real { vec![STOPPED, not_started] } else { vec![not_started] };
            assert_eq!(told, expected, "{point:?} real={real}");
            assert_eq!(free.card["status"], "PENDING", "{point:?} real={real}");
            assert_eq!(free.card["notBegun"]["why"], not_started, "{point:?} real={real}");
            assert_eq!(free.run.is_null(), point == Point::BeforeRecord, "{point:?} real={real}: {}", free.run);
            for database in [Database::Busy, Database::BusyUntilRestart] {
                assert_eq!(typed_outcome(point, database, real).await, free, "{point:?} {database:?} real={real}");
            }
        }
    }
}

/// The run of a card has the same id at each approval: every confirmation that is overtaken is told, not only the first.
#[tokio::test(flavor = "multi_thread")]
async fn each_typed_confirmation_that_is_overtaken_is_told() {
    for (first, second) in [
        (Point::BeforeRecord, Point::BeforeRecord),
        (Point::BeforeRegister, Point::BeforeRegister),
        (Point::BeforeRecord, Point::BeforeRegister),
        (Point::BeforeRegister, Point::BeforeRecord),
    ] {
        let (_dir, state) = super::super::exit_confirm::test_state("stop2e-typed-again");
        let (_project, sid) = test_session_with_repo(&state, "typed-again", None).await;
        let (card_id, _) = seed_pending_card(&state, &sid, PLAN).await;
        for (count, point) in [first, second].into_iter().enumerate() {
            typed_and_stopped(&state, &sid, &card_id, point, async {
                stop_session(&state, &sid).await.unwrap();
            })
            .await;
            let seen = outcome(&state, &sid, &card_id).await;
            assert_eq!(seen.messages.len(), count + 1, "{first:?} then {second:?}: {:?}", seen.messages);
            assert_eq!(seen.card["status"], "PENDING");
        }
        super::super::exit_confirm::clear_for_test(&state);
    }
}

/// A record that is replayed when the card has been approved again leaves that approval and its run alone, though the run
/// has the id the first one had: one that was not stored yet only tells, one that was stored (the kernel ended before the
/// file was removed) does nothing.
#[tokio::test(flavor = "multi_thread")]
async fn a_late_notice_leaves_the_next_approval_of_the_card_alone() {
    for point in [Point::BeforeRecord, Point::BeforeRegister] {
        let dir = crate::util::test_dir("stop2e-typed-next");
        let state = super::super::exit_confirm::test_state_in(&dir, crate::pty::PtyManager::new);
        let (_project, sid) = test_session_with_repo(&state, "typed-next", None).await;
        let (card_id, _) = seed_pending_card(&state, &sid, PLAN).await;
        state.db.call(|conn| Ok(conn.busy_timeout(Duration::ZERO)?)).await.unwrap();
        let path = super::super::late::file_named(&dir, &format!("stop:{sid}"));
        let other = crate::db::open_database(&dir).unwrap().conn;
        typed_and_stopped(&state, &sid, &card_id, point, async {
            other.execute_batch("BEGIN IMMEDIATE").unwrap();
            stop_session(&state, &sid).await.unwrap();
        })
        .await;
        let record: super::super::late::Record = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        // That kernel ends, so nothing but this test replays the record.
        state.orchestrator.shut_down();
        super::super::exit_confirm::clear_for_test(&state);
        state.db.close();
        other.execute_batch("COMMIT").unwrap();
        drop(other);
        let state = super::super::exit_confirm::test_state_in(&dir, crate::pty::PtyManager::new);
        if point == Point::BeforeRegister {
            // Stored once, and the file outlived it.
            let first = record.clone();
            state.db.call(move |conn| super::super::late::put(conn, &first)).await.unwrap();
        }

        let sid_db = sid.clone();
        let cid = card_id.clone();
        state
            .db
            .call(move |conn| {
                let mut plan = crate::repo::get_message(conn, &cid)?.unwrap()["planPayload"].clone();
                plan["status"] = json!("APPROVED");
                plan["runId"] = json!(PLAN_RUN);
                plan.as_object_mut().unwrap().remove(super::super::take_back::NOT_BEGUN);
                let before = json!({"planId": PLAN, "status": "PENDING"});
                let patch = super::super::store::MessagePatch { plan_payload: Some(plan), ..Default::default() };
                super::super::store::update_message(conn, &cid, patch)?;
                let next = json!({"sessionId": sid_db, "phase": "PREPARING", "threadIds": [], "planId": PLAN, "cardBefore": before});
                crate::repo::write_setting(conn, &super::super::runs::run_key(PLAN_RUN), &next)?;
                super::super::store::set_status(conn, &sid_db, "EXECUTING", None)?;
                Ok(())
            })
            .await
            .unwrap();
        state.db.call(move |conn| super::super::late::put(conn, &record)).await.unwrap();

        let seen = outcome(&state, &sid, &card_id).await;
        assert_eq!(seen.messages.len(), 1, "{point:?}: {:?}", seen.messages);
        assert_eq!(seen.messages[0].2, super::super::stopping::NOT_STARTED);
        assert_eq!((&seen.card["status"], &seen.card["notBegun"]), (&json!("APPROVED"), &Value::Null), "{point:?}");
        assert_eq!((&seen.run["phase"], &seen.run["cancelled"]), (&json!("PREPARING"), &Value::Null), "{point:?}");
        assert_eq!(seen.status, "EXECUTING", "{point:?}");
        super::super::exit_confirm::clear_for_test(&state);
    }
}
