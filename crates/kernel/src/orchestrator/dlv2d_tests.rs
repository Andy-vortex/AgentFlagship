//! DLV2D tests:
//! - Invariant T: a run is `undecided` iff it still holds a potential landing action
//!   (`publish`/`overwrite`/`resume`/`prepare`/`reassign`) or `sent_back` decision.
//!   An ordinary stage-refused run (card offers `end` only) is NOT undecided and never blocks
//!   subsequent runs on the same local folder or Git repo.
//! - Invariant U: the retained scene (candidate worktree, kept refs, recovery card) of an
//!   ordinary stage-refused run is independent of the next run: the next run can approve, run,
//!   and land without touching it; the old card stays readable before/during/after the next run
//!   and can be ended in either order without affecting the new run's candidate.
//! - Table-driven parity between `recovery_state::decision_of`, `recovery::undecided`, and
//!   real `recovery::inspect` actions across every stopped-run state.

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

use serde_json::{Map, Value, json};
use tokio::sync::{Mutex, watch};

use super::complexity::Level;
use super::delivery::{Reason, Verdict, quality_report};
use super::git_run::RunIntegration;
use super::lineup::Pinned;
use super::local_run_tests::Fixture;
use super::managed::{Run, TaskState, update_thread};
use super::position_accept_tests::Env;
use super::receipt::{Exit, ReceiptInput};
use super::recovery_matrix_tests::git as sync_git;
use super::recovery_state::{RunDecision, decision_of, has_landing_action, refused_in};
use super::stopping::Stops;
use super::worker::Job;
use super::{carry_on, finish, position_limits, readback, recovery, recovery_ops};
use crate::local::publish::{self, Landing};
use crate::local::work;
use crate::repo;
use crate::worktree::{self, Context};

pub(super) async fn git_ok(dir: &Path, args: &[&str]) -> String {
    let out = crate::worktree::git(dir, args).await;
    assert!(out.ok, "git {args:?} failed: {}", out.stderr);
    out.stdout.trim().to_string()
}

fn dir_entries(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
    names.sort();
    names
}

pub(super) async fn pin_kept_ref(ws: &Path, base: &str, run_id: &str, attempt_id: &str, file: &str, body: &str) -> (String, String) {
    let tmp_wt = crate::util::test_dir(&format!("dlv2d-pin-{attempt_id}"));
    let branch = format!("agentoffice/tmp-{attempt_id}");
    git_ok(ws, &["worktree", "add", "-b", &branch, &tmp_wt.to_string_lossy(), base]).await;
    if let Some(parent) = tmp_wt.join(file).parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(tmp_wt.join(file), body).unwrap();
    git_ok(&tmp_wt, &["add", "--", file]).await;
    git_ok(&tmp_wt, &["commit", "-m", "member commit"]).await;
    let tip = git_ok(&tmp_wt, &["rev-parse", "HEAD"]).await;
    let keep_ref = worktree::kept_ref_name(run_id, attempt_id);
    git_ok(ws, &["update-ref", &keep_ref, &tip]).await;
    git_ok(ws, &["worktree", "remove", "--force", &tmp_wt.to_string_lossy()]).await;
    git_ok(ws, &["branch", "-D", &branch]).await;
    (keep_ref, tip)
}

async fn trigger_stage_refused_on_live_run(
    state: &crate::server::Shared,
    ws: &Path,
    wt_root: &Path,
    run_id: &str,
    plan_task: &Value,
    leaf: &str,
    before: Option<Value>,
) -> (Arc<RunIntegration>, Context, String, String) {
    let target_file = "说明.txt";
    let (live, _ctl) = state.orchestrator.registry().run(run_id).unwrap();
    let (integ, thread_id, base, session_id) = {
        let r = live.lock().await;
        (r.integration.clone().unwrap(), r.thread_of("t1").unwrap().to_string(), r.candidate_sha.clone(), r.session_id.clone())
    };
    let (keep_ref, keep_tip) = pin_kept_ref(ws, &base, run_id, &format!("att-kept-{leaf}"), target_file, "kept before rework\n").await;

    let wt_path = wt_root.join("worktrees").join(&session_id).join(leaf);
    let branch = format!("agentoffice/{leaf}");
    git_ok(ws, &["worktree", "add", "-b", &branch, &wt_path.to_string_lossy(), &base]).await;
    if let Some(parent) = wt_path.join(target_file).parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(wt_path.join(target_file), "member work\n").unwrap();
    let ctx = Context {
        is_git_worktree: true,
        workspace_path: ws.to_path_buf(),
        execution_path: wt_path.clone(),
        branch_name: Some(branch.clone()),
        base_commit: Some(base.clone()),
        shared_links: vec![],
        setup_notes: vec![],
    };

    let attempt_id = format!("att_{leaf}");
    {
        let mut r = live.lock().await;
        r.states.insert("t1".into(), TaskState::Failed);
        r.attempts_mut().extend(before);
        r.evidence.insert(carry_on::KEPT_REFS.into(), json!([{"attempt": 1, "ref": keep_ref, "sha": keep_tip}]));
        r.attempts_mut().push(json!({
            "id": attempt_id,
            "threadId": thread_id,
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
        }));
    }

    let job = Job {
        thread_id: thread_id.clone(),
        task: plan_task.clone(),
        agent: json!({"id": "codex", "displayName": "Codex", "kind": "cli"}),
        pinned: Pinned::for_test(json!({"agent": "codex"})),
        level: Level::Medium,
        base: base.clone(),
    };
    let th_val = json!({"id": thread_id});
    let exit = Exit { code: Some(0), timed_out: false, started: true };
    let input = ReceiptInput {
        thread: &th_val,
        task: &job.task,
        ctx: Some(&ctx),
        exit: &exit,
        log: "",
        aborted: false,
        checkpoint: false,
        started_at: 0,
        agent: "codex",
        goal: "修改文件",
        prior: &[],
        assistant: "",
    };
    let files = vec![json!({"path": target_file, "status": "modified"})];
    readback::readback(&input, &ctx, &files).await.unwrap();
    // Tamper after readback so real `position_limits::stage` refuses with DeliveryChanged.
    std::fs::write(wt_path.join(target_file), "changed by hook\n").unwrap();

    let receipt = json!({"status": "PASSED", "files": files});
    let err = position_limits::stage(state, &live, &job, &attempt_id, &receipt, &integ, &ctx, false).await.unwrap_err();
    assert!(!err.is_empty());

    finish::finish(state, live).await;
    (integ, ctx, keep_ref, keep_tip)
}

pub(super) async fn session_previews(state: &crate::server::Shared, session_id: &str) -> Vec<Value> {
    let sid = session_id.to_string();
    let (session, all) =
        state.db.call(move |conn| Ok((repo::get_session(conn, &sid)?.unwrap(), repo::list_managed_runs(conn, Some(&sid))?))).await.unwrap();
    recovery::previews(state, &session, &all).await.unwrap()
}

// =========================================================================
// 1. Local folder: ordinary stage-refused does NOT block next run; both orders
// =========================================================================

#[tokio::test(flavor = "multi_thread")]
async fn local_folder_stage_refused_does_not_block_next_run_and_stays_intact_both_orders() {
    // --- Order A: run new round and write back BEFORE ending old stage-refused round ---
    let f = Fixture::new("dlv2d-local-order-a").await;
    f.card("plan_a", json!({})).await;
    f.approve("plan_a").await.unwrap();

    let task_a = super::local_run_tests::task();
    let (integ_a, ctx_a, keep_ref_a, keep_tip_a) =
        trigger_stage_refused_on_live_run(&f.state, &f.mirror, &f.data, "run_plan_a", &task_a, "local-a", None).await;

    let run_a = f.run("run_plan_a").await.unwrap();
    assert_eq!(run_a["phase"], "BLOCKED", "{run_a}");
    assert!(recovery::visible(&f.state, &run_a), "old stage-refused run must be visible");
    assert!(!recovery::undecided(&run_a), "old stage-refused run must NOT be undecided");
    assert_eq!(decision_of(&run_a), RunDecision::ViewOrEndOnly);

    // Before next run: old card readable in previews with ["end"] only.
    let before_previews = session_previews(&f.state, &f.session).await;
    let card_before = before_previews.iter().find(|p| p["runId"] == "run_plan_a").expect("old card must show before next run");
    assert_eq!(card_before["actions"], json!(["end"]), "{card_before}");
    assert!(!has_landing_action(card_before));
    assert!(card_before["reason"].as_str().unwrap_or_default().contains(&ctx_a.execution_path.to_string_lossy().to_string()));
    let cand_a_entries = dir_entries(&integ_a.execution_path);

    // Next run on the SAME local folder must approve and dispatch cleanly!
    std::fs::write(f.user.join("别的.txt"), "用户新改\n").unwrap();
    f.card("plan_b", json!({})).await;
    f.approve("plan_b").await.expect("ordinary stage-refused run must NOT block next local folder approval");

    // During next run: old card is STILL readable in previews!
    let during_previews = session_previews(&f.state, &f.session).await;
    let card_during = during_previews.iter().find(|p| p["runId"] == "run_plan_a").expect("old card must show during next run");
    assert_eq!(card_during["actions"], json!(["end"]), "{card_during}");
    assert!(!card_during["reason"].as_str().unwrap_or_default().starts_with("现场需核对，已暂停操作。"));

    // Complete next run and write back to user's local folder!
    let (live_b, ctl_b) = f.state.orchestrator.registry().run("run_plan_b").unwrap();
    let integ_b = live_b.lock().await.integration.clone().unwrap();
    let base_b = integ_b.source_ref().await;
    let wt_b = f.data.join("worktrees").join(&f.session).join("local-b");
    git_ok(&f.mirror, &["worktree", "add", "-b", "agentoffice/local-b", &wt_b.to_string_lossy(), &base_b]).await;
    std::fs::write(wt_b.join("说明.txt"), "第二轮写回内容\r\n").unwrap();
    let ctx_b = Context {
        is_git_worktree: true,
        workspace_path: f.mirror.clone(),
        execution_path: wt_b,
        branch_name: Some("agentoffice/local-b".into()),
        base_commit: Some(base_b.clone()),
        shared_links: vec![],
        setup_notes: vec![],
    };
    let staged_b = integ_b.stage(&ctx_b, &base_b, None, None).await.unwrap();
    let mut run_b = f.run("run_plan_b").await.unwrap();
    run_b["candidateSha"] = json!(staged_b.sha);
    run_b["phase"] = json!("REVIEWED");
    run_b["settled"] = json!(true);
    let landing = publish::land(&f.state, &integ_b, &run_b, None, async { None }, || false).await;
    assert!(matches!(landing, Landing::Done(_)), "next run write-back must succeed");
    assert_eq!(std::fs::read_to_string(f.user.join("说明.txt")).unwrap(), "第二轮写回内容\r\n");
    ctl_b.reported();
    f.state.orchestrator.registry().remove("run_plan_b");

    // After next run wrote back (mirror HEAD moved!): old candidate, kept ref, and card stay intact!
    assert_eq!(dir_entries(&integ_a.execution_path), cand_a_entries, "old candidate dir must be untouched");
    assert_eq!(git_ok(&f.mirror, &["rev-parse", &keep_ref_a]).await, keep_tip_a, "old kept ref tip must be untouched");
    assert!(ctx_a.execution_path.join("说明.txt").is_file(), "old member worktree must be untouched");

    let after_previews = session_previews(&f.state, &f.session).await;
    let card_after = after_previews.iter().find(|p| p["runId"] == "run_plan_a").expect("old card must show after next run landed");
    assert_eq!(card_after["actions"], json!(["end"]), "{card_after}");
    let after_reason = card_after["reason"].as_str().unwrap_or_default();
    assert!(!after_reason.starts_with("现场需核对，已暂停操作。"), "old card must not degrade after next run: {after_reason}");
    assert!(after_reason.contains(&ctx_a.execution_path.to_string_lossy().to_string()), "{after_reason}");
    assert!(after_reason.contains(&keep_ref_a), "old card must still list kept ref: {after_reason}");

    // Clicking "end" on old run succeeds AND does not touch new run's candidate or user folder!
    let end_req = json!({
        "action": "end",
        "revision": card_after["revision"],
        "expectedSha": card_after["expectedSha"],
        "idempotencyKey": "dlv2d-local-end-a"
    });
    let res = recovery_ops::confirm(&f.state, &f.session, "run_plan_a", &end_req).await.unwrap();
    assert_eq!(res["ok"], true, "{res}");
    assert_eq!(f.run("run_plan_a").await.unwrap()["phase"], "ENDED");
    assert!(integ_b.execution_path.is_dir(), "ending old run must not touch new run's candidate");
    assert_eq!(git_ok(&f.mirror, &["rev-parse", &keep_ref_a]).await, keep_tip_a, "ending old run preserves its kept ref");
    assert_eq!(std::fs::read_to_string(f.user.join("说明.txt")).unwrap(), "第二轮写回内容\r\n");

    let _ = integ_a.close(false).await;
    let _ = integ_b.close(false).await;
    f.end().await;

    // --- Order B: end old stage-refused round FIRST, then run new round ---
    let f2 = Fixture::new("dlv2d-local-order-b").await;
    f2.card("plan_a", json!({})).await;
    f2.approve("plan_a").await.unwrap();
    let (integ_a2, _ctx_a2, _ref2, _tip2) =
        trigger_stage_refused_on_live_run(&f2.state, &f2.mirror, &f2.data, "run_plan_a", &task_a, "local-b1", None).await;
    let previews2 = session_previews(&f2.state, &f2.session).await;
    let card2 = previews2.iter().find(|p| p["runId"] == "run_plan_a").unwrap();
    let end_req2 = json!({
        "action": "end",
        "revision": card2["revision"],
        "expectedSha": card2["expectedSha"],
        "idempotencyKey": "dlv2d-local-end-b1"
    });
    recovery_ops::confirm(&f2.state, &f2.session, "run_plan_a", &end_req2).await.unwrap();
    assert!(!recovery::visible(&f2.state, &f2.run("run_plan_a").await.unwrap()));

    f2.card("plan_b", json!({})).await;
    f2.approve("plan_b").await.expect("next run after ending old run must succeed");
    let (live_b2, ctl_b2) = f2.state.orchestrator.registry().run("run_plan_b").unwrap();
    let integ_b2 = live_b2.lock().await.integration.clone().unwrap();
    ctl_b2.reported();
    f2.state.orchestrator.registry().remove("run_plan_b");
    let _ = integ_a2.close(false).await;
    let _ = integ_b2.close(false).await;
    f2.end().await;
}

// =========================================================================
// 2. Git project: ordinary stage-refused does NOT block next run; both orders
// =========================================================================

async fn setup_git_stage_refused(e: &Env, run_id: &str, plan_id: &str, leaf: &str) -> (Arc<RunIntegration>, Context, String, String) {
    let integ = Arc::new(RunIntegration::open(&e.f.workspace, run_id).await.unwrap());
    let base = integ.source_ref().await;
    let (keep_ref, keep_tip) = pin_kept_ref(&e.f.workspace, &base, run_id, &format!("att-kept-{leaf}"), "src/note.txt", "kept git\n").await;
    let wt_path = e.f.root.join("worktrees").join(&e.f.session_id).join(leaf);
    let branch = format!("agentoffice/{leaf}");
    sync_git(&e.f.workspace, &["worktree", "add", "-b", &branch, &wt_path.to_string_lossy(), &base]);
    std::fs::write(wt_path.join("src/note.txt"), "member git work\n").unwrap();
    let ctx = Context {
        is_git_worktree: true,
        workspace_path: e.f.workspace.clone(),
        execution_path: wt_path.clone(),
        branch_name: Some(branch.clone()),
        base_commit: Some(base.clone()),
        shared_links: vec![],
        setup_notes: vec![],
    };
    let task = json!({
        "id": "t1", "title": "修改 note.txt", "executionSpec": "修改 src/note.txt",
        "role": "implement", "agentId": "codex", "writeScope": ["src"],
        "targetFiles": ["src/note.txt"], "dependsOn": [], "acceptanceCriteria": ["updated"],
    });
    let thread_id = format!("th_{leaf}");
    let attempt_id = format!("att_{leaf}");
    let (_tx, abort) = watch::channel(false);
    let mut states = HashMap::new();
    states.insert("t1".into(), TaskState::Failed);
    let mut run = Run {
        run_id: run_id.into(),
        session_id: e.f.session_id.clone(),
        user_goal: "修改 note.txt".into(),
        thread_ids: vec![thread_id.clone()],
        feedback_emitted: false,
        workspace: e.f.workspace.to_string_lossy().into_owned(),
        workspace_key: e.f.workspace.to_string_lossy().into_owned(),
        policy: e.state.db.call(|conn| super::store::read_policy(conn)).await.unwrap(),
        supervisor_id: "claude".into(),
        tasks: vec![task.clone()],
        threads: vec![("t1".into(), thread_id.clone())],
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
    run.evidence.insert("schemaVersion".into(), json!(1));
    run.evidence.insert("planId".into(), json!(plan_id));
    run.evidence.insert("revisionCount".into(), json!(0));
    run.evidence.insert("attachmentIds".into(), json!([]));
    run.evidence.insert("disablePrerequisites".into(), json!(false));
    run.evidence.insert("tasks".into(), json!([task.clone()]));
    run.evidence.insert("repository".into(), json!(integ.repository));
    run.evidence.insert("originalBranch".into(), json!(integ.original_branch));
    run.evidence.insert("originalSha".into(), json!(integ.original_head));
    run.evidence.insert("policy".into(), run.policy.clone());
    run.evidence.insert(carry_on::KEPT_REFS.into(), json!([{"attempt": 1, "ref": keep_ref, "sha": keep_tip}]));
    run.attempts_mut().push(json!({
        "id": attempt_id, "threadId": thread_id, "taskId": "t1", "agentId": "codex",
        "input": base, "dependencies": {}, "path": wt_path.to_string_lossy(), "branch": branch,
        "startedAt": 1000, "exitedAt": 2000, "receipt": "PASSED", "exitCode": 0,
    }));
    let run_ref = Arc::new(Mutex::new(run));

    let sid = e.f.session_id.clone();
    let tid = thread_id.clone();
    let mid = format!("msg_{plan_id}");
    let plan_payload = json!({
        "planId": plan_id, "runId": run_id, "status": "APPROVED", "revisionCount": 0,
        "originalGoal": "修改 note.txt", "attachmentIds": [], "disablePrerequisites": false,
        "planMarkdown": "方案", "proposedTasks": [task.clone()], "graphVersion": 1,
        "previousStageSha": integ.original_head,
    });
    e.state
        .db
        .call(move |conn| {
            conn.execute(
                "INSERT INTO thread_nodes (id, session_id, agent_id, agent_name, title, status, created_at, updated_at)
                 VALUES (?, ?, 'codex', 'Codex', '修改 note.txt', 'FAILED', 10, 10)",
                rusqlite::params![tid, sid],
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

    let job = Job {
        thread_id: thread_id.clone(),
        task: task.clone(),
        agent: json!({"id": "codex", "displayName": "Codex", "kind": "cli"}),
        pinned: Pinned::for_test(json!({"agent": "codex"})),
        level: Level::Medium,
        base: base.clone(),
    };
    let th_val = json!({"id": thread_id});
    let exit = Exit { code: Some(0), timed_out: false, started: true };
    let input = ReceiptInput {
        thread: &th_val,
        task: &task,
        ctx: Some(&ctx),
        exit: &exit,
        log: "",
        aborted: false,
        checkpoint: false,
        started_at: 0,
        agent: "codex",
        goal: "修改 note.txt",
        prior: &[],
        assistant: "",
    };
    let files = vec![json!({"path": "src/note.txt", "status": "modified"})];
    readback::readback(&input, &ctx, &files).await.unwrap();
    std::fs::write(wt_path.join("src/note.txt"), "tampered git hook\n").unwrap();
    let receipt = json!({"status": "PASSED", "files": files});
    let _ = position_limits::stage(&e.state, &run_ref, &job, &attempt_id, &receipt, &integ, &ctx, false).await.unwrap_err();
    finish::finish(&e.state, run_ref).await;
    (integ, ctx, keep_ref, keep_tip)
}

#[tokio::test]
async fn git_project_stage_refused_does_not_block_next_run_and_stays_intact_both_orders() {
    // --- Order A: next Git run opens, stages, merges BEFORE ending old stage-refused run ---
    let e = Env::new().await;
    std::fs::create_dir_all(e.f.workspace.join("src")).unwrap();
    std::fs::write(e.f.workspace.join("src/note.txt"), "base\n").unwrap();
    sync_git(&e.f.workspace, &["add", "--", "src/note.txt"]);
    sync_git(&e.f.workspace, &["commit", "-m", "add note"]);

    let (integ_1, ctx_1, keep_ref_1, keep_tip_1) = setup_git_stage_refused(&e, "run_g1", "g1", "git-a1").await;
    let cand_1_entries = dir_entries(&integ_1.execution_path);

    let previews_before = session_previews(&e.state, &e.f.session_id).await;
    let card_before = previews_before.iter().find(|p| p["runId"] == "run_g1").expect("Git stage-refused card must show in previews");
    assert_eq!(card_before["actions"], json!(["end"]));

    // Next Git run opens a fresh candidate, stages a change, and merges into main (advancing HEAD).
    let integ_2 = RunIntegration::open(&e.f.workspace, "run_g2").await.unwrap();
    let base_2 = integ_2.source_ref().await;
    let wt_2 = e.f.root.join("worktrees").join(&e.f.session_id).join("git-a2");
    sync_git(&e.f.workspace, &["worktree", "add", "-b", "agentoffice/git-a2", &wt_2.to_string_lossy(), &base_2]);
    std::fs::write(wt_2.join("src/note.txt"), "second git round\n").unwrap();
    let ctx_2 = Context {
        is_git_worktree: true,
        workspace_path: e.f.workspace.clone(),
        execution_path: wt_2,
        branch_name: Some("agentoffice/git-a2".into()),
        base_commit: Some(base_2.clone()),
        shared_links: vec![],
        setup_notes: vec![],
    };
    let staged_2 = integ_2.stage(&ctx_2, &base_2, Some(&["src".into()]), None).await.unwrap();
    assert!(matches!(integ_2.merge(&staged_2.sha).await, super::git_run::Merge::Merged { .. }));
    assert_eq!(std::fs::read_to_string(e.f.workspace.join("src/note.txt")).unwrap(), "second git round\n");

    // Old candidate, kept ref, and card MUST still be intact after main moved forward!
    assert_eq!(dir_entries(&integ_1.execution_path), cand_1_entries);
    assert_eq!(git_ok(&e.f.workspace, &["rev-parse", &keep_ref_1]).await, keep_tip_1);
    let previews_after = session_previews(&e.state, &e.f.session_id).await;
    let card_after = previews_after.iter().find(|p| p["runId"] == "run_g1").expect("old Git card must survive next merge");
    assert_eq!(card_after["actions"], json!(["end"]));
    let reason = card_after["reason"].as_str().unwrap_or_default();
    assert!(!reason.starts_with("现场需核对，已暂停操作。"), "old Git card must not degrade after main moved: {reason}");
    assert!(reason.contains(&ctx_1.execution_path.to_string_lossy().to_string()), "{reason}");

    // Ending old run succeeds and does NOT touch new run's candidate!
    let end_req = json!({
        "action": "end", "revision": card_after["revision"],
        "expectedSha": card_after["expectedSha"], "idempotencyKey": "dlv2d-git-end-1"
    });
    recovery_ops::confirm(&e.state, &e.f.session_id, "run_g1", &end_req).await.unwrap();
    assert!(integ_2.execution_path.is_dir(), "ending old run must not delete new run's candidate");
    let _ = integ_1.close(false).await;
    let _ = integ_2.close(false).await;

    // --- Order B: end old Git run FIRST, then run next Git run and merge ---
    let e2 = Env::new().await;
    std::fs::create_dir_all(e2.f.workspace.join("src")).unwrap();
    std::fs::write(e2.f.workspace.join("src/note.txt"), "base\n").unwrap();
    sync_git(&e2.f.workspace, &["add", "--", "src/note.txt"]);
    sync_git(&e2.f.workspace, &["commit", "-m", "add note"]);
    let (integ_b1, _ctx_b1, _r1, _t1) = setup_git_stage_refused(&e2, "run_gb1", "gb1", "git-b1").await;
    let previews_b = session_previews(&e2.state, &e2.f.session_id).await;
    let card_b = previews_b.iter().find(|p| p["runId"] == "run_gb1").unwrap();
    let end_b = json!({
        "action": "end", "revision": card_b["revision"],
        "expectedSha": card_b["expectedSha"], "idempotencyKey": "dlv2d-git-end-b1"
    });
    recovery_ops::confirm(&e2.state, &e2.f.session_id, "run_gb1", &end_b).await.unwrap();
    let integ_b2 = RunIntegration::open(&e2.f.workspace, "run_gb2").await.unwrap();
    assert!(integ_b2.execution_path.is_dir());
    let _ = integ_b1.close(false).await;
    let _ = integ_b2.close(false).await;
}

// =========================================================================
// 3. Truly undecided cases MUST STILL block local folder approval
// =========================================================================

#[tokio::test(flavor = "multi_thread")]
async fn truly_undecided_runs_still_block_local_folder() {
    let failed_review = json!({"sha": "x", "passed": false, "checks": [], "reasons": ["复核未通过"]});
    // `carry_on::restore` places invalidated `aside` attempts BEFORE the restored `earlier` attempts.
    let carry_on_attempt = json!([
        {"id": "a2", "taskId": "t1", "receipt": "PASSED", "invalidated": true, "aside": true, "refused": "stage failed during carry-on"},
        {"id": "a1", "taskId": "t1", "receipt": "PASSED", "after": "1".repeat(40), "before": "0".repeat(40), "unfinished": "quota"},
    ]);
    let pos_refused_attempt = json!([
        {"id": "a1", "taskId": "t1", "receipt": "FAILED", "positionRefused": {"files": ["说明.txt"], "why": "职位不许改", "relaxable": true}},
    ]);

    for (label, fields) in [
        ("reviewed_waiting_writeback", json!({"phase": "REVIEWED", "settled": true})),
        ("interrupted_relay", json!({"phase": "INTERRUPTED", "interruptedPhase": "RUNNING", "settled": true})),
        ("interrupted_publishing", json!({"phase": "INTERRUPTED", "interruptedPhase": "PUBLISHING", "settled": true})),
        ("interrupted_position_refused", json!({"phase": "INTERRUPTED", "settled": true, "attempts": pos_refused_attempt})),
        ("needs_rework_sent_back", json!({"phase": "NEEDS_REWORK", "settled": true, "review": failed_review})),
        (
            "carry_on_put_back_after_stage_refused",
            json!({
                "phase": "BLOCKED", "settled": true, "attempts": carry_on_attempt,
                "leftBehind": [{"refused": [{"path": "/tmp/x", "why": "stage failed"}]}],
            }),
        ),
    ] {
        let f = Fixture::new(&format!("dlv2d-still-{label}")).await;
        f.card("plan_a", json!({})).await;
        f.approve("plan_a").await.unwrap();
        let candidate = f.leave("plan_a", fields).await;

        let run_a = f.run("run_plan_a").await.unwrap();
        assert!(recovery::undecided(&run_a), "{label}: must stay undecided");
        assert_eq!(decision_of(&run_a), RunDecision::CanLand, "{label}");

        f.card("plan_b", json!({})).await;
        let refused = f.approve("plan_b").await.unwrap_err();
        assert!(refused.contains("等你决定"), "{label}: next approval must be blocked, got: {refused}");
        let project = work::find(&f.state, &f.user.to_string_lossy()).await.unwrap().unwrap();
        let refresh = work::claim(&f.state, &project, false).await.unwrap_err();
        assert!(refresh.message.contains("等你决定"), "{label}: refresh must be blocked, got: {}", refresh.message);

        candidate.close(false).await.unwrap();
        f.end().await;
    }
}

// The same refusal with something more on record, which must not turn it into a wait: the review that asked for the
// rework, or a restart after it.
#[tokio::test(flavor = "multi_thread")]
async fn a_refused_round_does_not_wait_whatever_else_is_on_record() {
    let review = json!({"sha": "x", "passed": false, "checks": [], "reasons": ["复核未通过"]});
    let sha = "1".repeat(40);
    let cut =
        json!({"id": "b1", "taskId": "t2", "receipt": "PASSED", "before": "0".repeat(40), "after": sha, "unfinished": "额度用完了。"});
    for (label, before, fields) in [
        ("review", None, json!({"review": review})),
        ("restart", None, json!({"phase": "INTERRUPTED", "interruptedPhase": "RUNNING", "settled": false})),
        ("cut", Some(cut), json!({})),
    ] {
        let f = Fixture::new(&format!("dlv2d-more-{label}")).await;
        f.card("plan_a", json!({})).await;
        f.approve("plan_a").await.unwrap();
        let task = super::local_run_tests::task();
        let (candidate, _, _, _) =
            trigger_stage_refused_on_live_run(&f.state, &f.mirror, &f.data, "run_plan_a", &task, "local-more", before).await;
        f.state.orchestrator.registry().remove("run_plan_a");
        let mut run = f.run("run_plan_a").await.unwrap();
        // Nobody is sent to a button that is not on the card.
        assert!(!run["summary"].as_str().unwrap().contains("续做"), "{label}: {run}");
        for (k, v) in fields.as_object().unwrap() {
            run[k] = v.clone();
        }
        f.state.db.call(move |conn| super::runs::save_run(conn, "run_plan_a", &run)).await.unwrap();
        std::fs::write(f.user.join("别的.txt"), "用户新改\n").unwrap();
        f.card("plan_b", json!({})).await;
        f.approve("plan_b").await.unwrap_or_else(|why| panic!("{label}: {why}"));
        let all = session_previews(&f.state, &f.session).await;
        let card = all.iter().find(|p| p["runId"] == "run_plan_a").unwrap_or_else(|| panic!("{label}: no card"));
        assert_eq!(card["actions"], json!(["end"]), "{label}: {card}");
        assert!(card["reason"].as_str().unwrap().contains("没能收进候选"), "{label}: {card}");
        assert!(!card["reason"].as_str().unwrap().contains("续做"), "{label}: {card}");
        candidate.close(false).await.unwrap();
        f.end().await;
    }
}

/// "Go on" got as far as a task that had no try before, and the candidate did not take its work. Undone, the run is back at
/// the delivery from before: that try, the only one of its task, stays on record and refuses nothing any more.
#[test]
fn a_refusal_in_a_go_that_was_undone_is_none() {
    let sha = "1".repeat(40);
    let cut = json!({"id": "a1", "threadId": "th1", "taskId": "t1", "receipt": "PASSED", "before": "0".repeat(40), "after": sha,
        "exitedAt": 2, "unfinished": "额度用完了。"});
    let before = json!({"phase": "BLOCKED", "attempts": [cut], "candidateSha": sha, "candidateBranch": "b", "candidatePath": "/c"});
    let mut done = cut.clone();
    (done["id"], done["threadId"], done["unfinished"]) = (json!("a2"), json!("th2"), Value::Null);
    let refused = json!({"id": "b1", "threadId": "th3", "taskId": "t2", "receipt": "PASSED", "exitedAt": 4, "path": "/x", "branch": "x",
        "refused": "钩子没有放行"});
    let mut run = json!({"runId": "r", "planId": "p", "phase": "BLOCKED", "settled": true, "allowAutoPublish": true,
        "tasks": [{"id": "t1"}, {"id": "t2", "dependsOn": ["t1"]}],
        "attempts": [cut, done, refused], "candidateSha": sha, carry_on::CONTINUED: before});
    let attempts = |run: &Value| run["attempts"].as_array().unwrap().clone();
    assert_eq!((refused_in(&attempts(&run)), decision_of(&run)), (vec!["t2".to_string()], RunDecision::ViewOrEndOnly), "{run}");
    // It was cut off in the go.
    run["phase"] = json!("RUNNING");
    assert!(carry_on::put_back_stored(&mut run));
    let of_t2: Vec<Value> = attempts(&run).into_iter().filter(|a| a["taskId"] == "t2").collect();
    assert!(of_t2.len() == 1 && of_t2[0]["refused"].is_string(), "{run}");
    assert!(refused_in(&attempts(&run)).is_empty(), "{run}");
    assert_eq!((decision_of(&run), recovery::undecided(&run)), (RunDecision::CanLand, true), "{run}");
}

// =========================================================================
// 4. Table-driven parity: decision_of / undecided vs real recovery::inspect
// =========================================================================

#[tokio::test]
async fn table_driven_undecided_matches_recovery_inspect_actions() {
    let e = Env::new().await;
    std::fs::create_dir_all(e.f.workspace.join("src")).unwrap();
    std::fs::write(e.f.workspace.join("src/note.txt"), "base\n").unwrap();
    sync_git(&e.f.workspace, &["add", "--", "src/note.txt"]);
    sync_git(&e.f.workspace, &["commit", "-m", "add note"]);
    let integ = RunIntegration::open(&e.f.workspace, "run_tbl").await.unwrap();
    let base = integ.source_ref().await;
    let policy = e.state.db.call(|conn| super::store::read_policy(conn)).await.unwrap();

    let wt = e.f.root.join("worktrees").join(&e.f.session_id).join("tbl-wt");
    let branch = "agentoffice/tbl-wt";
    sync_git(&e.f.workspace, &["worktree", "add", "-b", branch, &wt.to_string_lossy(), &base]);
    std::fs::write(wt.join("src/note.txt"), "tbl edit\n").unwrap();
    // A delivery the candidate did take, in a round of its own.
    let member = e.f.root.join("worktrees").join(&e.f.session_id).join("tbl-done");
    sync_git(&e.f.workspace, &["worktree", "add", "-b", "agentoffice/tbl-done", &member.to_string_lossy(), &base]);
    std::fs::write(member.join("src/note.txt"), "tbl delivered\n").unwrap();
    let ctx = Context {
        is_git_worktree: true,
        workspace_path: e.f.workspace.clone(),
        execution_path: member.clone(),
        branch_name: Some("agentoffice/tbl-done".into()),
        base_commit: Some(base.clone()),
        shared_links: vec![],
        setup_notes: vec![],
    };
    let taken = integ.stage(&ctx, &base, Some(&["src".into()]), None).await.unwrap().sha;

    let task = json!({
        "id": "t1", "title": "修改 note.txt", "executionSpec": "修改 src/note.txt",
        "role": "implement", "agentId": "codex", "writeScope": ["src"],
        "targetFiles": ["src/note.txt"], "dependsOn": [], "acceptanceCriteria": ["ok"],
    });
    let sid = e.f.session_id.clone();
    let plan_payload = json!({
        "planId": "tbl", "runId": "run_tbl", "status": "APPROVED", "revisionCount": 0,
        "originalGoal": "修改 note.txt", "attachmentIds": [], "disablePrerequisites": false,
        "planMarkdown": "方案", "proposedTasks": [task.clone()], "graphVersion": 1,
        "previousStageSha": integ.original_head,
    });
    e.state
        .db
        .call(move |conn| {
            conn.execute(
                "INSERT INTO thread_nodes (id, session_id, agent_id, agent_name, title, status, created_at, updated_at)
                 VALUES ('th_tbl', ?, 'codex', 'Codex', '修改 note.txt', 'FAILED', 10, 10)",
                rusqlite::params![sid],
            )?;
            conn.execute(
                "INSERT INTO messages (id, session_id, sender_id, sender_name, type, content, attachments_json, plan_payload_json, timestamp)
                 VALUES ('msg_tbl', ?, 'claude', '主控', 'PLAN_APPROVAL_CARD', '方案', '[]', ?, 11)",
                rusqlite::params![sid, plan_payload.to_string()],
            )?;
            Ok(())
        })
        .await
        .unwrap();

    let base_run = |phase: &str| {
        json!({
            "runId": "run_tbl", "sessionId": e.f.session_id, "schemaVersion": 1,
            "planId": "tbl", "revisionCount": 0, "attachmentIds": [], "disablePrerequisites": false,
            "workspace": e.f.workspace.to_string_lossy(), "workspaceKey": e.f.workspace.to_string_lossy(),
            "repository": integ.repository, "originalBranch": integ.original_branch, "originalSha": integ.original_head,
            "candidateBranch": integ.candidate_branch, "candidatePath": integ.execution_path.to_string_lossy(),
            "candidateSha": taken, "supervisorId": "claude", "allowAutoPublish": true, "goal": "修改 note.txt",
            "policy": policy, "tasks": [task], "taskThreads": {"t1": "th_tbl"}, "threadIds": ["th_tbl"],
            "phase": phase, "settled": true, "revision": 1, "attempts": [],
        })
    };

    let stage_refused_att = json!([{
        "id": "a1", "threadId": "th_tbl", "taskId": "t1", "agentId": "codex",
        "input": base, "dependencies": {}, "path": wt.to_string_lossy(), "branch": branch,
        "startedAt": 1, "exitedAt": 2, "receipt": "PASSED", "exitCode": 0,
        "refused": "没有放行，原因是“测试拒收”",
    }]);
    let pos_refused_att = json!([{
        "id": "a1", "threadId": "th_tbl", "taskId": "t1", "agentId": "codex",
        "input": base, "dependencies": {}, "path": wt.to_string_lossy(), "branch": branch,
        "startedAt": 1, "exitedAt": 2, "receipt": "FAILED", "exitCode": 0,
        "positionRefused": {"files": ["src/note.txt"], "why": "职位不许改", "relaxable": true},
    }]);
    let done_att = json!([{
        "id": "a1", "threadId": "th_tbl", "taskId": "t1", "agentId": "codex", "input": base, "dependencies": {},
        "path": member.to_string_lossy(), "branch": "agentoffice/tbl-done", "before": base, "after": taken,
        "startedAt": 1, "exitedAt": 2, "receipt": "PASSED", "exitCode": 0,
    }]);
    update_thread(&e.state, "th_tbl", json!({"receipt": {"status": "PASSED", "files": [{"path": "src/note.txt", "status": "modified"}]}}))
        .await;
    // Accepted by the review, and only the merge is missing.
    let accepted = |phase: &str| {
        let mut r = base_run(phase);
        let checks = ["test".to_string()];
        let verdict = Verdict {
            verdict: "PASS",
            reasons: vec![Reason {
                message: "ok".into(),
                evidence: vec!["diff".into(), "check:test".into()],
                tasks: vec!["t1".into()],
                criteria: vec!["t1:1".into()],
            }],
            partial: None,
        };
        let attempts = done_att.as_array().unwrap();
        r["quality"] = quality_report(&[r["tasks"][0].clone()], attempts, "claude", &taken, &checks, 1, Some(&verdict));
        r["preflight"] = json!({"sha": taken, "results": [{"name": "test", "exitCode": 0, "status": "passed"}]});
        r["review"] = json!({"passed": true, "sha": taken, "checks": ["test"], "reasons": ["ok"]});
        r["attempts"] = done_att.clone();
        r["resumed"] = json!(true);
        r
    };
    let failed_review = json!({"sha": taken, "passed": false, "reasons": ["不合格"]});
    let carry_on_att = json!([
        {"id": "a2", "threadId": "th_tbl", "taskId": "t1", "agentId": "codex",
         "input": base, "receipt": "PASSED", "invalidated": true, "aside": true, "refused": "carry-on stage refused"},
        {"id": "a1", "threadId": "th_tbl", "taskId": "t1", "agentId": "codex",
         "input": base, "dependencies": {}, "path": member.to_string_lossy(), "branch": "agentoffice/tbl-done",
         "before": base, "after": taken, "receipt": "PASSED", "exitCode": 0, "exitedAt": 2, "unfinished": "quota"},
    ]);

    let with = |mut run: Value, fields: Value| {
        for (k, v) in fields.as_object().unwrap() {
            run[k] = v.clone();
        }
        run
    };
    let cut = |phase: &str, fields: Value| with(base_run(phase), fields);
    let mixed_att = json!([pos_refused_att[0], with(stage_refused_att[0].clone(), json!({"id": "b1", "taskId": "t2"}))]);
    let cut_short = json!([with(done_att[0].clone(), json!({"id": "b1", "taskId": "t2", "unfinished": "quota"})), stage_refused_att[0]]);
    let (none, look, land) = (RunDecision::None, RunDecision::ViewOrEndOnly, RunDecision::CanLand);
    // What a card must offer of what can land. `""`: nothing.
    let cases: Vec<(&str, Value, RunDecision, &str)> = vec![
        ("published", base_run("PUBLISHED"), none, ""),
        ("no_changes", base_run("NO_CHANGES"), none, ""),
        ("ended", base_run("ENDED"), none, ""),
        ("not_begun", cut("INTERRUPTED", json!({"notBegun": true})), none, ""),
        ("cancelled", cut("INTERRUPTED", json!({"cancelled": true})), none, ""),
        ("cancelled_after_a_refusal", cut("INTERRUPTED", json!({"cancelled": true, "attempts": stage_refused_att})), none, ""),
        ("blocked", base_run("BLOCKED"), none, ""),
        ("blocked_ended_task", cut("BLOCKED", json!({"endedTasks": ["t1"], "review": failed_review})), none, ""),
        ("sent_back_dismissed", cut("NEEDS_REWORK", json!({"dismissed": true, "review": failed_review})), none, ""),
        ("cancelled_position_refused", cut("INTERRUPTED", json!({"cancelled": true, "attempts": pos_refused_att})), look, ""),
        ("ended_task_interrupted", cut("INTERRUPTED", json!({"endedTasks": ["t1"]})), look, ""),
        ("ended_task_position_refused", cut("INTERRUPTED", json!({"endedTasks": ["t2"], "attempts": pos_refused_att})), look, ""),
        ("ended_task_reviewed", with(accepted("REVIEWED"), json!({"endedTasks": ["t1"]})), look, ""),
        ("planless_position_refused", cut("INTERRUPTED", json!({"planId": null, "attempts": pos_refused_att})), look, ""),
        ("planless_interrupted", cut("INTERRUPTED", json!({"planId": null})), land, ""),
        ("planless_reviewed", with(accepted("REVIEWED"), json!({"planId": null})), land, ""),
        ("planless_sent_back", cut("NEEDS_REWORK", json!({"planId": null, "review": failed_review})), land, ""),
        ("stage_refused", cut("BLOCKED", json!({"attempts": stage_refused_att})), look, ""),
        ("planless_stage_refused", cut("BLOCKED", json!({"planId": null, "attempts": stage_refused_att})), look, ""),
        // The rework of a round the review had sent back: the review is still on record.
        ("stage_refused_after_a_review", cut("BLOCKED", json!({"attempts": stage_refused_att, "review": failed_review})), look, ""),
        // Another task was cut short at a limit, which alone could be gone on with.
        (
            "stage_refused_beside_a_cut",
            cut("BLOCKED", json!({"attempts": cut_short, "tasks": [task, with(task.clone(), json!({"id": "t2"}))]})),
            look,
            "",
        ),
        // The kernel stopped after the refusal: a restart leaves the run unsettled.
        (
            "stage_refused_then_restart",
            cut("INTERRUPTED", json!({"interruptedPhase": "RUNNING", "settled": false, "attempts": stage_refused_att})),
            look,
            "",
        ),
        ("stage_and_position_refused", cut("INTERRUPTED", json!({"attempts": mixed_att})), look, ""),
        ("reviewed", accepted("REVIEWED"), land, "publish"),
        ("interrupted_running", cut("INTERRUPTED", json!({"interruptedPhase": "RUNNING"})), land, "resume"),
        ("interrupted_publishing", with(accepted("INTERRUPTED"), json!({"interruptedPhase": "PUBLISHING"})), land, "publish"),
        (
            "interrupted_scope_refused",
            with(accepted("INTERRUPTED"), json!({"blockReason": position_limits::SCOPE_REFUSED})),
            land,
            "publish",
        ),
        ("position_refused", cut("INTERRUPTED", json!({"attempts": pos_refused_att})), land, "resume"),
        (
            "missing_dependency",
            cut(
                "BLOCKED",
                json!({"attempts": done_att, "review": failed_review, "blockReason": "MISSING_DEPENDENCY",
                    "preflight": {"eligible": true, "sha": taken, "lockHash": "h"}}),
            ),
            land,
            "prepare",
        ),
        ("carry_on_put_back", cut("BLOCKED", json!({"attempts": carry_on_att})), land, "resume"),
        // The one cell that waits though its card offers nothing that lands: what the review sent back keeps the
        // folder where it is until its user has said so (`local_wait_tests`).
        ("sent_back", cut("NEEDS_REWORK", json!({"attempts": done_att, "review": failed_review})), land, ""),
    ];

    for moved in [false, true] {
        if moved {
            // The next round has landed. Nothing that can only be looked at may lose anything by that.
            std::fs::write(e.f.workspace.join("src/next.txt"), "next\n").unwrap();
            sync_git(&e.f.workspace, &["add", "--", "src/next.txt"]);
            sync_git(&e.f.workspace, &["commit", "-qm", "the next round"]);
        }
        for (label, run, expected, offers) in &cases {
            assert_eq!(decision_of(run), *expected, "{label}");
            assert_eq!(recovery::undecided(run), *expected == land, "{label}");
            if *expected == none {
                assert!(!recovery::visible(&e.state, run), "{label}: a card for what waits for nothing");
                continue;
            }
            assert!(recovery::visible(&e.state, run), "{label}: no card");
            let seen = e.preview(run).await;
            assert!(!has_landing_action(&seen) || *expected == land, "{label}: the card can land it, and nothing waits: {seen}");
            if *expected == look {
                let actions = seen["actions"].as_array().unwrap();
                assert!(*actions == [json!("end")], "{label}: {seen}");
                assert!(!seen["reason"].as_str().unwrap().contains("现场需核对"), "{label} moved={moved}: {seen}");
                let refused = seen["tasks"].as_array().unwrap().iter().find(|t| t["id"] == "t1").unwrap();
                if run["attempts"].as_array().unwrap().iter().any(|a| a["taskId"] == "t1" && a.get("after").is_none()) {
                    assert_eq!(
                        (&refused["worktree"], &refused["files"]),
                        (&json!(wt.to_string_lossy()), &json!(["src/note.txt"])),
                        "{label}: {seen}"
                    );
                }
                // What the candidate did take is told as that.
                if let Some(taken) = seen["tasks"].as_array().unwrap().iter().find(|t| t["id"] == "t2") {
                    assert_eq!((&taken["status"], &taken["files"]), (&json!("reuse"), &json!(["src/note.txt"])), "{label}: {seen}");
                }
            } else if run["planId"].is_null() {
                // Its card offers nothing, and it holds no folder either: `local::work` asks for the approval too.
                assert_eq!(seen["actions"], json!([]), "{label}: {seen}");
                let run = run.clone();
                assert!(e.state.db.call(move |conn| Ok(recovery::assert_approved(conn, &run).is_err())).await.unwrap(), "{label}");
            } else if !moved {
                assert_eq!(has_landing_action(&seen), !offers.is_empty(), "{label}: {seen}");
                assert!(offers.is_empty() || seen["actions"].as_array().unwrap().contains(&json!(offers)), "{label}: {seen}");
            }
        }
    }

    // A folder is named only while it is there: of the task that was cleaned up, and of the one that was refused.
    let failed = with(stage_refused_att[0].clone(), json!({"id": "b1", "taskId": "t2", "receipt": "FAILED", "path": wt.join("gone")}));
    let two = json!([task, with(task.clone(), json!({"id": "t2"}))]);
    let run = cut("BLOCKED", json!({"attempts": [stage_refused_att[0], failed], "tasks": two}));
    let folders = |seen: &Value| [0, 1].map(|at| seen["tasks"][at]["worktree"].as_str().map(str::to_string));
    let seen = e.preview(&run).await;
    assert_eq!(folders(&seen), [Some(wt.to_string_lossy().into_owned()), None], "{seen}");
    std::fs::remove_dir_all(&wt).unwrap();
    let seen = e.preview(&run).await;
    assert_eq!(folders(&seen), [None, None], "{seen}");
    assert!(seen["reason"].as_str().unwrap().contains("已经不在了"), "{seen}");

    let _ = integ.close(false).await;
}
