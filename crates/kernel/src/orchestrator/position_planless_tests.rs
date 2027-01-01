//! R7MR2 tests: planless runs (`@member` direct dispatch and MCP `dispatch_worker`) refused by position
//! always have a real, working recovery path (`end`), truthful copy without "改派", and leave
//! non-position-refused planless runs unchanged.

use std::path::Path;
use std::time::{Duration, Instant};

use rusqlite::params;
use serde_json::{Value, json};

use super::position_accept_tests::{Env, LIMIT, has, row};
use super::{complexity, intent, mention, position_limits, recovery, recovery_ops, runs};

async fn wait_first_settled(e: &Env) -> Value {
    let began = Instant::now();
    loop {
        let all = e.state.db.call(|conn| crate::repo::list_managed_runs(conn, None)).await.unwrap();
        if let Some(r) = all.into_iter().next()
            && r["settled"] == true
            && !["PREPARING", "RUNNING", "REVIEWING"].contains(&r["phase"].as_str().unwrap_or_default())
        {
            let rid = r["runId"].as_str().unwrap_or_default();
            let over = e.state.orchestrator.registry().run(rid).is_none_or(|(_, c)| c.feedback.load(std::sync::atomic::Ordering::SeqCst));
            if over {
                return r;
            }
        }
        assert!(began.elapsed() < LIMIT, "planless run did not finish");
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
}

async fn run_mention(e: &Env, files: &[&str], exit: i64) -> Value {
    e.write_script(&[("direct", files, exit)], "PASS");
    let sid = e.f.session_id.clone();
    let session = e.state.db.call(move |conn| crate::repo::get_session(conn, &sid)).await.unwrap().unwrap();
    let dir = intent::Directive {
        clean_content: "写 a1.txt".into(),
        target_agent_id: Some("codex".into()),
        explicit_skill_name: None,
        disable_prerequisites: true,
        confirm_plan: false,
        plan_only: false,
        thinking_mode: "auto".into(),
    };
    let assess = complexity::Assessment { mode: "auto".into(), level: complexity::Level::Low, reasons: vec![], score: 1 };
    mention::dispatch(&e.state, &session, &dir, &assess, vec![], "m0").await.unwrap();
    wait_first_settled(e).await
}

async fn run_mcp(e: &Env, files: &[&str], exit: i64) -> Value {
    e.write_script(&[("task_1", files, exit)], "PASS");
    let sid = e.f.session_id.clone();
    e.state
        .db
        .call(move |conn| Ok(conn.execute("UPDATE sessions SET require_plan_approval = 0 WHERE id = ?", params![sid])?))
        .await
        .unwrap();
    let args = json!({"agent_id": "codex", "task_title": "写文件", "execution_spec": "写 a1.txt", "target_files": ["a1.txt"]});
    crate::mcp::tools::dispatch_worker(&e.state, &args, &e.f.session_id).await.unwrap();
    wait_first_settled(e).await
}

async fn assert_planless_refused_card_and_end(e: &Env, run: &Value, task_id: &str, key: &str) {
    assert_eq!(run["phase"], "INTERRUPTED", "{run}");
    assert!(run["planId"].is_null(), "must have no planId: {run}");
    assert!(position_limits::has_refused(run), "{run}");
    assert!(recovery::visible(&e.state, run), "card must be visible: {run}");

    let summary = run["summary"].as_str().unwrap_or_default();
    assert!(!summary.contains("改派"), "finish summary must not mention 改派: {summary}");
    assert!(summary.contains("不会被收下"), "finish summary must explain refused changes are not accepted: {summary}");

    let seen = e.preview(run).await;
    assert_eq!(seen["actions"], json!(["end"]), "must offer end only: {seen}");
    assert!(!has(&seen, "reassign"), "must not offer reassign: {seen}");
    assert!(!has(&seen, "resume"), "must not offer resume: {seen}");
    assert!(seen["suggestion"].is_null(), "must not show reassign suggestion: {seen}");

    let card_reason = seen["reason"].as_str().unwrap_or_default();
    assert!(!card_reason.contains("改派"), "card reason must not mention 改派: {card_reason}");
    assert!(card_reason.contains("不会被收下"), "card reason must explain refused changes are not accepted: {card_reason}");

    let task = row(&seen, task_id);
    assert_eq!(task["status"], "blocked", "{task}");
    let task_reason = task["reason"].as_str().unwrap_or_default();
    assert_ne!(task_reason, "仅有历史记录", "must show real refusal reason, not history-only: {task}");
    assert!(task_reason.contains("a1.txt"), "task reason must name refused file: {task_reason}");
    assert!(task["files"].as_array().unwrap().contains(&json!("a1.txt")), "{task}");
    let wt = task["worktree"].as_str().unwrap_or_default();
    assert!(!wt.is_empty() && Path::new(wt).join("a1.txt").is_file(), "worktree must stay intact: {task}");

    // Clicking `end` transitions to ENDED, hides the card, and keeps worktree/candidate per existing `end` contract.
    let run_id = run["runId"].as_str().unwrap();
    let end = json!({"action": "end", "revision": seen["revision"], "expectedSha": seen["expectedSha"], "idempotencyKey": key});
    let res = recovery_ops::confirm(&e.state, &e.f.session_id, run_id, &end).await.unwrap();
    assert_eq!(res["ok"], true, "{res}");
    assert_eq!(res["duplicate"], false, "{res}");

    let rid = run_id.to_string();
    let ended = e.state.db.call(move |conn| runs::get_run(conn, &rid)).await.unwrap().unwrap();
    assert_eq!(ended["phase"], "ENDED", "{ended}");
    assert_eq!(ended["cancelled"], true, "{ended}");
    assert!(!recovery::visible(&e.state, &ended), "card must disappear after end: {ended}");
    assert!(Path::new(wt).join("a1.txt").is_file(), "existing end rule preserves worktree");
}

#[tokio::test(flavor = "multi_thread")]
async fn mention_refused_single_task_end_and_truthful_copy() {
    let mut e = Env::new().await;
    e.organize(true, &[("codex", json!({"writeScope": ["docs/"]})), ("opencode", json!({}))]).await;
    let run = run_mention(&e, &["a1.txt"], 0).await;
    assert_planless_refused_card_and_end(&e, &run, "direct", "k-mention-single").await;
    e.f.shutdown_current().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn mention_refused_cancelled_then_end() {
    let mut e = Env::new().await;
    e.organize(true, &[("codex", json!({"writeScope": ["docs/"]})), ("opencode", json!({}))]).await;
    let mut run = run_mention(&e, &["a1.txt"], 0).await;
    run["cancelled"] = json!(true);
    let rid = run["runId"].as_str().unwrap().to_string();
    let patched = run.clone();
    let run = e.state.db.call(move |conn| runs::save_run(conn, &rid, &patched)).await.unwrap();
    assert_planless_refused_card_and_end(&e, &run, "direct", "k-mention-cancel").await;
    e.f.shutdown_current().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn mention_refused_survives_restart_then_end() {
    let mut e = Env::new().await;
    e.organize(true, &[("codex", json!({"writeScope": ["docs/"]})), ("opencode", json!({}))]).await;
    let run = run_mention(&e, &["a1.txt"], 0).await;
    let rid = run["runId"].as_str().unwrap().to_string();
    e.restart().await;
    let run_after = e.state.db.call(move |conn| runs::get_run(conn, &rid)).await.unwrap().unwrap();
    assert_planless_refused_card_and_end(&e, &run_after, "direct", "k-mention-restart").await;
    e.f.shutdown_current().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn mcp_refused_single_task_end_and_truthful_copy() {
    let mut e = Env::new().await;
    e.organize(true, &[("codex", json!({"writeScope": ["docs/"]})), ("opencode", json!({}))]).await;
    let run = run_mcp(&e, &["a1.txt"], 0).await;
    assert_planless_refused_card_and_end(&e, &run, "task_1", "k-mcp-single").await;
    e.f.shutdown_current().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn mcp_refused_cancelled_then_end() {
    let mut e = Env::new().await;
    e.organize(true, &[("codex", json!({"writeScope": ["docs/"]})), ("opencode", json!({}))]).await;
    let mut run = run_mcp(&e, &["a1.txt"], 0).await;
    run["cancelled"] = json!(true);
    let rid = run["runId"].as_str().unwrap().to_string();
    let patched = run.clone();
    let run = e.state.db.call(move |conn| runs::save_run(conn, &rid, &patched)).await.unwrap();
    assert_planless_refused_card_and_end(&e, &run, "task_1", "k-mcp-cancel").await;
    e.f.shutdown_current().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn mcp_refused_survives_restart_then_end() {
    let mut e = Env::new().await;
    e.organize(true, &[("codex", json!({"writeScope": ["docs/"]})), ("opencode", json!({}))]).await;
    let run = run_mcp(&e, &["a1.txt"], 0).await;
    let rid = run["runId"].as_str().unwrap().to_string();
    e.restart().await;
    let run_after = e.state.db.call(move |conn| runs::get_run(conn, &rid)).await.unwrap().unwrap();
    assert_planless_refused_card_and_end(&e, &run_after, "task_1", "k-mcp-restart").await;
    e.f.shutdown_current().await;
}

// Non-position-refused planless INTERRUPTED run (e.g. interrupted by restart) must keep pre-existing behavior untouched.
#[tokio::test(flavor = "multi_thread")]
async fn planless_non_position_interrupted_unchanged() {
    let mut e = Env::new().await;
    e.organize(false, &[("codex", json!({}))]).await;
    let mut run = run_mention(&e, &["a1.txt"], 1).await;
    run["phase"] = json!("INTERRUPTED");
    let rid = run["runId"].as_str().unwrap().to_string();
    let patched = run.clone();
    let run = e.state.db.call(move |conn| runs::save_run(conn, &rid, &patched)).await.unwrap();
    assert_eq!(run["phase"], "INTERRUPTED", "{run}");
    assert!(!position_limits::has_refused(&run), "{run}");
    assert!(recovery::visible(&e.state, &run), "{run}");
    let seen = e.preview(&run).await;
    assert_eq!(seen["actions"], json!([]), "non-position planless run must keep empty actions: {seen}");
    assert_eq!(seen["reason"], "缺少完整审批或执行记录，仅可查看", "{seen}");
    e.f.shutdown_current().await;
}

#[path = "acc_r7mr2_tests.rs"]
mod acc_r7mr2_tests;

#[path = "acc_r7mr3_tests.rs"]
mod acc_r7mr3_tests;

#[path = "acc_r7mr4_tests.rs"]
mod acc_r7mr4_tests;
