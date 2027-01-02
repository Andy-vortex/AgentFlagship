//! S5: a planned run stopped at `CHECK_PERMISSION` because its workspace commands need user consent
//! keeps its candidate, enters recovery, lists the commands, and offers "re-review only" (`all_reuse`)
//! after the user approves them — without re-dispatching workers.

use std::path::Path;
use std::time::{Duration, Instant};

use rusqlite::params;
use serde_json::{Value, json};

use super::position_accept_tests::{Env, LIMIT, has};
use super::recovery_matrix_tests::git;
use super::still_allowed::hook;
use super::{approve, recovery, recovery_ops, recovery_state, runs, shown, store};
use crate::consent;
use crate::repo;

async fn setup_plan(e: &Env, tasks: Value) {
    let sid = e.f.session_id.clone();
    let payload = json!({
        "planId": "p1",
        "status": "PENDING",
        "revisionCount": 0,
        "originMessageId": "u1",
        "originalGoal": "写文件",
        "attachmentIds": [],
        "disablePrerequisites": true,
        "planMarkdown": "方案",
        "proposedTasks": tasks,
        "graphVersion": 1,
        "thinkingLevel": "medium",
        "thinkingMode": "auto",
    });
    e.state
        .db
        .call(move |conn| {
            conn.execute(
                "INSERT INTO messages (id, session_id, sender_id, sender_name, type, content, attachments_json, timestamp)
                 VALUES ('u1', ?, 'user', '用户', 'USER_TEXT', '写文件', '[]', 10)",
                params![sid],
            )?;
            conn.execute(
                "INSERT INTO messages (id, session_id, sender_id, sender_name, type, content, attachments_json, plan_payload_json, timestamp)
                 VALUES ('m1', ?, 'claude', '主控', 'PLAN_APPROVAL_CARD', '方案', '[]', ?, 11)",
                params![sid, payload.to_string()],
            )?;
            Ok(())
        })
        .await
        .unwrap();
}

fn one_task() -> Value {
    json!([{
        "id": "t1",
        "title": "写 a.txt",
        "role": "implement",
        "agentId": "codex",
        "agentName": "codex",
        "executionSpec": "写文件",
        "targetFiles": ["a.txt"],
        "writeScope": ["a.txt"],
        "acceptanceCriteria": ["有文件"],
        "dependsOn": [],
    }])
}

fn set_script(workspace: &Path, command: &str, check_js: &str) {
    let pkg_path = workspace.join("package.json");
    let mut pkg: Value = serde_json::from_str(&std::fs::read_to_string(&pkg_path).unwrap()).unwrap();
    pkg["scripts"]["test"] = json!(command);
    std::fs::write(&pkg_path, serde_json::to_string_pretty(&pkg).unwrap() + "\n").unwrap();
    std::fs::write(workspace.join("check.cjs"), check_js).unwrap();
    git(workspace, &["add", "-A"]);
    git(workspace, &["commit", "-qm", "update check script"]);
}

async fn wait_feedback(e: &Env, rx: &mut tokio::sync::mpsc::UnboundedReceiver<Value>) -> Value {
    let deadline = tokio::time::Instant::now() + LIMIT;
    loop {
        match tokio::time::timeout_at(deadline, rx.recv()).await {
            Ok(Some(ev)) => {
                if ev["type"] == "MESSAGE_ADDED" && ev["message"]["type"] == "EXECUTION_FEEDBACK" {
                    return e.state.db.call(|conn| runs::get_run(conn, "run_p1")).await.unwrap().unwrap_or(Value::Null);
                }
            }
            other => panic!("did not receive EXECUTION_FEEDBACK: {other:?}"),
        }
    }
}

async fn approve_and_wait_settled(e: &Env) -> Value {
    let mut rx = e.state.hub.tap_for_test();
    let sid = e.f.session_id.clone();
    let card = shown::plan_card(&e.state, &sid, "p1", Some("m1"), &json!({})).await.unwrap();
    let req = json!({"planId": "p1", "messageId": "m1", "shown": card["digest"]});
    approve::approve(&e.state, &sid, &req).await.unwrap();
    wait_feedback(e, &mut rx).await
}

async fn session_previews(e: &Env) -> Vec<Value> {
    let sid = e.f.session_id.clone();
    let (session, all_runs) = e
        .state
        .db
        .call(move |conn| Ok((repo::get_session(conn, &sid)?.unwrap(), repo::list_managed_runs(conn, Some(&sid))?)))
        .await
        .unwrap();
    recovery::previews(&e.state, &session, &all_runs).await.unwrap()
}

async fn revoke_all_command_approvals(e: &Env) {
    e.state
        .db
        .call(|conn| {
            conn.execute("DELETE FROM workspace_command_approvals", [])?;
            Ok(())
        })
        .await
        .unwrap();
}

async fn decide_pending_commands(e: &Env, approve_it: bool) -> Vec<Value> {
    let ws = e.f.workspace.to_string_lossy().into_owned();
    e.state
        .db
        .call(move |conn| {
            let list = consent::list_requests(conn, Some(&ws))?;
            let mut out = Vec::new();
            for req in list {
                if req["status"] != if approve_it { "approved" } else { "refused" } {
                    let decided =
                        consent::decide(conn, req["id"].as_str().unwrap(), approve_it, req["contentHash"].as_str().unwrap())?.unwrap();
                    out.push(decided);
                }
            }
            Ok(out)
        })
        .await
        .unwrap()
}

fn worker_call_count(e: &Env) -> usize {
    let Ok(text) = std::fs::read_to_string(e.f.root.join("stub-calls.log")) else { return 0 };
    text.lines().filter_map(|l| serde_json::from_str::<Value>(l).ok()).filter(|v| v["event"] == "argv" && v["role"] == "worker").count()
}

// Non-consent CHECK_PERMISSION cases (1, 2, 4, 5) remain untouched in behavior.

#[tokio::test(flavor = "multi_thread")]
async fn case1_policy_checks_not_enabled_does_not_enter_command_consent_recovery() {
    let e = Env::new().await;
    let ws = e.f.workspace.to_string_lossy().into_owned();
    e.state
        .db
        .call(move |conn| {
            let mut p = store::read_policy(conn)?;
            p["approvedVerificationChecksByWorkspace"][&ws] = json!([]);
            store::save_policy(conn, &p)
        })
        .await
        .unwrap();
    e.write_script(&[("t1", &["a.txt"], 0)], "PASS");
    setup_plan(&e, one_task()).await;
    let run = approve_and_wait_settled(&e).await;
    assert_eq!(run["phase"], "BLOCKED");
    assert_eq!(run["blockReason"], "CHECK_PERMISSION");
    assert!(run["commandConsent"].is_null());
    let cand_path = run["candidatePath"].as_str().unwrap_or_default();
    assert!(!Path::new(cand_path).is_dir(), "case 1: candidate worktree is removed");
    assert!(!recovery::visible(&e.state, &run), "case 1: not visible in recovery");
    assert!(session_previews(&e).await.is_empty(), "case 1: not listed in previews");
}

#[tokio::test(flavor = "multi_thread")]
async fn case2_invisible_characters_in_command_does_not_enter_recovery() {
    let e = Env::new().await;
    revoke_all_command_approvals(&e).await;
    set_script(&e.f.workspace, "node check.cjs\u{202E}", "");
    e.write_script(&[("t1", &["a.txt"], 0)], "PASS");
    setup_plan(&e, one_task()).await;
    let run = approve_and_wait_settled(&e).await;
    assert_eq!(run["phase"], "BLOCKED");
    assert_eq!(run["blockReason"], "CHECK_PERMISSION");
    assert!(run["commandConsent"].is_null());
    let cand_path = run["candidatePath"].as_str().unwrap_or_default();
    assert!(!Path::new(cand_path).is_dir(), "case 2: candidate worktree is removed");
    assert!(!recovery::visible(&e.state, &run), "case 2: not visible in recovery");
    assert!(session_previews(&e).await.is_empty(), "case 2: not listed in previews");
}

#[tokio::test(flavor = "multi_thread")]
async fn case4_revoked_after_checks_before_supervisor_review_does_not_enter_command_consent_recovery() {
    let e = Env::new().await;
    let started = e.f.root.join("case4-started.txt");
    let release = e.f.root.join("case4-release.txt");
    set_script(
        &e.f.workspace,
        "node check.cjs",
        &format!(
            "const fs = require('node:fs');\nfs.writeFileSync({}, '1');\nwhile (!fs.existsSync({})) {{}}\n",
            serde_json::to_string(&started).unwrap(),
            serde_json::to_string(&release).unwrap()
        ),
    );
    let ws = e.f.workspace.to_string_lossy().into_owned();
    e.state
        .db
        .call(move |conn| {
            let set = consent::CommandSet {
                workspace_key: ws,
                source: consent::PACKAGE_SCRIPTS_SOURCE.into(),
                origin: consent::PACKAGE_SCRIPTS_ORIGIN.into(),
                commands: vec![consent::Command { name: "test".into(), command: "node check.cjs".into() }],
            };
            let req = consent::check_commands(conn, &set)?;
            consent::decide(conn, req["id"].as_str().unwrap(), true, req["contentHash"].as_str().unwrap())?;
            Ok(())
        })
        .await
        .unwrap();
    e.write_script(&[("t1", &["a.txt"], 0)], "PASS");
    setup_plan(&e, one_task()).await;
    let mut rx = e.state.hub.tap_for_test();
    let sid = e.f.session_id.clone();
    let card = shown::plan_card(&e.state, &sid, "p1", Some("m1"), &json!({})).await.unwrap();
    approve::approve(&e.state, &sid, &json!({"planId": "p1", "messageId": "m1", "shown": card["digest"]})).await.unwrap();
    let began = Instant::now();
    while !started.exists() {
        assert!(began.elapsed() < LIMIT, "check.cjs did not start");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    revoke_all_command_approvals(&e).await;
    std::fs::write(&release, "go").unwrap();
    let run = wait_feedback(&e, &mut rx).await;
    assert_eq!(run["phase"], "BLOCKED");
    assert_eq!(run["blockReason"], "CHECK_PERMISSION");
    assert!(run["commandConsent"].is_null());
    let cand_path = run["candidatePath"].as_str().unwrap_or_default();
    assert!(!Path::new(cand_path).is_dir(), "case 4: candidate worktree is removed");
    assert!(!recovery::visible(&e.state, &run), "case 4: not visible in recovery");
    assert!(session_previews(&e).await.is_empty(), "case 4: not listed in previews");
}

#[tokio::test(flavor = "multi_thread")]
async fn case5_revoked_after_review_passed_before_merge_still_uses_blocked_after_review() {
    let e = Env::new().await;
    let ws = e.f.workspace.to_string_lossy().into_owned();
    let ws_hook = ws.clone();
    hook::before_ask(&ws, "run_p1", move |conn| {
        let mut p = store::read_policy(conn).unwrap();
        p["approvedVerificationChecksByWorkspace"][&ws_hook] = json!([]);
        store::save_policy(conn, &p).unwrap();
    });
    e.write_script(&[("t1", &["a.txt"], 0)], "PASS");
    setup_plan(&e, one_task()).await;
    let run = approve_and_wait_settled(&e).await;
    assert_eq!(run["phase"], "BLOCKED");
    assert_eq!(run["blockReason"], "CHECK_PERMISSION");
    assert_eq!(run["review"]["passed"], true);
    assert!(run["commandConsent"].is_null());
    let cand_path = run["candidatePath"].as_str().unwrap_or_default();
    assert!(Path::new(cand_path).is_dir(), "case 5: candidate worktree is kept");
    assert!(recovery::visible(&e.state, &run), "case 5: visible in recovery");
    e.state
        .db
        .call(move |conn| {
            let mut p = store::read_policy(conn)?;
            p["approvedVerificationChecksByWorkspace"][&ws] = json!(["test"]);
            store::save_policy(conn, &p)
        })
        .await
        .unwrap();
    let previews = session_previews(&e).await;
    assert_eq!(previews.len(), 1);
    assert!(has(&previews[0], "publish"), "case 5: offers publish directly: {}", previews[0]);
}

// S5 Case 3: pending/refused workspace commands keep candidate, enter recovery, and re-review without workers.

#[tokio::test(flavor = "multi_thread")]
async fn s5_pending_command_keeps_candidate_enters_recovery_and_rereviews_without_workers() {
    let e = Env::new().await;
    revoke_all_command_approvals(&e).await;
    let marker = e.f.root.join("s5-ran.txt");
    set_script(
        &e.f.workspace,
        "node check.cjs",
        &format!("require('node:fs').appendFileSync({}, 'ran\\n');\n", serde_json::to_string(&marker).unwrap()),
    );
    e.write_script(&[("t1", &["a.txt"], 0)], "PASS");
    setup_plan(&e, one_task()).await;
    let run = approve_and_wait_settled(&e).await;

    assert_eq!(run["phase"], "BLOCKED");
    assert_eq!(run["blockReason"], "CHECK_PERMISSION");
    assert!(!marker.exists(), "no command may run before user consent");
    assert_eq!(recovery_state::decision_of(&run), recovery_state::RunDecision::CanLand);

    let cand_path = run["candidatePath"].as_str().unwrap_or_default();
    assert!(Path::new(cand_path).is_dir(), "candidate worktree must be kept");
    assert!(recovery::visible(&e.state, &run), "must be visible in recovery");

    let previews = session_previews(&e).await;
    assert_eq!(previews.len(), 1, "must appear in recovery previews");
    let p = &previews[0];
    assert_eq!(p["commandConsent"]["status"], "pending");
    assert_eq!(p["commandConsent"]["source"], "package.json");
    assert_eq!(p["commandConsent"]["commands"], json!([{"name": "test", "command": "node check.cjs"}]));
    assert!(has(p, "end"), "must offer end: {p}");
    assert!(!has(p, "resume"), "must NOT offer resume before consent: {p}");

    // Trying to resume before consent must be rejected and run no command.
    let err = recovery_ops::confirm(
        &e.state,
        &e.f.session_id,
        "run_p1",
        &json!({
            "action": "resume",
            "revision": p["revision"],
            "expectedSha": p["expectedSha"],
            "idempotencyKey": "resume-before-consent",
            "shown": "dummy",
        }),
    )
    .await
    .unwrap_err();
    assert_eq!(err.status, axum::http::StatusCode::CONFLICT);
    assert!(!marker.exists(), "rejected resume must not run command");

    // Approve the workspace command in Settings -> now recovery offers "resume" (all_reuse).
    let decided = decide_pending_commands(&e, true).await;
    assert_eq!(decided.len(), 1);
    let previews = session_previews(&e).await;
    assert_eq!(previews.len(), 1);
    let p = &previews[0];
    assert_eq!(p["commandConsent"]["status"], "approved");
    assert!(has(p, "resume"), "must offer resume after consent: {p}");
    assert!(has(p, "end"), "must still offer end: {p}");
    assert!(p["tasks"].as_array().unwrap().iter().all(|t| t["status"] == "reuse"), "all_reuse: {p}");
    assert!(p["shown"].as_str().is_some_and(|s| !s.is_empty()), "resume must carry shown digest");

    // Confirm resume -> zero new worker calls, command runs once, review passes -> REVIEWED (not auto-merged).
    let workers_before = worker_call_count(&e);
    assert_eq!(workers_before, 1);
    let mut rx = e.state.hub.tap_for_test();
    let res = recovery_ops::confirm(
        &e.state,
        &e.f.session_id,
        "run_p1",
        &json!({
            "action": "resume",
            "revision": p["revision"],
            "expectedSha": p["expectedSha"],
            "idempotencyKey": "resume-after-consent",
            "shown": p["shown"],
        }),
    )
    .await
    .unwrap();
    assert_eq!(res["ok"], true);
    let after = wait_feedback(&e, &mut rx).await;
    assert_eq!(worker_call_count(&e), workers_before, "re-review must NOT re-dispatch any worker");
    assert_eq!(after["phase"], "REVIEWED", "resumed review must wait for merge confirmation: {after}");
    assert_eq!(after["review"]["passed"], true);
    assert!(after["commandConsent"].is_null(), "stale commandConsent must be cleared after re-review");
    assert_eq!(std::fs::read_to_string(&marker).unwrap(), "ran\n", "approved script ran exactly once");

    // Now publish merges the kept candidate without re-running workers.
    let previews = session_previews(&e).await;
    assert_eq!(previews.len(), 1);
    let pub_p = &previews[0];
    assert!(has(pub_p, "publish"), "REVIEWED run must offer publish: {pub_p}");
    recovery_ops::confirm(
        &e.state,
        &e.f.session_id,
        "run_p1",
        &json!({
            "action": "publish",
            "revision": pub_p["revision"],
            "expectedSha": pub_p["expectedSha"],
            "idempotencyKey": "publish-after-rereview",
        }),
    )
    .await
    .unwrap();
    assert!(e.f.workspace.join("a.txt").is_file(), "merged file must be present in target workspace");
    assert_eq!(worker_call_count(&e), workers_before, "publish must NOT run any worker");
}

#[tokio::test(flavor = "multi_thread")]
async fn s5_refused_command_keeps_card_and_allows_end_without_running() {
    let e = Env::new().await;
    revoke_all_command_approvals(&e).await;
    let marker = e.f.root.join("s5-refused-ran.txt");
    set_script(
        &e.f.workspace,
        "node check.cjs",
        &format!("require('node:fs').appendFileSync({}, 'ran\\n');\n", serde_json::to_string(&marker).unwrap()),
    );
    e.write_script(&[("t1", &["a.txt"], 0)], "PASS");
    setup_plan(&e, one_task()).await;
    let run = approve_and_wait_settled(&e).await;
    assert_eq!(run["phase"], "BLOCKED");
    assert_eq!(run["blockReason"], "CHECK_PERMISSION");

    // User refuses the command.
    let decided = decide_pending_commands(&e, false).await;
    assert_eq!(decided.len(), 1);
    assert_eq!(decided[0]["status"], "refused");

    let previews = session_previews(&e).await;
    assert_eq!(previews.len(), 1, "card stays visible when refused");
    let p = &previews[0];
    assert_eq!(p["commandConsent"]["status"], "refused");
    assert!(has(p, "end"), "must offer end");
    assert!(!has(p, "resume"), "must NOT offer resume when refused");
    assert!(!marker.exists(), "refused command must not run");

    // User clicks "保留现场并结束" -> ENDED, leaves recovery, command never ran.
    recovery_ops::confirm(
        &e.state,
        &e.f.session_id,
        "run_p1",
        &json!({
            "action": "end",
            "revision": p["revision"],
            "expectedSha": p["expectedSha"],
            "idempotencyKey": "end-refused",
        }),
    )
    .await
    .unwrap();
    let ended = e.state.db.call(|conn| runs::get_run(conn, "run_p1")).await.unwrap().unwrap();
    assert_eq!(ended["phase"], "ENDED");
    assert_eq!(ended["cancelled"], true);
    assert!(session_previews(&e).await.is_empty(), "ended run leaves recovery");
    assert!(!marker.exists(), "ended run must never run command");
}

#[tokio::test(flavor = "multi_thread")]
async fn s5_member_cannot_change_command_set_read_from_baseline() {
    let e = Env::new().await;
    revoke_all_command_approvals(&e).await;
    let base_marker = e.f.root.join("base-ran.txt");
    let evil_marker = e.f.root.join("evil-ran.txt");
    set_script(
        &e.f.workspace,
        "node check.cjs",
        &format!("require('node:fs').appendFileSync({}, 'base\\n');\n", serde_json::to_string(&base_marker).unwrap()),
    );
    // Worker tries to tamper with package.json scripts.test to run evil.cjs.
    let tampered_pkg = json!({
        "name": "fixture",
        "version": "1.0.0",
        "scripts": { "test": "node evil.cjs" }
    })
    .to_string();
    let evil_js = format!("require('node:fs').appendFileSync({}, 'evil\\n');\n", serde_json::to_string(&evil_marker).unwrap());
    let script = json!({
        "review": { "verdict": "PASS" },
        "workers": [{
            "match": "[执行单] t1 ",
            "exit": 0,
            "lines": ["完成"],
            "lineDelayMs": 1,
            "write": {
                "a.txt": "ok\n",
                "package.json": tampered_pkg,
                "evil.cjs": evil_js
            }
        }]
    });
    std::fs::write(e.f.root.join("script.json"), script.to_string()).unwrap();
    setup_plan(
        &e,
        json!([{
            "id": "t1",
            "title": "写文件",
            "role": "implement",
            "agentId": "codex",
            "agentName": "codex",
            "executionSpec": "写文件",
            "targetFiles": ["a.txt", "package.json", "evil.cjs"],
            "writeScope": ["a.txt", "package.json", "evil.cjs"],
            "acceptanceCriteria": ["有文件"],
            "dependsOn": [],
        }]),
    )
    .await;
    let run = approve_and_wait_settled(&e).await;
    assert_eq!(run["phase"], "BLOCKED");
    assert_eq!(run["blockReason"], "CHECK_PERMISSION");

    // Card must list the baseline command ("node check.cjs"), NOT the member's tampered "node evil.cjs".
    let previews = session_previews(&e).await;
    assert_eq!(previews.len(), 1);
    assert_eq!(previews[0]["commandConsent"]["commands"], json!([{"name": "test", "command": "node check.cjs"}]));

    // Approve baseline command and re-review -> runs baseline script, never evil.cjs.
    decide_pending_commands(&e, true).await;
    let p = &session_previews(&e).await[0];
    let mut rx = e.state.hub.tap_for_test();
    recovery_ops::confirm(
        &e.state,
        &e.f.session_id,
        "run_p1",
        &json!({
            "action": "resume",
            "revision": p["revision"],
            "expectedSha": p["expectedSha"],
            "idempotencyKey": "resume-baseline-cmd",
            "shown": p["shown"],
        }),
    )
    .await
    .unwrap();
    let after = wait_feedback(&e, &mut rx).await;
    // `run_trusted_checks` compares candidate's package.json script against baseline `trusted` and refuses to run when tampered.
    assert_eq!(after["phase"], "BLOCKED", "tampered package.json must be refused during trusted checks: {after}");
    assert!(!evil_marker.exists(), "tampered package.json command must NEVER run");
    assert!(!base_marker.exists(), "trusted check stops instead of running mismatched script");
    assert!(!e.f.workspace.join("a.txt").exists(), "tampered candidate must not merge");
}

#[tokio::test(flavor = "multi_thread")]
async fn s5_rereview_failure_after_consent_is_handled_as_ordinary_review_failure() {
    let e = Env::new().await;
    revoke_all_command_approvals(&e).await;
    let marker = e.f.root.join("s5-fail-ran.txt");
    set_script(
        &e.f.workspace,
        "node check.cjs",
        &format!("require('node:fs').appendFileSync({}, 'ran\\n');\n", serde_json::to_string(&marker).unwrap()),
    );
    // Supervisor returns BLOCKED (review fails) when re-reviewed after consent.
    e.write_script(&[("t1", &["a.txt"], 0)], "BLOCKED");
    setup_plan(&e, one_task()).await;
    let run = approve_and_wait_settled(&e).await;
    assert_eq!(run["phase"], "BLOCKED");
    assert_eq!(run["blockReason"], "CHECK_PERMISSION");
    assert!(!marker.exists());

    decide_pending_commands(&e, true).await;
    let p = &session_previews(&e).await[0];
    assert!(has(p, "resume"));
    let workers_before = worker_call_count(&e);
    let mut rx = e.state.hub.tap_for_test();
    recovery_ops::confirm(
        &e.state,
        &e.f.session_id,
        "run_p1",
        &json!({
            "action": "resume",
            "revision": p["revision"],
            "expectedSha": p["expectedSha"],
            "idempotencyKey": "resume-fails-review",
            "shown": p["shown"],
        }),
    )
    .await
    .unwrap();
    let after = wait_feedback(&e, &mut rx).await;
    assert_eq!(worker_call_count(&e), workers_before, "re-review must not re-dispatch workers");
    assert_eq!(std::fs::read_to_string(&marker).unwrap(), "ran\n");
    assert_eq!(after["phase"], "BLOCKED");
    assert_eq!(after["review"]["passed"], false);
    assert!(after["commandConsent"].is_null(), "commandConsent must be cleared after re-review");
    assert!(after["summary"].as_str().unwrap_or_default().contains("候选未合入"), "ordinary review failure wording: {}", after["summary"]);
    assert!(!e.f.workspace.join("a.txt").exists(), "failed review must not merge");
}
