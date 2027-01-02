//! OPEN-1b: closing the remaining "paid for work, cannot get the result" gaps before the org switches are flipped.
//! 1. Reassigning a member in a running run checks G2 / P1 / P2.
//! 2. A registered, waiting run checks G2 / P1 / P2 before starting any member.
//! 3. Revoking review permission mid-run keeps the candidate, shows a truthful recovery card (#149),
//!    and allows review-only resume once restored.
//! 4. Swapping supervisor mid-run and revoking/removing the original author keeps the candidate,
//!    shows a truthful recovery card, and allows review-only resume once restored and switched back.

use std::path::Path;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::mention::test_hook;
use super::position_accept_tests::has;
use super::stopping::Caller;
use super::supervisor_fit_tests::{Case, Entry, Lost, organize};
use super::{dispatch, recovery, recovery_ops};

/// The run is registered and waits, as nobody the user agreed to is there any more; nobody was started yet.
async fn waiting(case: &Case) -> Value {
    test_hook::arm(&format!("dispatch_recorded:{}", case.e.f.session_id), |state| async move {
        state.cli_store.write().unwrap().retain(|c| ["claude", "opencode"].contains(&c["id"].as_str().unwrap()));
    });
    case.approve(Caller::Sync).await.unwrap();
    let run = case.run().await;
    assert_eq!((&run["phase"], case.started()), (&json!("RUNNING"), 0), "{run}");
    run
}

/// 开工时主控够格，做到一半被收走复核权，收尾停在 BLOCKED。
async fn taken_while_at_work() -> (Case, Value) {
    let case = Case::new(Entry::Approve).await;
    let state = case.e.state.clone();
    case.approve(Caller::Sync).await.unwrap();
    organize(&state, true, Lost::Review).await;
    let run = case.ended(&["BLOCKED", "PUBLISHED"]).await;
    // Wait briefly so any async worktree cleanup in finish::report would have run if not kept.
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!((&run["phase"], &run["blockReason"]), (&json!("BLOCKED"), &json!("REVIEW_NOT_PERMITTED")), "前提不成立：{run}");
    assert_eq!(case.started(), 1, "前提：成员做过、付过一次");
    (case, run)
}

/// 1 & 2a: Reassigning a waiting/running task to a member who outranks the supervisor (G2) must be refused
/// before starting anyone.
#[tokio::test(flavor = "multi_thread")]
async fn item1_2_reassigned_while_waiting_to_higher_rank_starts_nobody() {
    let mut case = Case::new(Entry::Approve).await;
    let run = waiting(&case).await;
    let agents = recovery::agents(&case.e.state, "claude").await;
    let seen = recovery::inspect(&case.e.state, &run, &agents, true).await.unwrap().preview;
    let offered = seen["suggestion"]["alternatives"].as_array().is_some_and(|a| a.iter().any(|o| o["id"] == "opencode"));
    if offered {
        let offer = seen["suggestion"]["alternatives"].as_array().unwrap().iter().find(|o| o["id"] == "opencode").unwrap().clone();
        let click = json!({"action": "reassign", "taskId": "a1", "agentId": "opencode", "shown": offer["shown"],
            "revision": seen["revision"], "expectedSha": seen["expectedSha"], "idempotencyKey": "over"});
        let got = recovery_ops::confirm(&case.e.state, &case.e.f.session_id, "run_p1", &click).await;
        assert!(got.is_err(), "高职级改派被放行了：{got:?}");
    }
    assert!(!offered, "预览不该把高职级成员列为可改派选项：{seen}");
    assert_eq!(case.started(), 0, "成员被启动并花钱了，主控根本不能复核");
    case.e.f.shutdown_current().await;
}

/// 1b: Reassigning a running/waiting task when the supervisor has lost review/supervise permission (P1/P2)
/// must be refused before starting anyone.
#[tokio::test(flavor = "multi_thread")]
async fn item1_running_reassign_refuses_when_supervisor_lost_permission() {
    let mut case = Case::new(Entry::Approve).await;
    // Give opencode rank 5 from the start so G2 passes, but hide opencode during approval so it is not on `routes`.
    case.e.sql("UPDATE org_positions SET rank = 5 WHERE id = 'pos_0000000000000002';").await;
    let all = case.e.state.cli_store.read().unwrap().clone();
    case.e.state.cli_store.write().unwrap().retain(|c| c["id"] != "opencode");
    let restore = all.clone();
    test_hook::arm(&format!("dispatch_recorded:{}", case.e.f.session_id), move |state| async move {
        let mut kept = restore;
        kept.retain(|c| ["claude", "opencode"].contains(&c["id"].as_str().unwrap()));
        *state.cli_store.write().unwrap() = kept;
    });
    case.approve(Caller::Sync).await.unwrap();
    let run = case.run().await;
    assert_eq!((&run["phase"], case.started()), (&json!("RUNNING"), 0), "{run}");
    let agents = recovery::agents(&case.e.state, "claude").await;
    let seen = recovery::inspect(&case.e.state, &run, &agents, true).await.unwrap().preview;
    let offer = seen["suggestion"]["alternatives"].as_array().unwrap().iter().find(|o| o["id"] == "opencode").unwrap().clone();
    // Now take away supervisor's review right before the user confirms reassign.
    organize(&case.e.state, true, Lost::Review).await;
    case.e.sql("UPDATE org_positions SET rank = 5 WHERE id = 'pos_0000000000000002';").await;
    let click = json!({"action": "reassign", "taskId": "a1", "agentId": "opencode", "shown": offer["shown"],
        "revision": seen["revision"], "expectedSha": seen["expectedSha"], "idempotencyKey": "lost-p2"});
    let got = recovery_ops::confirm(&case.e.state, &case.e.f.session_id, "run_p1", &click).await;
    assert!(got.is_err(), "主控失去复核权后改派仍被放行：{got:?}");
    assert_eq!(case.started(), 0, "主控不能复核，不应启动任何成员");
    case.e.f.shutdown_current().await;
}

/// 2b: Review right is taken while the run waits (0 started); then the worker returns.
/// Nobody may be started.
#[tokio::test(flavor = "multi_thread")]
async fn item2_taken_while_it_waits_starts_nobody() {
    let mut case = Case::new(Entry::Approve).await;
    let all = case.e.state.cli_store.read().unwrap().clone();
    waiting(&case).await;
    organize(&case.e.state, true, Lost::Review).await;
    *case.e.state.cli_store.write().unwrap() = all;
    dispatch::schedule(&case.e.state);
    let began = Instant::now();
    while case.e.state.orchestrator.registry().run("run_p1").is_some_and(|(_, c)| !c.feedback.load(std::sync::atomic::Ordering::SeqCst))
        && began.elapsed() < Duration::from_secs(15)
    {
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
    assert_eq!(case.started(), 0, "等待期间主控失权，不应启动任何成员");
    case.e.f.shutdown_current().await;
}

/// 3 & #149: Mid-run review permission revocation keeps the candidate worktree, shows a visible & truthful
/// recovery card (never saying "检查未通过"), and once restored allows review-only resume without re-running workers.
#[tokio::test(flavor = "multi_thread")]
async fn item3_revoked_mid_run_waits_in_recovery_and_resumes_review_only() {
    let (mut case, run) = taken_while_at_work().await;
    let tree = Path::new(run["candidatePath"].as_str().unwrap());
    assert!(tree.is_dir(), "候选工作树被删掉了：{run}");
    assert!(recovery::visible(&case.e.state, &run), "恢复列表里没有这一轮：{run}");

    // While permission is still missing: preview must be truthful (#149: no fake "检查未通过") and not offer resume yet.
    let while_revoked = case.e.preview(&run).await;
    let reason = while_revoked["reason"].as_str().unwrap_or_default();
    assert!(!reason.contains("检查未通过"), "#149 假话还在：{while_revoked}");
    assert!(has(&while_revoked, "end"), "应提供保留现场并结束：{while_revoked}");
    assert!(!has(&while_revoked, "resume"), "权限未还回时不应提供继续：{while_revoked}");

    // Give review permission back: now preview offers resume, and confirming it only re-reviews (started stays 1).
    organize(&case.e.state, true, Lost::Nothing).await;
    let seen = case.e.preview(&run).await;
    assert!(has(&seen, "resume"), "还回权限后没有“继续”：{seen}");
    let go = json!({"action": "resume", "revision": seen["revision"], "expectedSha": seen["expectedSha"],
        "idempotencyKey": crate::util::uuid_prefix(12), "shown": seen["shown"]});
    recovery_ops::confirm(&case.e.state, &case.e.f.session_id, "run_p1", &go).await.unwrap_or_else(|e| panic!("{}", e.message));
    let done = case.ended(&["REVIEWED", "BLOCKED"]).await;
    assert_eq!((&done["phase"], case.started()), (&json!("REVIEWED"), 1), "只重新复核，不再付一次成员的钱：{done}");
    case.e.f.shutdown_current().await;
}

/// 4 (SUPSWAP #3): Mid-run supervisor swap + original author loses supervise/review right (or becomes unavailable):
/// keeps candidate, visible in recovery with truthful reason, and once restored + swapped back, resumes review-only.
#[tokio::test(flavor = "multi_thread")]
async fn item4_swapped_supervisor_and_revoked_author_recovers_review_only() {
    let mut case = Case::new(Entry::Approve).await;
    let state = case.e.state.clone();
    case.approve(Caller::Sync).await.unwrap();
    // Swap session supervisor to opencode AND revoke claude's supervise right.
    let sid = case.e.f.session_id.clone();
    case.e.sql(format!("UPDATE sessions SET supervisor_agent_id = 'opencode' WHERE id = '{sid}';")).await;
    organize(&state, true, Lost::Lead).await;
    let run = case.ended(&["BLOCKED", "PUBLISHED"]).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!((&run["phase"], &run["blockReason"]), (&json!("BLOCKED"), &json!("REVIEW_NOT_PERMITTED")), "前提：{run}");
    assert_eq!(case.started(), 1, "前提：成员做过、付过一次");

    let tree = Path::new(run["candidatePath"].as_str().unwrap());
    assert!(tree.is_dir(), "候选工作树被删掉了：{run}");
    assert!(recovery::visible(&case.e.state, &run), "恢复列表里没有这一轮：{run}");
    let while_swapped = case.e.preview(&run).await;
    assert!(!while_swapped["reason"].as_str().unwrap_or_default().contains("检查未通过"), "{while_swapped}");
    assert!(has(&while_swapped, "end"), "{while_swapped}");

    // Restore claude's right AND switch session supervisor back to claude.
    organize(&state, true, Lost::Nothing).await;
    case.e.sql(format!("UPDATE sessions SET supervisor_agent_id = 'claude' WHERE id = '{sid}';")).await;
    let seen = case.e.preview(&run).await;
    assert!(has(&seen, "resume"), "换回主控并还回权限后应可只重新复核：{seen}");
    let go = json!({"action": "resume", "revision": seen["revision"], "expectedSha": seen["expectedSha"],
        "idempotencyKey": crate::util::uuid_prefix(12), "shown": seen["shown"]});
    recovery_ops::confirm(&case.e.state, &case.e.f.session_id, "run_p1", &go).await.unwrap_or_else(|e| panic!("{}", e.message));
    let done = case.ended(&["REVIEWED", "BLOCKED"]).await;
    assert_eq!((&done["phase"], case.started()), (&json!("REVIEWED"), 1), "只重新复核，不再付一次成员的钱：{done}");
    case.e.f.shutdown_current().await;
}

/// 4b (SUPSWAP #3 with unavailable reviewer): Mid-run supervisor swap + original author CLI becomes unavailable:
/// keeps candidate, visible in recovery with truthful reason, and once restored + swapped back, resumes review-only.
#[tokio::test(flavor = "multi_thread")]
async fn item4_swapped_supervisor_and_unavailable_author_recovers_review_only() {
    let mut case = Case::new(Entry::Approve).await;
    let all = case.e.state.cli_store.read().unwrap().clone();
    case.approve(Caller::Sync).await.unwrap();
    let sid = case.e.f.session_id.clone();
    case.e.sql(format!("UPDATE sessions SET supervisor_agent_id = 'opencode' WHERE id = '{sid}';")).await;
    // Uninstall claude mid-run so review stops with REVIEW_UNAVAILABLE.
    case.e.state.cli_store.write().unwrap().retain(|c| c["id"] != "claude");
    let run = case.ended(&["BLOCKED", "PUBLISHED"]).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!((&run["phase"], &run["blockReason"]), (&json!("BLOCKED"), &json!("REVIEW_UNAVAILABLE")), "前提：{run}");
    assert_eq!(case.started(), 1, "前提：成员做过、付过一次");

    let tree = Path::new(run["candidatePath"].as_str().unwrap());
    assert!(tree.is_dir(), "候选工作树被删掉了：{run}");
    assert!(recovery::visible(&case.e.state, &run), "恢复列表里没有这一轮：{run}");

    // Restore claude and switch supervisor back -> review-only resume works without re-running workers.
    *case.e.state.cli_store.write().unwrap() = all;
    case.e.sql(format!("UPDATE sessions SET supervisor_agent_id = 'claude' WHERE id = '{sid}';")).await;
    let seen = case.e.preview(&run).await;
    assert!(has(&seen, "resume"), "恢复主控后应可只重新复核：{seen}");
    let go = json!({"action": "resume", "revision": seen["revision"], "expectedSha": seen["expectedSha"],
        "idempotencyKey": crate::util::uuid_prefix(12), "shown": seen["shown"]});
    recovery_ops::confirm(&case.e.state, &case.e.f.session_id, "run_p1", &go).await.unwrap_or_else(|e| panic!("{}", e.message));
    let done = case.ended(&["REVIEWED", "BLOCKED"]).await;
    assert_eq!((&done["phase"], case.started()), (&json!("REVIEWED"), 1), "只重新复核，不再付一次成员的钱：{done}");
    case.e.f.shutdown_current().await;
}

/// 3b (planless): Direct `@member` dispatch whose review permission is revoked mid-run keeps its candidate branch,
/// shows a visible view/end-only recovery card (no resume/publish), and never says "检查未通过".
#[tokio::test(flavor = "multi_thread")]
async fn item3_planless_revoked_mid_run_waits_in_recovery_view_only() {
    let mut case = Case::new(Entry::Mention).await;
    let state = case.e.state.clone();
    case.begin().await.unwrap();
    organize(&state, true, Lost::Review).await;
    let run = case.ended(&["BLOCKED", "REVIEWED"]).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!((&run["phase"], &run["blockReason"]), (&json!("BLOCKED"), &json!("REVIEW_NOT_PERMITTED")), "前提：{run}");
    assert_eq!(case.started(), 1);
    assert!(recovery::visible(&case.e.state, &run), "无方案轮次在恢复列表里不见了：{run}");
    let seen = case.e.preview(&run).await;
    let reason = seen["reason"].as_str().unwrap_or_default();
    assert!(!reason.contains("检查未通过"), "{seen}");
    assert_eq!(seen["actions"], json!(["end"]), "无方案轮次只能保留现场并结束：{seen}");
    case.e.f.shutdown_current().await;
}

/// 5 (#175): Swapping supervisor while a plan waits on its card with enforced positions still refuses with 0 started.
#[tokio::test(flavor = "multi_thread")]
async fn item5_175_swap_while_waiting_with_enforced_positions_starts_nobody() {
    let mut case = Case::new(Entry::Approve).await;
    let sid = case.e.f.session_id.clone();
    case.e.sql(format!("UPDATE sessions SET supervisor_agent_id = 'opencode' WHERE id = '{sid}';")).await;
    let got = case.approve(Caller::Sync).await;
    assert!(got.is_err(), "换主控后旧方案不应批准：{got:?}");
    assert_eq!(case.started(), 0, "不应启动任何成员");
    case.e.f.shutdown_current().await;
}
