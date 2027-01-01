//! What a resumed run is held to: the consent to workspace commands, a snapshot of today's schema, a record
//! that is final once the feedback is out, and the checkpoint of a second interruption.
//!
//! Split out of `recovery_matrix_tests.rs`, whose `Fixture` they use, to keep both files within the module
//! size budget.

use std::time::Instant;

use rusqlite::params;
use serde_json::json;

use super::recovery_matrix_tests::{Fixture, Point, RECOVERY_TIMEOUT, RUN_ID, recovery_request};
use crate::orchestrator::{recovery_ops, runs};
use crate::{consent, db};

// -----------------------------------------------------------------------------------------------
// Workspace command consent gate on a resumed run (from workspace-command-consent.test.ts).
// -----------------------------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn resumed_run_is_still_held_by_workspace_command_consent_gate() {
    let mut f = Fixture::setup(Point::Reviewing, false).await;
    let state = f.restart().await;
    let preview = f.preview(&state).await;
    assert!(preview["actions"].as_array().is_some_and(|a| a.iter().any(|x| x == "resume")), "expected resume action: {preview}");
    recovery_ops::confirm(&state, &f.session_id, RUN_ID, &recovery_request(&preview, "resume")).await.unwrap();

    f.wait_for_feedback_and_phase("BLOCKED").await;
    let snap = f.snapshot().await;
    assert_eq!(snap["settled"], true, "settled must be true once feedback and BLOCKED are visible: {snap}");
    assert_eq!(snap["blockReason"], "CHECK_PERMISSION", "snap={snap}");

    let feedback = f.messages().await.into_iter().rfind(|m| m["type"] == "EXECUTION_FEEDBACK").expect("EXECUTION_FEEDBACK message");
    let content = feedback["content"].as_str().unwrap_or_default();
    assert!(content.contains("node check.cjs"), "feedback must name command: {content}");
    assert!(content.contains("package.json"), "feedback must name source: {content}");

    let ws = f.workspace.to_string_lossy().to_string();
    let reqs = state.db.call(move |conn| consent::list_requests(conn, Some(&ws))).await.unwrap();
    assert_eq!(reqs.len(), 1, "expected 1 pending command request: {reqs:?}");
    assert_eq!(reqs[0]["status"], "pending");
    assert_eq!(reqs[0]["commands"], json!([{"name": "test", "command": "node check.cjs"}]));
    assert!(f.review_calls().is_empty(), "review must not run without check approval");
    f.shutdown_current().await;
}

// -----------------------------------------------------------------------------------------------
// Legacy snapshot without schemaVersion is refused on recovery (from recovery-repository.test.ts).
// -----------------------------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn legacy_snapshot_without_schema_version_is_refused() {
    let mut f = Fixture::setup(Point::ApprovedNotDispatched, true).await;
    {
        let opened = db::open_database(&f.data_dir).unwrap();
        opened
            .conn
            .execute(
                "INSERT INTO app_settings (key, value_json, updated_at) VALUES ('orchestration_run:old', ?1, 1)",
                params![
                    json!({
                        "runId": "old",
                        "sessionId": &f.session_id,
                        "workspace": f.workspace.to_string_lossy(),
                        "threadIds": [],
                        "phase": "RUNNING",
                        "originalSha": "old",
                        "goal": "旧记录"
                    })
                    .to_string()
                ],
            )
            .unwrap();
    }

    let state = f.restart().await;
    let old = state.db.call(|conn| runs::get_run(conn, "old")).await.unwrap().unwrap();
    assert!(old["schemaVersion"].is_null(), "legacy snapshot must not gain schemaVersion on restart");
    assert_eq!(old["phase"], "INTERRUPTED");

    let req = json!({
        "action": "resume",
        "revision": old["revision"],
        "expectedSha": "",
        "idempotencyKey": "legacy-resume"
    });
    assert!(recovery_ops::confirm(&state, &f.session_id, "old", &req).await.is_err());
    f.shutdown_current().await;
}

// -----------------------------------------------------------------------------------------------
// Non-success terminal finish invariant: settled is true and revision is final at MESSAGE_ADDED.
// -----------------------------------------------------------------------------------------------

async fn assert_non_success_settled_at_feedback_event(approve_checks: bool, expected_phase: &str) {
    let mut f = Fixture::setup(Point::Reviewing, approve_checks).await;
    let state = f.restart().await;
    let preview = f.preview(&state).await;
    let mut events = state.hub.tap_for_test();
    recovery_ops::confirm(&state, &f.session_id, RUN_ID, &recovery_request(&preview, "resume")).await.unwrap();

    let deadline = Instant::now() + RECOVERY_TIMEOUT;
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        assert!(!remaining.is_zero(), "timed out waiting for EXECUTION_FEEDBACK event ({expected_phase})");
        let ev = tokio::time::timeout(remaining, events.recv())
            .await
            .expect("timed out waiting for hub event")
            .expect("hub event channel closed");
        if ev["type"] == "MESSAGE_ADDED" && ev["message"]["type"] == "EXECUTION_FEEDBACK" {
            break;
        }
    }

    let at_event = f.snapshot().await;
    assert_eq!(at_event["phase"], expected_phase, "phase at MESSAGE_ADDED: {at_event}");
    assert_eq!(at_event["settled"], true, "settled must already be true at MESSAGE_ADDED ({expected_phase}): {at_event}");
    let rev_at_event = at_event["revision"].as_i64().expect("revision at MESSAGE_ADDED");

    // finish() holds the run lock from start to return, so acquiring it waits until finish() exits.
    if let Some((run_ref, _)) = state.orchestrator.registry().run(RUN_ID) {
        let _guard = run_ref.lock().await;
    }

    let after_finish = f.snapshot().await;
    assert_eq!(
        after_finish["revision"].as_i64(),
        Some(rev_at_event),
        "revision must not advance after MESSAGE_ADDED ({expected_phase}): before={at_event}, after={after_finish}"
    );
    assert_eq!(after_finish["settled"], true, "settled after finish ({expected_phase}): {after_finish}");
    f.shutdown_current().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn non_success_finish_is_settled_and_revision_stable_at_feedback_event() {
    assert_non_success_settled_at_feedback_event(true, "REVIEWED").await;
    assert_non_success_settled_at_feedback_event(false, "BLOCKED").await;
}

// -----------------------------------------------------------------------------------------------
// Secondary checkpoint recovery (MT2 Group 2). Plan approval and dispatch advice live in
// `plan_approval_tests.rs`.
// -----------------------------------------------------------------------------------------------

// TS: exit-checkpoint.test.ts — 二次中断：已确认但尚未开工的新线程不重复计费，映射不一致则停止
#[tokio::test(flavor = "multi_thread")]
async fn secondary_interruption_queued_checkpoint_thread_does_not_double_charge_and_stops_on_mismatch() {
    let mut f = Fixture::setup(Point::WorkerExitUnknown, true).await;
    let boot = f.restart().await;
    let codex_model = boot
        .agents(Some("claude".into()))
        .await
        .unwrap()
        .into_iter()
        .find(|a| a["id"] == "codex")
        .and_then(|a| {
            a["quota"]["modelId"]
                .as_str()
                .filter(|m| !m.is_empty())
                .or_else(|| a["modelId"].as_str().filter(|m| !m.is_empty()))
                .map(str::to_string)
        })
        .unwrap_or_else(|| "default-model".into());

    let mut snap = f.snapshot().await;
    let orig_tid = snap["attempts"][0]["threadId"].as_str().unwrap().to_string();
    let attempt_path = snap["attempts"][0]["path"].as_str().unwrap().to_string();
    let queued_tid = "thr_queued_second".to_string();

    {
        let orig_tid_c = orig_tid.clone();
        let attempt_path_c = attempt_path.clone();
        let queued_tid_c = queued_tid.clone();
        let sid = f.session_id.clone();
        let spec = f.tasks[0]["executionSpec"].clone();
        let files = f.tasks[0]["targetFiles"].clone();
        boot.db
            .call(move |conn| {
                runs::update_thread(
                    conn,
                    &orig_tid_c,
                    &json!({
                        "status": "FAILED",
                        "worktreePath": &attempt_path_c,
                        "receipt": {"status": "FAILED", "durationMs": 5, "filesChanged": 1, "additions": 1, "deletions": 0, "exitCode": 17}
                    }),
                )?;
                runs::create_thread(
                    conn,
                    &json!({
                        "id": &queued_tid_c,
                        "sessionId": &sid,
                        "agentId": "codex",
                        "agentName": "codex",
                        "title": "api",
                        "status": "PENDING",
                        "progress": 0,
                        "latestLine": "等待可用工位",
                        "executionSpec": spec,
                        "targetFiles": files,
                        "attachments": [],
                        "logSnapshot": "",
                        "attempt": 2,
                        "maxAttempts": 3
                    }),
                )?;
                Ok(())
            })
            .await
            .unwrap();
    }

    snap["phase"] = json!("PREPARING");
    snap["resumed"] = json!(true);
    snap["lockedAgentIds"] = json!({"api": "codex"});
    snap["threadIds"] = json!([&queued_tid]);
    snap["taskThreads"] = json!({"api": &queued_tid});
    snap["attempts"][0]["exitedAt"] = json!(100);
    snap["attempts"][0]["exitCode"] = json!(17);
    snap["attempts"][0]["receipt"] = json!("FAILED");
    snap["attempts"][0]["checkpoint"] = json!({
        "kind": "cli-exit",
        "agentId": "codex",
        "model": codex_model,
        "exitCode": 17,
        "pendingThreadId": &queued_tid
    });
    f.save_snapshot(&snap).await;

    let state = f.restart().await;
    let preview = f.preview(&state).await;
    assert_eq!(preview["tasks"][0]["remaining"], 2, "preview={preview}");
    assert_eq!(preview["tasks"][0]["checkpoint"]["exitCode"], 17, "preview={preview}");
    assert!(preview["actions"].as_array().is_some_and(|a| a.iter().any(|x| x == "resume")), "expected resume action: {preview}");

    let mut broken = f.snapshot().await;
    broken["attempts"][0]["checkpoint"]["pendingThreadId"] = json!("unknown");
    f.save_snapshot(&broken).await;

    let preview_broken = f.preview(&state).await;
    assert_eq!(preview_broken["actions"], json!(["end"]), "preview_broken={preview_broken}");
    f.shutdown_current().await;
}
