//! DLV2C verification tests:
//! - Blocker 3 end-to-end: finish message and recovery button agree on cli-exit relay budget.
//! - Blocker 4 + Blind spot A2: kept refs are dropped on all three merge/reconcile success paths
//!   (auto publish, recovery publish, restart reconcile).
//! - Blocker 4: unmerged endings (blocked, cancelled, recovery end) keep refs, tell the user
//!   truthfully with runnable git checkout/delete commands, and executing those commands really
//!   recovers the member's commit and deletes the ref.
//! - Blocker 4 + Blind spot A7: worker rework tells "上一次提交的内容已另存在…"; write-ref failure,
//!   unreadable branch tip, and post-pin branch-delete failure never rework in place and never emit
//!   English `The managed Git worktree already exists`.
//! - Blocker 4 #6: member `git stash` triggers Drift (`FAILED`, no rework, worktree kept).

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use serde_json::{Map, Value, json};
use tokio::sync::{Mutex, watch};

use super::complexity::Level;
use super::git_run::RunIntegration;
use super::lineup::Pinned;
use super::managed::{Run, TaskState};
use super::position_accept_tests::Env;
use super::receipt::{Exit, ReceiptInput, ReceiptMeta, receipt_with};
use super::recovery_matrix_tests::git;
use super::stopping::Stops;
use super::worker::{Job, RunOutcome, lifecycle_with};
use super::{carry_on, finish, recovery_ops, runs};
use crate::worktree::{self, Answers, Context, Preserved, Worktrees};

async fn run_git_ok(dir: &Path, args: &[&str]) -> String {
    let out = crate::worktree::git(dir, args).await;
    assert!(out.ok, "git {args:?} failed: {}", out.stderr);
    out.stdout.trim().to_string()
}

async fn init_src_repo(e: &Env) -> String {
    std::fs::create_dir_all(e.f.workspace.join("src")).unwrap();
    std::fs::write(e.f.workspace.join("src/a.txt"), "base\n").unwrap();
    git(&e.f.workspace, &["add", "--", "src/a.txt"]);
    git(&e.f.workspace, &["commit", "-m", "add src/a.txt"]);
    run_git_ok(&e.f.workspace, &["rev-parse", "HEAD"]).await
}

async fn make_pinned_commit(ws: &Path, base: &str, run_id: &str, attempt_id: &str, body: &str) -> (String, String) {
    let tmp_wt = crate::util::test_dir(&format!("dlv2c-pin-{attempt_id}"));
    let branch = format!("agentoffice/tmp-{attempt_id}");
    run_git_ok(ws, &["worktree", "add", "-b", &branch, &tmp_wt.to_string_lossy(), base]).await;
    std::fs::write(tmp_wt.join("src/a.txt"), body).unwrap();
    run_git_ok(&tmp_wt, &["add", "--", "src/a.txt"]).await;
    run_git_ok(&tmp_wt, &["commit", "-m", "member self commit"]).await;
    let tip = run_git_ok(&tmp_wt, &["rev-parse", "HEAD"]).await;
    let keep_ref = worktree::kept_ref_name(run_id, attempt_id);
    run_git_ok(ws, &["update-ref", &keep_ref, &tip]).await;
    run_git_ok(ws, &["worktree", "remove", "--force", &tmp_wt.to_string_lossy()]).await;
    run_git_ok(ws, &["branch", "-D", &branch]).await;
    (keep_ref, tip)
}

fn sample_task() -> Value {
    json!({
        "id": "t1",
        "title": "修改 a.txt",
        "executionSpec": "修改 src/a.txt",
        "role": "implement",
        "agentId": "codex",
        "writeScope": ["src"],
        "targetFiles": ["src/a.txt"],
        "dependsOn": [],
        "acceptanceCriteria": ["a.txt 已更新"],
    })
}

async fn insert_thread_and_plan(
    e: &Env,
    run_id: &str,
    plan_id: &str,
    thread_id: &str,
    status: &str,
    max_attempts: i64,
    original_sha: &str,
) {
    let sid = e.f.session_id.clone();
    let tid = thread_id.to_string();
    let st = status.to_string();
    let task = sample_task();
    let plan_payload = json!({
        "planId": plan_id,
        "runId": run_id,
        "status": "APPROVED",
        "revisionCount": 0,
        "originalGoal": "修改 a.txt",
        "attachmentIds": [],
        "disablePrerequisites": false,
        "planMarkdown": "方案",
        "proposedTasks": [task],
        "graphVersion": 1,
        "previousStageSha": original_sha,
    });
    let mid = format!("m_{plan_id}");
    e.state
        .db
        .call(move |conn| {
            conn.execute(
                "INSERT INTO thread_nodes (id, session_id, agent_id, agent_name, title, status, attempt, max_attempts, created_at, updated_at)
                 VALUES (?, ?, 'codex', 'Codex', '修改 a.txt', ?, 1, ?, 10, 10)",
                rusqlite::params![tid, sid, st, max_attempts],
            )?;
            conn.execute(
                "INSERT INTO messages (id, session_id, sender_id, sender_name, type, content, attachments_json, plan_payload_json, timestamp)
                 VALUES (?, ?, 'claude', '主控', 'PLAN_APPROVAL_CARD', '方案', '[]', ?, 11)",
                rusqlite::params![mid, sid, plan_payload.to_string()],
            )?;
            Ok(())
        })
        .await
        .unwrap();
}

// =========================================================================
// Blocker 3 E2E: finish.rs wording and recovery button agree on cli-exit budget
// =========================================================================

#[tokio::test]
async fn blocker3_finish_wording_and_recovery_button_agree_on_three_cli_exits() {
    let e = Env::new().await;
    let base = init_src_repo(&e).await;
    let run_id = "run_p_b3_ex";
    let integ = Arc::new(RunIntegration::open(&e.f.workspace, run_id).await.unwrap());
    let wt_path = e.f.root.join("worktrees").join(&e.f.session_id).join("th_b3_ex");
    let branch = "agentoffice/th_b3_ex".to_string();
    git(&e.f.workspace, &["worktree", "add", "-b", &branch, &wt_path.to_string_lossy(), &base]);
    insert_thread_and_plan(&e, run_id, "p_b3_ex", "th_b3_ex", "FAILED", 6, &integ.original_head).await;
    // Update thread to match checkpoint verification in recovery::inspect.
    let wt_str = wt_path.to_string_lossy().to_string();
    e.state
        .db
        .call(move |conn| {
            conn.execute(
                "UPDATE thread_nodes SET worktree_path = ?, receipt_json = ? WHERE id = 'th_b3_ex'",
                rusqlite::params![wt_str, json!({"status": "FAILED", "summary": "CLI 已退出"}).to_string()],
            )?;
            Ok(())
        })
        .await
        .unwrap();

    let (_tx, abort) = watch::channel(false);
    let mut states = HashMap::new();
    states.insert("t1".into(), TaskState::Failed);
    let mut locks = Map::new();
    locks.insert("t1".into(), json!("codex"));
    let mut run = Run {
        run_id: run_id.into(),
        session_id: e.f.session_id.clone(),
        user_goal: "修改 a.txt".into(),
        thread_ids: vec!["th_b3_ex".into()],
        feedback_emitted: false,
        workspace: e.f.workspace.to_string_lossy().into_owned(),
        workspace_key: e.f.workspace.to_string_lossy().into_owned(),
        policy: e.state.db.call(|conn| super::store::read_policy(conn)).await.unwrap(),
        supervisor_id: "claude".into(),
        tasks: vec![sample_task()],
        threads: vec![("t1".into(), "th_b3_ex".into())],
        states,
        commits: HashMap::new(),
        locks,
        levels: HashMap::new(),
        cancelled: false,
        finalizing: false,
        evidence: Map::new(),
        integration: Some(integ.clone()),
        allow_auto_publish: true,
        abort,
        candidate_sha: base.clone(),
        disable_prerequisites: false,
        stops: Arc::new(Stops::default()),
        not_begun: None,
        unstarted: vec![],
    };
    run.evidence.insert("planId".into(), json!("p_b3_ex"));
    run.evidence.insert("revisionCount".into(), json!(0));
    run.evidence.insert("attachmentIds".into(), json!([]));
    run.evidence.insert("disablePrerequisites".into(), json!(false));
    for i in 1..=3 {
        run.attempts_mut().push(json!({
            "id": format!("att_ex_{i}"),
            "threadId": "th_b3_ex",
            "taskId": "t1",
            "agentId": "codex",
            "input": base,
            "dependencies": {},
            "path": wt_path.to_string_lossy(),
            "branch": branch,
            "startedAt": 1000 * i,
            "exitedAt": 1000 * i + 500,
            "receipt": "FAILED",
            "exitCode": 1,
            "checkpoint": {"kind": "cli-exit", "model": "gpt-5"},
        }));
    }

    finish::finish(&e.state, Arc::new(Mutex::new(run))).await;

    let stored = e.state.db.call(|conn| runs::get_run(conn, run_id)).await.unwrap().unwrap();
    let summary = stored["summary"].as_str().unwrap_or_default();
    assert!(summary.contains("有任务已用尽尝试预算，请人工核对。"), "finish.rs must report exhausted after 3 cli-exits, got: {summary}");
    assert!(
        !summary.contains("请在断点接力中核对后再续做。"),
        "finish.rs must not promise resume when 3 cli-exits exhausted relay budget: {summary}"
    );

    let seen = e.preview(&stored).await;
    let actions = seen["actions"].as_array().cloned().unwrap_or_default();
    assert!(!actions.contains(&json!("resume")), "recovery must not offer resume button when exhausted: {seen}");
}

// =========================================================================
// Blocker 4 + Blind spot A2: All three success paths drop kept refs
// =========================================================================

#[tokio::test]
async fn blocker4_a2_auto_publish_drops_kept_refs() {
    let e = Env::new().await;
    let base = init_src_repo(&e).await;
    let run_id = "run_auto_drop";
    let integ = Arc::new(RunIntegration::open(&e.f.workspace, run_id).await.unwrap());
    let (keep_ref, _tip) = make_pinned_commit(&e.f.workspace, &base, run_id, "att1", "pinned v1\n").await;
    assert!(Answers::never_reused().tip(&e.f.workspace, &keep_ref).await.unwrap().is_some());

    let (_tx, abort) = watch::channel(false);
    let mut run = Run {
        run_id: run_id.into(),
        session_id: e.f.session_id.clone(),
        user_goal: "修改 a.txt".into(),
        thread_ids: vec![],
        feedback_emitted: false,
        workspace: e.f.workspace.to_string_lossy().into_owned(),
        workspace_key: e.f.workspace.to_string_lossy().into_owned(),
        policy: e.state.db.call(|conn| super::store::read_policy(conn)).await.unwrap(),
        supervisor_id: "claude".into(),
        tasks: vec![sample_task()],
        threads: vec![],
        states: HashMap::new(),
        commits: HashMap::new(),
        locks: Map::new(),
        levels: HashMap::new(),
        cancelled: false,
        finalizing: true,
        evidence: Map::new(),
        integration: Some(integ.clone()),
        allow_auto_publish: true,
        abort,
        candidate_sha: base.clone(),
        disable_prerequisites: false,
        stops: Arc::new(Stops::default()),
        not_begun: None,
        unstarted: vec![],
    };
    run.evidence.insert("schemaVersion".into(), json!(1));
    run.evidence
        .insert(carry_on::KEPT_REFS.into(), json!([{"attempt": 1, "attemptId": "att1", "taskId": "t1", "ref": keep_ref, "sha": base}]));
    let snap0 = run.snapshot("RUNNING", None);
    e.state.db.call(move |conn| runs::save_run(conn, run_id, &snap0).map(|_| ())).await.unwrap();

    finish::report(
        &e.state,
        &mut run,
        &[],
        &base,
        false,
        finish::Ended {
            phase: "PUBLISHED",
            result: "主控验收通过，已自动合入。".into(),
            reviewed: true,
            keep: false,
            back: false,
            placed: false,
            beside: None,
        },
    )
    .await;

    let stored = e.state.db.call(move |conn| runs::get_run(conn, run_id)).await.unwrap().unwrap();
    assert_eq!(stored["phase"], json!("PUBLISHED"), "finish::report must persist PUBLISHED: {stored}");
    assert_eq!(
        Answers::never_reused().tip(&e.f.workspace, &keep_ref).await.unwrap(),
        None,
        "auto publish success via finish::report must drop kept refs"
    );
}

#[tokio::test]
async fn blocker4_a2_recovery_publish_and_reconcile_drop_kept_refs() {
    // Path 2: recovery publish (`recovery_ops::confirm(..., "publish")`) drops kept refs.
    {
        let e = Env::new().await;
        let base = init_src_repo(&e).await;
        let run_id = "run_p_rec_pub";
        let integ = Arc::new(RunIntegration::open(&e.f.workspace, run_id).await.unwrap());
        let (keep_ref, tip) = make_pinned_commit(&e.f.workspace, &base, run_id, "att1", "old commit\n").await;
        assert!(Answers::never_reused().tip(&e.f.workspace, &keep_ref).await.unwrap().is_some());

        // Stage a real commit on candidate branch.
        std::fs::write(integ.execution_path.join("src/a.txt"), "final reviewed\n").unwrap();
        run_git_ok(&integ.execution_path, &["add", "--", "src/a.txt"]).await;
        run_git_ok(&integ.execution_path, &["commit", "-m", "final"]).await;
        let cand_sha = run_git_ok(&integ.execution_path, &["rev-parse", "HEAD"]).await;
        insert_thread_and_plan(&e, run_id, "p_rec_pub", "th_rec_pub", "DONE", 6, &base).await;
        e.state
            .db
            .call(|conn| {
                conn.execute(
                    "UPDATE thread_nodes SET receipt_json = ? WHERE id = 'th_rec_pub'",
                    [json!({"status": "PASSED", "summary": "ok"}).to_string()],
                )?;
                Ok(())
            })
            .await
            .unwrap();
        let ws_key = e.f.workspace.to_string_lossy().to_string();
        let ws_k = ws_key.clone();
        let policy = e
            .state
            .db
            .call(move |conn| {
                let mut p = super::store::read_policy(conn)?;
                p["approvedVerificationChecksByWorkspace"][&ws_k] = json!(["test"]);
                conn.execute(
                    "INSERT INTO app_settings (key, value_json, updated_at) VALUES ('routing_policy', ?, 1)
                     ON CONFLICT(key) DO UPDATE SET value_json = excluded.value_json, updated_at = 1",
                    [p.to_string()],
                )?;
                Ok(p)
            })
            .await
            .unwrap();
        let attempts_val = json!([{
            "id": "att2",
            "threadId": "th_rec_pub",
            "taskId": "t1",
            "agentId": "codex",
            "input": base,
            "dependencies": {},
            "before": base,
            "after": cand_sha,
            "startedAt": 1000,
            "exitedAt": 2000,
            "receipt": "PASSED",
            "exitCode": 0,
        }]);
        let quality = super::delivery::quality_report(
            &[sample_task()],
            attempts_val.as_array().unwrap(),
            "claude",
            &cand_sha,
            &["test".to_string()],
            1,
            Some(&super::delivery::Verdict {
                verdict: "PASS",
                reasons: vec![super::delivery::Reason {
                    message: "ok".into(),
                    evidence: vec!["diff".into(), "check:test".into()],
                    tasks: vec!["t1".into()],
                    criteria: vec!["t1:1".into()],
                }],
                partial: None,
            }),
        );
        let mut run_val = json!({
            "schemaVersion": 1,
            "runId": run_id,
            "planId": "p_rec_pub",
            "revisionCount": 0,
            "attachmentIds": [],
            "disablePrerequisites": false,
            "sessionId": e.f.session_id,
            "workspace": ws_key,
            "workspaceKey": ws_key,
            "repository": integ.repository,
            "originalBranch": integ.original_branch,
            "originalSha": base,
            "candidateBranch": integ.candidate_branch,
            "candidatePath": integ.execution_path.to_string_lossy(),
            "candidateSha": cand_sha,
            "supervisorId": "claude",
            "goal": "修改 a.txt",
            "policy": policy,
            "allowAutoPublish": true,
            "resumed": true,
            "phase": "REVIEWED",
            "settled": true,
            "revision": 1,
        });
        run_val["tasks"] = json!([sample_task()]);
        run_val["taskThreads"] = json!({"t1": "th_rec_pub"});
        run_val["threadIds"] = json!(["th_rec_pub"]);
        run_val["lockedAgentIds"] = json!({"t1": "codex"});
        run_val["attempts"] = attempts_val;
        run_val["quality"] = quality;
        run_val["preflight"] = json!({"sha": cand_sha, "results": [{"name": "test", "exitCode": 0, "status": "passed"}]});
        run_val["review"] = json!({"passed": true, "sha": cand_sha, "checks": ["test"], "reasons": ["ok"]});
        run_val["keptRefs"] = json!([{"attempt": 1, "attemptId": "att1", "taskId": "t1", "ref": keep_ref, "sha": tip}]);
        let rv = run_val.clone();
        e.state.db.call(move |conn| runs::save_run(conn, run_id, &rv).map(|_| ())).await.unwrap();

        let preview = e.preview(&run_val).await;
        let pub_req = json!({
            "action": "publish",
            "revision": 1,
            "expectedSha": cand_sha,
            "idempotencyKey": "k-pub-drop",
            "shown": preview["shown"],
        });
        let res = recovery_ops::confirm(&e.state, &e.f.session_id, run_id, &pub_req).await.unwrap();
        assert_eq!(res["ok"], json!(true));
        assert_eq!(
            Answers::never_reused().tip(&e.f.workspace, &keep_ref).await.unwrap(),
            None,
            "recovery publish success must drop kept refs"
        );
    }

    // Path 3: restart reconcile (`recovery_ops::reconcile`) drops kept refs.
    {
        let e = Env::new().await;
        let base = init_src_repo(&e).await;
        let run_id = "run_p_reconcile_drop";
        let (keep_ref, tip) = make_pinned_commit(&e.f.workspace, &base, run_id, "att1", "old commit\n").await;
        assert!(Answers::never_reused().tip(&e.f.workspace, &keep_ref).await.unwrap().is_some());

        let target = super::git_run::RunIntegration::target(&e.f.workspace).await.unwrap();
        let (repo_root, orig_branch) = (target.repository, target.original_branch);
        // Land a commit on main to simulate already-merged run before restart.
        std::fs::write(e.f.workspace.join("src/a.txt"), "landed before restart\n").unwrap();
        run_git_ok(&e.f.workspace, &["add", "--", "src/a.txt"]).await;
        run_git_ok(&e.f.workspace, &["commit", "-m", "landed"]).await;
        let landed_sha = run_git_ok(&e.f.workspace, &["rev-parse", "HEAD"]).await;
        insert_thread_and_plan(&e, run_id, "p_reconcile_drop", "th_rec_drop", "DONE", 6, &base).await;
        e.state
            .db
            .call(|conn| {
                conn.execute(
                    "UPDATE thread_nodes SET receipt_json = ? WHERE id = 'th_rec_drop'",
                    [json!({"status": "PASSED", "summary": "ok"}).to_string()],
                )?;
                Ok(())
            })
            .await
            .unwrap();
        let ws_key = e.f.workspace.to_string_lossy().to_string();
        let ws_k = ws_key.clone();
        let policy = e
            .state
            .db
            .call(move |conn| {
                let mut p = super::store::read_policy(conn)?;
                p["approvedVerificationChecksByWorkspace"][&ws_k] = json!(["test"]);
                conn.execute(
                    "INSERT INTO app_settings (key, value_json, updated_at) VALUES ('routing_policy', ?, 1)
                     ON CONFLICT(key) DO UPDATE SET value_json = excluded.value_json, updated_at = 1",
                    [p.to_string()],
                )?;
                Ok(p)
            })
            .await
            .unwrap();
        let attempts_val = json!([{
            "id": "att2",
            "threadId": "th_rec_drop",
            "taskId": "t1",
            "agentId": "codex",
            "input": base,
            "dependencies": {},
            "before": base,
            "after": landed_sha,
            "startedAt": 1000,
            "exitedAt": 2000,
            "receipt": "PASSED",
            "exitCode": 0,
        }]);
        let quality = super::delivery::quality_report(
            &[sample_task()],
            attempts_val.as_array().unwrap(),
            "claude",
            &landed_sha,
            &["test".to_string()],
            1,
            Some(&super::delivery::Verdict {
                verdict: "PASS",
                reasons: vec![super::delivery::Reason {
                    message: "ok".into(),
                    evidence: vec!["diff".into(), "check:test".into()],
                    tasks: vec!["t1".into()],
                    criteria: vec!["t1:1".into()],
                }],
                partial: None,
            }),
        );
        let mut run_val = json!({
            "schemaVersion": 1,
            "runId": run_id,
            "planId": "p_reconcile_drop",
            "revisionCount": 0,
            "attachmentIds": [],
            "disablePrerequisites": false,
            "sessionId": e.f.session_id,
            "workspace": ws_key,
            "workspaceKey": ws_key,
            "repository": repo_root,
            "originalBranch": orig_branch,
            "originalSha": base,
            "candidateSha": landed_sha,
            "publishIntent": landed_sha,
            "supervisorId": "claude",
            "goal": "修改 a.txt",
            "policy": policy,
            "allowAutoPublish": true,
            "phase": "PUBLISHED",
            "settled": false,
            "revision": 1,
        });
        run_val["tasks"] = json!([sample_task()]);
        run_val["taskThreads"] = json!({"t1": "th_rec_drop"});
        run_val["threadIds"] = json!(["th_rec_drop"]);
        run_val["lockedAgentIds"] = json!({"t1": "codex"});
        run_val["attempts"] = attempts_val;
        run_val["quality"] = quality;
        run_val["preflight"] = json!({"sha": landed_sha, "results": [{"name": "test", "exitCode": 0, "status": "passed"}]});
        run_val["review"] = json!({"passed": true, "sha": landed_sha, "checks": ["test"], "reasons": ["ok"]});
        run_val["keptRefs"] = json!([{"attempt": 1, "attemptId": "att1", "taskId": "t1", "ref": keep_ref, "sha": tip}]);
        e.state.db.call(move |conn| runs::save_run(conn, run_id, &run_val).map(|_| ())).await.unwrap();

        recovery_ops::reconcile(&e.state).await;

        assert_eq!(
            Answers::never_reused().tip(&e.f.workspace, &keep_ref).await.unwrap(),
            None,
            "restart reconcile success must drop kept refs"
        );
    }
}

// =========================================================================
// Blocker 4: Unmerged endings keep refs, tell user truthfully, and the exact
// commands shown to the user really recover the commit and delete the ref
// =========================================================================

#[tokio::test]
async fn blocker4_unmerged_endings_keep_refs_and_shown_commands_really_work() {
    let e = Env::new().await;
    let base = init_src_repo(&e).await;
    let run_id = "run_p_unmerged_kept";
    let integ = Arc::new(RunIntegration::open(&e.f.workspace, run_id).await.unwrap());
    let (keep_ref, tip) = make_pinned_commit(&e.f.workspace, &base, run_id, "att1", "precious member work\n").await;
    let wt_path = e.f.root.join("worktrees").join(&e.f.session_id).join("th_kept_end");
    let branch = "agentoffice/th_kept_end".to_string();
    git(&e.f.workspace, &["worktree", "add", "-b", &branch, &wt_path.to_string_lossy(), &base]);
    std::fs::write(wt_path.join("src/a.txt"), "latest work\n").unwrap();
    insert_thread_and_plan(&e, run_id, "p_unmerged_kept", "th_kept_end", "FAILED", 6, &integ.original_head).await;

    let (_tx, abort) = watch::channel(false);
    let mut states = HashMap::new();
    states.insert("t1".into(), TaskState::Failed);
    let mut run = Run {
        run_id: run_id.into(),
        session_id: e.f.session_id.clone(),
        user_goal: "修改 a.txt".into(),
        thread_ids: vec!["th_kept_end".into()],
        feedback_emitted: false,
        workspace: e.f.workspace.to_string_lossy().into_owned(),
        workspace_key: e.f.workspace.to_string_lossy().into_owned(),
        policy: e.state.db.call(|conn| super::store::read_policy(conn)).await.unwrap(),
        supervisor_id: "claude".into(),
        tasks: vec![sample_task()],
        threads: vec![("t1".into(), "th_kept_end".into())],
        states,
        commits: HashMap::new(),
        locks: Map::new(),
        levels: HashMap::new(),
        cancelled: false,
        finalizing: false,
        evidence: Map::new(),
        integration: Some(integ.clone()),
        allow_auto_publish: true,
        abort,
        candidate_sha: base.clone(),
        disable_prerequisites: false,
        stops: Arc::new(Stops::default()),
        not_begun: None,
        unstarted: vec![],
    };
    run.evidence.insert("planId".into(), json!("p_unmerged_kept"));
    run.evidence.insert("revisionCount".into(), json!(0));
    run.evidence.insert("attachmentIds".into(), json!([]));
    run.evidence.insert("disablePrerequisites".into(), json!(false));
    run.evidence
        .insert(carry_on::KEPT_REFS.into(), json!([{"attempt": 1, "attemptId": "att1", "taskId": "t1", "ref": keep_ref, "sha": tip}]));
    run.attempts_mut().push(json!({
        "id": "att2",
        "threadId": "th_kept_end",
        "taskId": "t1",
        "agentId": "codex",
        "input": base,
        "dependencies": {},
        "path": wt_path.to_string_lossy(),
        "branch": branch,
        "startedAt": 1000,
        "exitedAt": 2000,
        "receipt": "PASSED",
        "exitCode": 0,
        "refused": "仓库钩子拒绝了提交",
    }));

    finish::finish(&e.state, Arc::new(Mutex::new(run))).await;

    // 1. Ref is kept and finish summary tells count, attempt number, exact ref, checkout & delete commands.
    assert_eq!(Answers::never_reused().tip(&e.f.workspace, &keep_ref).await.unwrap().as_deref(), Some(tip.as_str()));
    let stored = e.state.db.call(|conn| runs::get_run(conn, run_id)).await.unwrap().unwrap();
    let summary = stored["summary"].as_str().unwrap_or_default();
    assert!(summary.contains("保留了 1 份"), "summary must state count: {summary}");
    assert!(summary.contains("第 1 次尝试"), "summary must state attempt number: {summary}");
    assert!(summary.contains(&keep_ref), "summary must name exact ref: {summary}");

    // 2. Recovery card reason also surfaces the kept ref note before clicking end.
    let preview = e.preview(&stored).await;
    let card_reason = preview["reason"].as_str().unwrap_or_default();
    assert!(card_reason.contains(&keep_ref), "recovery card must show kept ref: {card_reason}");

    // 3. Clicking "end" keeps the ref and posts a system message with the exact ref and commands.
    let end_req = json!({
        "action": "end",
        "revision": stored["revision"],
        "expectedSha": stored["candidateSha"],
        "idempotencyKey": "k-end-kept",
    });
    recovery_ops::confirm(&e.state, &e.f.session_id, run_id, &end_req).await.unwrap();
    assert_eq!(Answers::never_reused().tip(&e.f.workspace, &keep_ref).await.unwrap().as_deref(), Some(tip.as_str()));
    let sid = e.f.session_id.clone();
    let msgs = e.state.db.call(move |conn| crate::repo::list_messages(conn, &sid)).await.unwrap();
    let end_msg = msgs.iter().rev().find(|m| m["type"] == "SYSTEM_EVENT").expect("end must post system message for kept refs");
    let end_text = end_msg["content"].as_str().unwrap_or_default();
    assert!(end_text.contains(&keep_ref), "end message must contain kept ref: {end_text}");

    // 4. Actually extract and run the exact `git checkout -b ...` and `git update-ref -d ...` commands from the text!
    let checkout_cmd =
        end_text.split("取回：`").nth(1).and_then(|rest| rest.split('`').next()).expect("must include backticked checkout command");
    let checkout_args: Vec<&str> = checkout_cmd.split_whitespace().collect();
    assert_eq!(checkout_args[0], "git", "checkout command must start with git: {checkout_cmd}");
    run_git_ok(&e.f.workspace, &checkout_args[1..]).await;
    assert_eq!(
        std::fs::read_to_string(e.f.workspace.join("src/a.txt")).unwrap(),
        "precious member work\n",
        "running the exact command shown to user must recover the member's commit"
    );

    let delete_cmd =
        end_text.split("不要了可删：`").nth(1).and_then(|rest| rest.split('`').next()).expect("must include backticked delete command");
    let delete_args: Vec<&str> = delete_cmd.split_whitespace().collect();
    assert_eq!(delete_args[0], "git", "delete command must start with git: {delete_cmd}");
    run_git_ok(&e.f.workspace, &delete_args[1..]).await;
    assert_eq!(
        Answers::never_reused().tip(&e.f.workspace, &keep_ref).await.unwrap(),
        None,
        "running the exact delete command shown to user must remove the ref"
    );
}

// =========================================================================
// Blocker 4 #2 & #4 + Blind spot A7: worker rework tells "已另存";
// ref-write failure, unreadable tip, and post-pin delete failure do not rework in place
// =========================================================================

#[tokio::test]
async fn blocker4_worker_rework_announces_kept_ref_and_failure_stops_without_english_error() {
    // Subcase A: Successful pin during rework -> reworkReason/latestLine says "上一次提交的内容已另存在引用",
    // run.evidence["keptRefs"] records it, and attempt 2 succeeds cleanly.
    {
        let e = Env::new().await;
        let base = init_src_repo(&e).await;
        let run_id = "run_rework_pin_ok";
        let integ = Arc::new(RunIntegration::open(&e.f.workspace, run_id).await.unwrap());
        insert_thread_and_plan(&e, run_id, "p_rw_ok", "th_rw_ok", "PENDING", 6, &base).await;
        let (_tx, abort) = watch::channel(false);
        let mut states = HashMap::new();
        states.insert("t1".into(), TaskState::Running);
        let run = Run {
            run_id: run_id.into(),
            session_id: e.f.session_id.clone(),
            user_goal: "修改 a.txt".into(),
            thread_ids: vec!["th_rw_ok".into()],
            feedback_emitted: false,
            workspace: e.f.workspace.to_string_lossy().into_owned(),
            workspace_key: e.f.workspace.to_string_lossy().into_owned(),
            policy: e.state.db.call(|conn| super::store::read_policy(conn)).await.unwrap(),
            supervisor_id: "claude".into(),
            tasks: vec![sample_task()],
            threads: vec![("t1".into(), "th_rw_ok".into())],
            states,
            commits: HashMap::new(),
            locks: Map::new(),
            levels: HashMap::new(),
            cancelled: false,
            finalizing: false,
            evidence: Map::new(),
            integration: Some(integ.clone()),
            allow_auto_publish: true,
            abort,
            candidate_sha: base.clone(),
            disable_prerequisites: false,
            stops: Arc::new(Stops::default()),
            not_begun: None,
            unstarted: vec![],
        };
        let run_ref = Arc::new(Mutex::new(run));
        let job = Job {
            thread_id: "th_rw_ok".into(),
            task: sample_task(),
            agent: json!({"id": "codex", "displayName": "Codex", "kind": "cli"}),
            pinned: Pinned::for_test(json!({"agent": "codex"})),
            level: Level::Medium,
            base: base.clone(),
        };
        let call_no = Arc::new(AtomicUsize::new(0));
        let seen_rework_reason = Arc::new(std::sync::Mutex::new(String::new()));
        let c_no = call_no.clone();
        let seen_rw = seen_rework_reason.clone();
        lifecycle_with(&e.state, run_ref.clone(), job, move |_st, _rt, _job, thread, ctx, _timeout, _prompt| {
            let n = c_no.fetch_add(1, Ordering::SeqCst);
            let seen_rw = seen_rw.clone();
            async move {
                if n == 0 {
                    // Attempt 1: member self-commits an empty commit -> NEEDS_REWORK -> cleanup_preserving pins it!
                    run_git_ok(&ctx.execution_path, &["commit", "--allow-empty", "-m", "member empty self commit"]).await;
                } else {
                    *seen_rw.lock().unwrap() = thread["reworkReason"].as_str().unwrap_or_default().to_string();
                    std::fs::write(ctx.execution_path.join("src/a.txt"), "attempt 2 success\n").unwrap();
                }
                RunOutcome {
                    exit: Exit { code: Some(0), timed_out: false, started: true },
                    abandoned: None,
                    setup_failed: None,
                    prompt_chars: 100,
                    too_long: None,
                }
            }
        })
        .await;
        assert_eq!(call_no.load(Ordering::SeqCst), 2, "worker must run 2 attempts");
        let rw = seen_rework_reason.lock().unwrap().clone();
        assert!(rw.contains("上一次提交的内容已另存在引用"), "reworkReason must announce kept ref: {rw}");
        let kept = run_ref.lock().await.evidence.get(carry_on::KEPT_REFS).cloned().unwrap_or(Value::Null);
        let list = kept.as_array().expect("keptRefs must be recorded on run");
        assert_eq!(list.len(), 1, "{kept}");
        let ref_name = list[0]["ref"].as_str().unwrap();
        assert!(rw.contains(ref_name), "reworkReason must include exact ref name {ref_name}: {rw}");
        assert!(Answers::never_reused().tip(&e.f.workspace, ref_name).await.unwrap().is_some());
        let _ = integ.close(false).await;
    }

    // Subcase B: Write-ref failure (D/F conflict) inside real worker::lifecycle_with ->
    // stops cleanly in Chinese, does NOT rework, does NOT emit English `The managed Git worktree already exists`.
    {
        let e = Env::new().await;
        let base = init_src_repo(&e).await;
        let run_id = "run_rework_pin_fail";
        let integ = Arc::new(RunIntegration::open(&e.f.workspace, run_id).await.unwrap());
        insert_thread_and_plan(&e, run_id, "p_rw_fail", "th_rw_fail", "PENDING", 6, &base).await;
        // Inject D/F conflict so update-ref for this run's kept ref fails.
        let prefix_dir = worktree::kept_ref_prefix(run_id);
        run_git_ok(&e.f.workspace, &["update-ref", prefix_dir.trim_end_matches('/'), &base]).await;

        let (_tx, abort) = watch::channel(false);
        let mut states = HashMap::new();
        states.insert("t1".into(), TaskState::Running);
        let run = Run {
            run_id: run_id.into(),
            session_id: e.f.session_id.clone(),
            user_goal: "修改 a.txt".into(),
            thread_ids: vec!["th_rw_fail".into()],
            feedback_emitted: false,
            workspace: e.f.workspace.to_string_lossy().into_owned(),
            workspace_key: e.f.workspace.to_string_lossy().into_owned(),
            policy: e.state.db.call(|conn| super::store::read_policy(conn)).await.unwrap(),
            supervisor_id: "claude".into(),
            tasks: vec![sample_task()],
            threads: vec![("t1".into(), "th_rw_fail".into())],
            states,
            commits: HashMap::new(),
            locks: Map::new(),
            levels: HashMap::new(),
            cancelled: false,
            finalizing: false,
            evidence: Map::new(),
            integration: Some(integ.clone()),
            allow_auto_publish: true,
            abort,
            candidate_sha: base.clone(),
            disable_prerequisites: false,
            stops: Arc::new(Stops::default()),
            not_begun: None,
            unstarted: vec![],
        };
        let run_ref = Arc::new(Mutex::new(run));
        let job = Job {
            thread_id: "th_rw_fail".into(),
            task: sample_task(),
            agent: json!({"id": "codex", "displayName": "Codex", "kind": "cli"}),
            pinned: Pinned::for_test(json!({"agent": "codex"})),
            level: Level::Medium,
            base: base.clone(),
        };
        let call_no = Arc::new(AtomicUsize::new(0));
        let saved_ctx = Arc::new(std::sync::Mutex::new(None::<Context>));
        let c_no = call_no.clone();
        let s_ctx = saved_ctx.clone();
        lifecycle_with(&e.state, run_ref.clone(), job, move |_st, _rt, _job, _thread, ctx, _timeout, _prompt| {
            c_no.fetch_add(1, Ordering::SeqCst);
            *s_ctx.lock().unwrap() = Some(ctx.clone());
            async move {
                run_git_ok(&ctx.execution_path, &["commit", "--allow-empty", "-m", "member commit kept"]).await;
                RunOutcome {
                    exit: Exit { code: Some(0), timed_out: false, started: true },
                    abandoned: None,
                    setup_failed: None,
                    prompt_chars: 100,
                    too_long: None,
                }
            }
        })
        .await;
        assert_eq!(call_no.load(Ordering::SeqCst), 1, "must NOT rework when pinning fails");
        let th = super::managed::get_thread(&e.state, "th_rw_fail").await.unwrap();
        assert_eq!(th["status"], json!("FAILED"));
        let line = th["latestLine"].as_str().unwrap_or_default();
        assert!(!line.contains("The managed Git worktree already exists"), "must never emit English Exists error: {line}");
        assert!(line.contains("无法安全清理上一次的工作树，未自动重做"), "must give truthful Chinese reason: {line}");
        let ctx = saved_ctx.lock().unwrap().clone().unwrap();
        assert!(ctx.execution_path.is_dir(), "worktree must remain intact");
        assert!(line.contains(&ctx.execution_path.to_string_lossy().to_string()), "must name worktree folder: {line}");
        let _ = integ.close(false).await;
    }
}

#[tokio::test]
async fn blocker4_cleanup_preserving_unreadable_tip_and_post_pin_delete_failure() {
    // Case 1: Unreadable branch tip (corrupted loose ref file) -> KeptInPlace, worktree kept.
    {
        let e = Env::new().await;
        let base = init_src_repo(&e).await;
        let worktrees = Worktrees::new(&e.f.root);
        let ctx = worktrees.prepare(&e.state.db, &e.f.workspace, &e.f.session_id, "th-bad-tip", Some(&base)).await.unwrap();
        std::fs::write(ctx.execution_path.join("src/a.txt"), "work\n").unwrap();
        run_git_ok(&ctx.execution_path, &["add", "--", "src/a.txt"]).await;
        run_git_ok(&ctx.execution_path, &["commit", "-m", "work"]).await;
        let branch = ctx.branch_name.as_deref().unwrap();
        let ref_file = e.f.workspace.join(".git").join("refs").join("heads").join(branch);
        std::fs::write(&ref_file, "not-a-valid-sha\n").unwrap();

        let res = worktrees.cleanup_preserving(&ctx, "run-bad-tip", "att-1").await;
        assert!(
            matches!(res, Preserved::KeptInPlace { pinned: None, ref why } if why.contains("没能读取分支")),
            "unreadable branch tip must return KeptInPlace: {res:?}"
        );
        assert!(ctx.execution_path.is_dir(), "worktree must stay when branch tip is unreadable");
    }

    // Case 2: Ref pinned successfully, but branch deletion fails (`.lock` on branch ref) ->
    // KeptInPlace { pinned: Some((ref, tip)) }, commit is safe in both kept ref and original branch.
    {
        let e = Env::new().await;
        let base = init_src_repo(&e).await;
        let worktrees = Worktrees::new(&e.f.root);
        let ctx = worktrees.prepare(&e.state.db, &e.f.workspace, &e.f.session_id, "th-del-fail", Some(&base)).await.unwrap();
        std::fs::write(ctx.execution_path.join("src/a.txt"), "work2\n").unwrap();
        run_git_ok(&ctx.execution_path, &["add", "--", "src/a.txt"]).await;
        run_git_ok(&ctx.execution_path, &["commit", "-m", "work2"]).await;
        let tip = run_git_ok(&ctx.execution_path, &["rev-parse", "HEAD"]).await;
        // Hold `<branch>.lock` so `update-ref` for `refs/agentoffice/kept/...` succeeds while `git branch -D` fails.
        let branch = ctx.branch_name.as_deref().unwrap();
        let lock_file = e.f.workspace.join(".git").join("refs").join("heads").join(format!("{branch}.lock"));
        if let Some(parent) = lock_file.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(&lock_file, "").unwrap();

        let res = worktrees.cleanup_preserving(&ctx, "run-del-fail", "att-1").await;
        let _ = std::fs::remove_file(&lock_file);
        let expected_ref = worktree::kept_ref_name("run-del-fail", "att-1");
        assert!(
            matches!(res, Preserved::KeptInPlace { pinned: Some((ref r, ref t)), ref why } if r == &expected_ref && t == &tip && why.contains("没能删除旧分支")),
            "post-pin branch-delete failure must return KeptInPlace with pinned ref: {res:?}"
        );
        assert_eq!(Answers::never_reused().tip(&e.f.workspace, &expected_ref).await.unwrap().as_deref(), Some(tip.as_str()));
        assert_eq!(
            Answers::never_reused().tip(&e.f.workspace, &format!("refs/heads/{branch}")).await.unwrap().as_deref(),
            Some(tip.as_str()),
            "member branch must still point to member's commit"
        );
    }
}

// =========================================================================
// Blocker 4 #6: Member `git stash` triggers Drift (FAILED, no rework, kept)
// =========================================================================

#[tokio::test]
async fn blocker4_member_git_stash_triggers_drift_and_keeps_worktree() {
    let e = Env::new().await;
    let base = init_src_repo(&e).await;
    let worktrees = Worktrees::new(&e.f.root);
    let ctx = worktrees.prepare(&e.state.db, &e.f.workspace, &e.f.session_id, "th-stash", Some(&base)).await.unwrap();
    let stash_before = Answers::never_reused().tip(&ctx.execution_path, "refs/stash").await.unwrap();
    assert_eq!(stash_before, None);

    std::fs::write(ctx.execution_path.join("src/a.txt"), "stashed content\n").unwrap();
    run_git_ok(&ctx.execution_path, &["stash", "push", "-m", "member wip"]).await;

    let thread = json!({"id": "th-stash", "title": "修改 a.txt", "attempt": 1, "maxAttempts": 6});
    let task = sample_task();
    let exit = Exit { code: Some(0), timed_out: false, started: true };
    let rec = receipt_with(
        ReceiptInput {
            thread: &thread,
            task: &task,
            ctx: Some(&ctx),
            exit: &exit,
            log: "done",
            aborted: false,
            checkpoint: false,
            started_at: crate::util::now_ms() - 100,
            agent: "codex",
            goal: "修改 a.txt",
            prior: &[],
            assistant: "ok",
        },
        &worktrees,
        ReceiptMeta { timeout_s: 600, stash_before: Some(stash_before), ..Default::default() },
    )
    .await;

    assert_eq!(rec["status"], json!("FAILED"), "git stash must drift to FAILED without rework: {rec}");
    let summary = rec["summary"].as_str().unwrap_or_default();
    assert!(summary.contains("git stash") && summary.contains("原样保留") && summary.contains("git stash list"), "{summary}");
    assert!(ctx.execution_path.is_dir(), "drifted worktree must remain intact");
}
