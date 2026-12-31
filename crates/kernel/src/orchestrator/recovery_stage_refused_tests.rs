//! DLV4 tests: when an ordinary (non-carry-on) run fails to stage a completed member delivery,
//! `position_limits::stage` records the `carry_on::why_refused` reason regardless of `going_on`,
//! the recovery view shows the folder, branch, reason, and next step with truthful wording (never
//! borrowing carry-on / cli-exit / history-only copy), offers `end` and actually closes the run,
//! and when `ENFORCEABLE = false` a successful stage writes the exact same attempt record as before.

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

use serde_json::{Map, Value, json};
use tokio::sync::{Mutex, watch};

use super::complexity::Level;
use super::git_run::RunIntegration;
use super::lineup::Pinned;
use super::managed::{Run, TaskState};
use super::position_accept_tests::{Env, row};
use super::recovery_matrix_tests::git;
use super::stopping::Stops;
use super::worker::Job;
use super::{carry_on, position_limits, readback, recovery, recovery_ops, runs};
use crate::worktree::Context;

fn make_job(thread_id: &str, task_id: &str, base: &str, scope: &[&str]) -> Job {
    let task = json!({
        "id": task_id,
        "title": "修改 note.txt",
        "executionSpec": "修改 src/note.txt",
        "role": "implement",
        "agentId": "codex",
        "writeScope": scope,
        "targetFiles": ["src/note.txt"],
        "dependsOn": [],
        "acceptanceCriteria": ["note.txt 已更新"],
    });
    Job {
        thread_id: thread_id.into(),
        task,
        agent: json!({"id": "codex", "displayName": "Codex", "kind": "cli"}),
        pinned: Pinned::for_test(json!({"agent": "codex"})),
        level: Level::Medium,
        base: base.into(),
    }
}

async fn setup_candidate_and_member(
    e: &Env,
    run_id: &str,
    branch_leaf: &str,
    write_content: &str,
) -> (Arc<RunIntegration>, Context, String) {
    std::fs::create_dir_all(e.f.workspace.join("src")).unwrap();
    std::fs::write(e.f.workspace.join("src/note.txt"), "base\n").unwrap();
    git(&e.f.workspace, &["add", "--", "src/note.txt"]);
    git(&e.f.workspace, &["commit", "-m", "add note"]);
    let integ = Arc::new(RunIntegration::open(&e.f.workspace, run_id).await.unwrap());
    let base = integ.source_ref().await;
    let wt_path = e.f.root.join("worktrees").join(&e.f.session_id).join(branch_leaf);
    let branch = format!("agentoffice/{branch_leaf}");
    git(&e.f.workspace, &["worktree", "add", "-b", &branch, &wt_path.to_string_lossy(), &base]);
    std::fs::write(wt_path.join("src/note.txt"), write_content).unwrap();
    let ctx = Context {
        is_git_worktree: true,
        workspace_path: e.f.workspace.clone(),
        execution_path: wt_path,
        branch_name: Some(branch),
        base_commit: Some(base.clone()),
        shared_links: vec![],
        setup_notes: vec![],
    };
    (integ, ctx, base)
}

fn make_run_state(e: &Env, ids: (&str, &str, &str, &str), integ: &Arc<RunIntegration>, ctx: &Context, base: &str) -> Arc<Mutex<Run>> {
    let (run_id, task_id, thread_id, attempt_id) = ids;
    let job = make_job(thread_id, task_id, base, &["src"]);
    let (_tx, abort) = watch::channel(false);
    let mut states = HashMap::new();
    states.insert(task_id.into(), TaskState::Failed);
    let mut run = Run {
        run_id: run_id.into(),
        session_id: e.f.session_id.clone(),
        user_goal: "修改 note.txt".into(),
        thread_ids: vec![thread_id.into()],
        feedback_emitted: false,
        workspace: e.f.workspace.to_string_lossy().into_owned(),
        workspace_key: e.f.workspace.to_string_lossy().into_owned(),
        policy: json!({"approvalMode": "auto"}),
        supervisor_id: "claude".into(),
        tasks: vec![job.task.clone()],
        threads: vec![(task_id.into(), thread_id.into())],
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
        candidate_sha: base.into(),
        disable_prerequisites: false,
        stops: Arc::new(Stops::default()),
        not_begun: None,
        unstarted: vec![],
    };
    run.attempts_mut().push(json!({
        "id": attempt_id,
        "threadId": thread_id,
        "taskId": task_id,
        "agentId": "codex",
        "input": base,
        "dependencies": {},
        "path": ctx.execution_path.to_string_lossy(),
        "branch": ctx.branch_name,
        "startedAt": 1000,
        "exitedAt": 2000,
        "receipt": "PASSED",
        "exitCode": 0,
    }));
    Arc::new(Mutex::new(run))
}

#[tokio::test]
async fn enforceable_false_stage_success_writes_identical_attempt_record() {
    // Default test state has organization enforcement off (`ENFORCEABLE = false`, pinned in routes_tests).
    let e = Env::new().await;
    let (integ, ctx, base) = setup_candidate_and_member(&e, "run_ok_enffalse", "ok-enffalse", "good change\n").await;
    let run_ref = make_run_state(&e, ("run_ok_enffalse", "t1", "th_ok", "att_ok"), &integ, &ctx, &base);
    let before_attempt = run_ref.lock().await.attempts()[0].clone();
    let job = make_job("th_ok", "t1", &base, &["src"]);
    let receipt = json!({"status": "PASSED", "files": [{"path": "src/note.txt", "status": "modified"}]});

    let staged = position_limits::stage(&e.state, &run_ref, &job, "att_ok", &receipt, &integ, &ctx, false)
        .await
        .expect("stage must succeed when ENFORCEABLE=false");
    assert_eq!(staged.files, vec!["src/note.txt"]);

    let after_attempt = run_ref.lock().await.attempts()[0].clone();
    // On success, `position_limits::stage` must not mutate the attempt record at all (byte-for-byte identical).
    assert_eq!(after_attempt, before_attempt, "stage success must leave attempt record byte-for-byte identical");
    assert!(after_attempt.get(carry_on::REFUSED).is_none());
    assert!(after_attempt.get(position_limits::REFUSED).is_none());
    let _ = integ.close(false).await;
}

#[tokio::test]
async fn ordinary_run_stage_refused_shows_folder_branch_reason_and_end_action() {
    let e = Env::new().await;
    let (integ, ctx, base) = setup_candidate_and_member(&e, "run_p1", "ord-refused", "member work\n").await;
    let run_ref = make_run_state(&e, ("run_p1", "t1", "th_ord", "att_ord"), &integ, &ctx, &base);
    let job = make_job("th_ord", "t1", &base, &["src"]);
    let receipt = json!({"status": "PASSED", "files": [{"path": "src/note.txt", "status": "modified"}]});

    // Record a readback blob for the old content, then tamper with the file so stage fails with DeliveryChanged.
    let files = vec![json!({"path": "src/note.txt", "status": "modified"})];
    let thread_val = json!({"id": "th_ord"});
    let exit = super::receipt::Exit { code: Some(0), timed_out: false, started: true };
    let input = super::receipt::ReceiptInput {
        thread: &thread_val,
        task: &job.task,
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
    readback::readback(&input, &ctx, &files).await.unwrap();
    std::fs::write(ctx.execution_path.join("src/note.txt"), "changed by hook\n").unwrap();

    // Ordinary run (`going_on = false`): stage fails and MUST record `carry_on::REFUSED`.
    let err = position_limits::stage(&e.state, &run_ref, &job, "att_ord", &receipt, &integ, &ctx, false).await.unwrap_err();
    assert!(!err.is_empty());

    let mut stored = run_ref.lock().await.snapshot("BLOCKED", Some("本轮存在未完成或未交付任务，未合入。"));
    stored["runId"] = json!("run_p1");
    stored["schemaVersion"] = json!(1);
    stored["planId"] = json!("p1");
    stored["revisionCount"] = json!(0);
    stored["attachmentIds"] = json!([]);
    stored["disablePrerequisites"] = json!(false);
    stored["repository"] = json!(integ.repository);
    stored["originalBranch"] = json!(integ.original_branch);
    stored["tasks"] = json!([job.task.clone()]);
    stored["settled"] = json!(true);
    stored["revision"] = json!(1);
    stored["policy"] = e.state.db.call(|conn| super::store::read_policy(conn)).await.unwrap();
    let recorded_why = stored["attempts"][0][carry_on::REFUSED].as_str().unwrap_or_default().to_string();
    assert!(!recorded_why.is_empty(), "ordinary run stage failure must record carry_on::REFUSED: {stored}");

    // Save the approved plan card, thread, and blocked run so recovery::inspect can inspect it.
    let sid = e.f.session_id.clone();
    let original_sha = integ.original_head.clone();
    let tasks = stored["tasks"].clone();
    let plan_payload = json!({
        "planId": "p1",
        "runId": "run_p1",
        "status": "APPROVED",
        "revisionCount": 0,
        "originalGoal": "修改 note.txt",
        "attachmentIds": [],
        "disablePrerequisites": false,
        "planMarkdown": "方案",
        "proposedTasks": tasks,
        "graphVersion": 1,
        "previousStageSha": original_sha,
    });
    let stored_for_db = stored.clone();
    let stored = e
        .state
        .db
        .call(move |conn| {
            conn.execute(
                "INSERT INTO thread_nodes (id, session_id, agent_id, agent_name, title, status, created_at, updated_at)
                 VALUES ('th_ord', ?, 'codex', 'Codex', '修改 note.txt', 'FAILED', 10, 10)",
                rusqlite::params![sid],
            )?;
            conn.execute(
                "INSERT INTO messages (id, session_id, sender_id, sender_name, type, content, attachments_json, plan_payload_json, timestamp)
                 VALUES ('m_ord', ?, 'claude', '主控', 'PLAN_APPROVAL_CARD', '方案', '[]', ?, 11)",
                rusqlite::params![sid, plan_payload.to_string()],
            )?;
            runs::save_run(conn, "run_p1", &stored_for_db)?;
            Ok(runs::get_run(conn, "run_p1")?.unwrap())
        })
        .await
        .unwrap();

    assert!(recovery::visible(&e.state, &stored), "ordinary run with stage refusal must be visible in recovery");
    let seen = e.preview(&stored).await;
    let card_reason = seen["reason"].as_str().unwrap_or_default();
    let wt_str = ctx.execution_path.to_string_lossy().to_string();
    let branch_str = ctx.branch_name.as_deref().unwrap();

    // Must explain folder, branch, reason, and next step truthfully.
    assert!(card_reason.contains(&wt_str), "card reason must include folder path: {card_reason}");
    assert!(card_reason.contains(branch_str), "card reason must include branch name: {card_reason}");
    assert!(card_reason.contains(&recorded_why), "card reason must include refusal reason: {card_reason}");
    for forbidden in ["没做成的续做留下的改动", "已退出，保留旧工作树并另开一次尝试", "仅有历史记录"] {
        assert!(!card_reason.contains(forbidden), "card reason must not borrow untrue wording `{forbidden}`: {card_reason}");
    }
    assert_eq!(seen["actions"], json!(["end"]), "must offer end action: {seen}");

    let task_row = row(&seen, "t1");
    assert_eq!(task_row["status"], "blocked", "{task_row}");
    assert_eq!(task_row["worktree"], json!(wt_str), "{task_row}");
    let row_reason = task_row["reason"].as_str().unwrap_or_default();
    assert!(row_reason.contains(&recorded_why), "row reason must include refusal reason: {row_reason}");
    for forbidden in ["没做成的续做留下的改动", "已退出，保留旧工作树并另开一次尝试", "仅有历史记录"] {
        assert!(!row_reason.contains(forbidden), "row reason must not borrow untrue wording `{forbidden}`: {row_reason}");
    }
    assert!(Path::new(&wt_str).join("src/note.txt").is_file(), "member worktree must stay intact");

    // Clicking `end` actually closes the run and hides it from recovery.
    let end_req = json!({"action": "end", "revision": seen["revision"], "expectedSha": seen["expectedSha"], "idempotencyKey": "k-ord-end"});
    let res = recovery_ops::confirm(&e.state, &e.f.session_id, "run_p1", &end_req).await.unwrap();
    assert_eq!(res["ok"], true, "{res}");
    let after = e.state.db.call(|conn| runs::get_run(conn, "run_p1")).await.unwrap().unwrap();
    assert_eq!(after["phase"], "ENDED", "{after}");
    assert!(!recovery::visible(&e.state, &after), "ended run must leave recovery list");
    let _ = integ.close(false).await;
}

#[tokio::test]
async fn planless_ordinary_run_stage_refused_shows_folder_branch_reason_and_end_action() {
    let e = Env::new().await;
    let (integ, ctx, base) = setup_candidate_and_member(&e, "run_planless_refused", "planless-refused", "member work\n").await;
    let run_ref = make_run_state(&e, ("run_planless_refused", "direct", "th_pl", "att_pl"), &integ, &ctx, &base);
    let job = make_job("th_pl", "direct", &base, &["src"]);
    let receipt = json!({"status": "PASSED", "files": [{"path": "src/note.txt", "status": "modified"}]});

    let files = vec![json!({"path": "src/note.txt", "status": "modified"})];
    let thread_val = json!({"id": "th_pl"});
    let exit = super::receipt::Exit { code: Some(0), timed_out: false, started: true };
    let input = super::receipt::ReceiptInput {
        thread: &thread_val,
        task: &job.task,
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
    readback::readback(&input, &ctx, &files).await.unwrap();
    std::fs::write(ctx.execution_path.join("src/note.txt"), "changed later\n").unwrap();

    let _ = position_limits::stage(&e.state, &run_ref, &job, "att_pl", &receipt, &integ, &ctx, false).await.unwrap_err();
    let mut stored = run_ref.lock().await.snapshot("BLOCKED", Some("本轮存在未完成或未交付任务，未合入。"));
    stored["runId"] = json!("run_planless_refused");
    stored["schemaVersion"] = json!(1);
    stored["planId"] = Value::Null;
    stored["repository"] = json!(integ.repository);
    stored["originalBranch"] = json!(integ.original_branch);
    stored["settled"] = json!(true);
    stored["revision"] = json!(1);
    let recorded_why = stored["attempts"][0][carry_on::REFUSED].as_str().unwrap_or_default().to_string();
    assert!(!recorded_why.is_empty(), "planless ordinary run must record carry_on::REFUSED");

    let stored_for_db = stored.clone();
    let stored = e
        .state
        .db
        .call(move |conn| {
            runs::save_run(conn, "run_planless_refused", &stored_for_db)?;
            Ok(runs::get_run(conn, "run_planless_refused")?.unwrap())
        })
        .await
        .unwrap();

    assert!(recovery::visible(&e.state, &stored), "planless stage-refused run must be visible");
    let seen = e.preview(&stored).await;
    let card_reason = seen["reason"].as_str().unwrap_or_default();
    let wt_str = ctx.execution_path.to_string_lossy().to_string();
    let branch_str = ctx.branch_name.as_deref().unwrap();
    assert!(card_reason.contains(&wt_str), "{card_reason}");
    assert!(card_reason.contains(branch_str), "{card_reason}");
    assert!(card_reason.contains(&recorded_why), "{card_reason}");
    assert!(!card_reason.contains("仅有历史记录"), "{card_reason}");
    assert_eq!(seen["actions"], json!(["end"]), "{seen}");

    let end_req = json!({"action": "end", "revision": seen["revision"], "expectedSha": seen["expectedSha"], "idempotencyKey": "k-pl-end"});
    let res = recovery_ops::confirm(&e.state, &e.f.session_id, "run_planless_refused", &end_req).await.unwrap();
    assert_eq!(res["ok"], true, "{res}");
    let _ = integ.close(false).await;
}
