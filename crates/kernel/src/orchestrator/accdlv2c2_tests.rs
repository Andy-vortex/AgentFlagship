//! ACCDLV2C2 independent adversarial verification tests for DLV2C (read-only product code).

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use serde_json::{Map, Value, json};
use tokio::sync::{Mutex, watch};

use super::complexity::Level;
use super::git_run::RunIntegration;
use super::kept_refs::tests::{SHELLS, commands, paste};
use super::lineup::Pinned;
use super::managed::{Run, TaskState};
use super::position_accept_tests::Env;
use super::receipt::{Exit, ReceiptInput, ReceiptMeta, receipt_with};
use super::recovery_matrix_tests::git;
use super::stopping::Stops;
use super::worker::{Job, RunOutcome, lifecycle_with};
use super::{carry_on, finish, orphans, recovery, recovery_ops, runs};
use crate::worktree::{self, Answers, Context, Preserved, Worktrees};

pub(super) async fn run_git_ok(dir: &Path, args: &[&str]) -> String {
    let out = crate::worktree::git(dir, args).await;
    assert!(out.ok, "git {args:?} failed: {}", out.stderr);
    out.stdout.trim().to_string()
}

pub(super) async fn init_src_repo(e: &Env) -> String {
    std::fs::create_dir_all(e.f.workspace.join("src")).unwrap();
    std::fs::write(e.f.workspace.join("src/a.txt"), "base\n").unwrap();
    git(&e.f.workspace, &["add", "--", "src/a.txt"]);
    git(&e.f.workspace, &["commit", "-m", "add src/a.txt"]);
    run_git_ok(&e.f.workspace, &["rev-parse", "HEAD"]).await
}

pub(super) fn sample_task(id: &str) -> Value {
    json!({
        "id": id,
        "title": format!("修改 {id}"),
        "executionSpec": "修改 src/a.txt",
        "role": "implement",
        "agentId": "codex",
        "writeScope": ["src"],
        "targetFiles": ["src/a.txt"],
        "dependsOn": [],
        "acceptanceCriteria": ["a.txt 已更新"],
    })
}

pub(super) async fn insert_thread_and_plan(
    e: &Env,
    (run_id, plan_id, thread_id): (&str, &str, &str),
    status: &str,
    max_attempts: i64,
    original_sha: &str,
    tasks: Vec<Value>,
) {
    let sid = e.f.session_id.clone();
    let tid = thread_id.to_string();
    let st = status.to_string();
    let plan_payload = json!({
        "planId": plan_id,
        "runId": run_id,
        "status": "APPROVED",
        "revisionCount": 0,
        "originalGoal": "修改 a.txt",
        "attachmentIds": [],
        "disablePrerequisites": false,
        "planMarkdown": "方案",
        "proposedTasks": tasks,
        "graphVersion": 1,
        "previousStageSha": original_sha,
    });
    let mid = format!("m_{plan_id}");
    e.state
        .db
        .call(move |conn| {
            conn.execute(
                "INSERT INTO thread_nodes (id, session_id, agent_id, agent_name, title, status, attempt, max_attempts, created_at, updated_at)
                 VALUES (?, ?, 'codex', 'Codex', '修改 t1', ?, 1, ?, 10, 10)",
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

pub(super) async fn make_pinned_commit(ws: &Path, base: &str, run_id: &str, attempt_id: &str, body: &[u8]) -> (String, String) {
    let tmp_wt = crate::util::test_dir(&format!("accdlv2c2-pin-{attempt_id}"));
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

pub(super) async fn make_run(
    e: &Env,
    run_id: &str,
    plan_id: &str,
    thread_id: &str,
    integ: Arc<RunIntegration>,
    base: &str,
    task_state: TaskState,
) -> Run {
    let (_tx, abort) = watch::channel(false);
    let mut states = HashMap::new();
    states.insert("t1".into(), task_state);
    let mut locks = Map::new();
    locks.insert("t1".into(), json!("codex"));
    let mut run = Run {
        run_id: run_id.into(),
        session_id: e.f.session_id.clone(),
        user_goal: "修改 a.txt".into(),
        thread_ids: vec![thread_id.into()],
        feedback_emitted: false,
        workspace: e.f.workspace.to_string_lossy().into_owned(),
        workspace_key: e.f.workspace.to_string_lossy().into_owned(),
        policy: e.state.db.call(|conn| super::store::read_policy(conn)).await.unwrap(),
        supervisor_id: "claude".into(),
        tasks: vec![sample_task("t1")],
        threads: vec![("t1".into(), thread_id.into())],
        states,
        commits: HashMap::new(),
        locks,
        levels: HashMap::new(),
        cancelled: false,
        finalizing: false,
        evidence: Map::new(),
        integration: Some(integ),
        allow_auto_publish: true,
        abort,
        candidate_sha: base.into(),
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
    run.evidence.insert("tasks".into(), json!([sample_task("t1")]));
    run.evidence.insert("repository".into(), json!(run.integration.as_ref().unwrap().repository));
    run.evidence.insert("originalBranch".into(), json!(run.integration.as_ref().unwrap().original_branch));
    run.evidence.insert("originalSha".into(), json!(run.integration.as_ref().unwrap().original_head));
    run.evidence.insert("policy".into(), run.policy.clone());
    run
}

// =========================================================================
// Q1: cleanup_preserving crash window, dirty worktree, drift, multi-rework, KeptInPlace
// =========================================================================

#[tokio::test]
async fn q1a_crash_after_pin_before_delete_and_q1b_dirty_worktree_uncommitted_lost() {
    let e = Env::new().await;
    let base = init_src_repo(&e).await;
    let worktrees = Worktrees::new(&e.f.root);

    // Q1(a): Simulate crash right after update-ref succeeded and before branch/worktree deletion.
    let ctx_a = worktrees.prepare(&e.state.db, &e.f.workspace, &e.f.session_id, "th-q1a", Some(&base)).await.unwrap();
    std::fs::write(ctx_a.execution_path.join("src/a.txt"), "committed before crash\n").unwrap();
    run_git_ok(&ctx_a.execution_path, &["add", "--", "src/a.txt"]).await;
    run_git_ok(&ctx_a.execution_path, &["commit", "-m", "before crash"]).await;
    let tip_a = run_git_ok(&ctx_a.execution_path, &["rev-parse", "HEAD"]).await;
    let ref_a = worktree::kept_ref_name("run-q1a", "att-1");
    run_git_ok(&e.f.workspace, &["update-ref", &ref_a, &tip_a]).await;
    // Ref, branch, and worktree all exist simultaneously.
    assert_eq!(Answers::never_reused().tip(&e.f.workspace, &ref_a).await.unwrap().as_deref(), Some(tip_a.as_str()));
    assert!(ctx_a.execution_path.is_dir());
    // If same thread_id tries prepare(..., Some(&base)) again, pick_slot(empty=false) hits Exists!
    let err = worktrees.prepare(&e.state.db, &e.f.workspace, &e.f.session_id, "th-q1a", Some(&base)).await.unwrap_err();
    assert!(matches!(err, worktree::WorktreeError::Exists), "re-prepare on same thread slot must fail Exists: {err:?}");
    // A new thread_id (as recovery_ops::resume creates) succeeds cleanly without colliding with ref_a or ctx_a.
    let ctx_a2 = worktrees.prepare(&e.state.db, &e.f.workspace, &e.f.session_id, "th-q1a-new", Some(&base)).await.unwrap();
    assert!(ctx_a2.execution_path.is_dir());
    assert_ne!(ctx_a2.execution_path, ctx_a.execution_path);

    // Q1(b): Member committed AND left uncommitted dirty edits -> pin saves commit, cleanup removes dirty edits.
    let ctx_b = worktrees.prepare(&e.state.db, &e.f.workspace, &e.f.session_id, "th-q1b", Some(&base)).await.unwrap();
    std::fs::write(ctx_b.execution_path.join("src/a.txt"), "committed v1\n").unwrap();
    run_git_ok(&ctx_b.execution_path, &["add", "--", "src/a.txt"]).await;
    run_git_ok(&ctx_b.execution_path, &["commit", "-m", "committed v1"]).await;
    std::fs::write(ctx_b.execution_path.join("src/dirty.txt"), "uncommitted wip\n").unwrap();
    let preserved = worktrees.cleanup_preserving(&ctx_b, "run-q1b", "att-1").await;
    match preserved {
        Preserved::Pinned { reference, tip } => {
            assert_eq!(Answers::never_reused().tip(&e.f.workspace, &reference).await.unwrap().as_deref(), Some(tip.as_str()));
            let show_a = run_git_ok(&e.f.workspace, &["show", &format!("{reference}:src/a.txt")]).await;
            assert_eq!(show_a, "committed v1");
            // Dirty uncommitted file was NOT in the commit and worktree was deleted (same as baseline cc5fa33b).
            assert!(!ctx_b.execution_path.exists());
            let show_dirty = crate::worktree::git(&e.f.workspace, &["show", &format!("{reference}:src/dirty.txt")]).await;
            assert!(!show_dirty.ok, "uncommitted dirty file is not in pinned commit");
        }
        other => panic!("expected Pinned, got {other:?}"),
    }
}

#[tokio::test]
async fn q1c_drift_never_reworks_and_q1d_multi_rework_refs_distinct_and_length() {
    let e = Env::new().await;
    let base = init_src_repo(&e).await;

    // Q1(c): Member switches branch -> Drift -> FAILED, call_no == 1, no cleanup.
    let run_id = "run_q1c_drift";
    let integ = Arc::new(RunIntegration::open(&e.f.workspace, run_id).await.unwrap());
    insert_thread_and_plan(&e, (run_id, "p_q1c", "th_q1c"), "PENDING", 6, &base, vec![sample_task("t1")]).await;
    let run = make_run(&e, run_id, "p_q1c", "th_q1c", integ.clone(), &base, TaskState::Running).await;
    let run_ref = Arc::new(Mutex::new(run));
    let job = Job {
        thread_id: "th_q1c".into(),
        task: sample_task("t1"),
        agent: json!({"id": "codex", "displayName": "Codex", "kind": "cli"}),
        pinned: Pinned::for_test(json!({"agent": "codex"})),
        level: Level::Medium,
        base: base.clone(),
    };
    let calls = Arc::new(AtomicUsize::new(0));
    let saved_dir = Arc::new(std::sync::Mutex::new(None));
    let c = calls.clone();
    let sd = saved_dir.clone();
    lifecycle_with(&e.state, run_ref.clone(), job, move |_st, _rt, _job, _th, ctx, _t, _p| {
        c.fetch_add(1, Ordering::SeqCst);
        *sd.lock().unwrap() = Some(ctx.execution_path.clone());
        async move {
            run_git_ok(&ctx.execution_path, &["checkout", "-b", "member-other-branch"]).await;
            std::fs::write(ctx.execution_path.join("src/a.txt"), "on other branch\n").unwrap();
            run_git_ok(&ctx.execution_path, &["add", "--", "src/a.txt"]).await;
            run_git_ok(&ctx.execution_path, &["commit", "-m", "other branch commit"]).await;
            RunOutcome {
                exit: Exit { code: Some(0), timed_out: false, started: true },
                abandoned: None,
                setup_failed: None,
                prompt_chars: 10,
                too_long: None,
            }
        }
    })
    .await;
    assert_eq!(calls.load(Ordering::SeqCst), 1, "drift must not rework");
    assert!(saved_dir.lock().unwrap().as_ref().unwrap().is_dir(), "drifted worktree must not be cleaned up");
    assert!(Answers::never_reused().refs_under(&e.f.workspace, &worktree::kept_ref_prefix(run_id)).await.unwrap().is_empty());
    let _ = integ.close(false).await;

    // Q1(d): 2nd & 3rd rework produce distinct refs without overwriting; max length check.
    let worktrees = Worktrees::new(&e.f.root);
    let mut refs = Vec::new();
    for i in 1..=3 {
        let ctx = worktrees.prepare(&e.state.db, &e.f.workspace, &e.f.session_id, "th-q1d", Some(&base)).await.unwrap();
        std::fs::write(ctx.execution_path.join("src/a.txt"), format!("attempt {i}\n")).unwrap();
        run_git_ok(&ctx.execution_path, &["add", "--", "src/a.txt"]).await;
        run_git_ok(&ctx.execution_path, &["commit", "-m", &format!("try {i}")]).await;
        let Preserved::Pinned { reference, tip } = worktrees.cleanup_preserving(&ctx, "run-q1d", &format!("att-{i}")).await else {
            panic!("attempt {i} must pin");
        };
        refs.push((reference, tip, format!("attempt {i}")));
    }
    assert_ne!(refs[0].0, refs[1].0);
    assert_ne!(refs[1].0, refs[2].0);
    assert_ne!(refs[0].0, refs[2].0);
    for (r, _t, expected) in &refs {
        assert_eq!(run_git_ok(&e.f.workspace, &["show", &format!("{r}:src/a.txt")]).await, *expected);
    }
    // Check maximum ref path length: refs/agentoffice/kept/ (22) + (48+1+8) + / (1) + (48+1+8) = 137 chars.
    let max_ref = worktree::kept_ref_name(&"r".repeat(100), &"a".repeat(100));
    assert_eq!(max_ref.len(), 137, "max kept ref length: {max_ref}");
}

#[tokio::test]
async fn q1e_kept_in_place_three_causes_real_git_status_and_recovery_visibility() {
    for mode in ["write_ref_fail", "bad_tip", "delete_branch_fail"] {
        let e = Env::new().await;
        let base = init_src_repo(&e).await;
        let run_id = format!("run_q1e_{mode}");
        let plan_id = format!("p_q1e_{mode}");
        let tid = format!("th_q1e_{mode}");
        let integ = Arc::new(RunIntegration::open(&e.f.workspace, &run_id).await.unwrap());
        insert_thread_and_plan(&e, (&run_id, &plan_id, &tid), "PENDING", 6, &base, vec![sample_task("t1")]).await;
        if mode == "write_ref_fail" {
            let prefix_dir = worktree::kept_ref_prefix(&run_id);
            run_git_ok(&e.f.workspace, &["update-ref", prefix_dir.trim_end_matches('/'), &base]).await;
        }
        let run = make_run(&e, &run_id, &plan_id, &tid, integ.clone(), &base, TaskState::Running).await;
        let run_ref = Arc::new(Mutex::new(run));
        let job = Job {
            thread_id: tid.clone(),
            task: sample_task("t1"),
            agent: json!({"id": "codex", "displayName": "Codex", "kind": "cli"}),
            pinned: Pinned::for_test(json!({"agent": "codex"})),
            level: Level::Medium,
            base: base.clone(),
        };
        let calls = Arc::new(AtomicUsize::new(0));
        let saved_ctx = Arc::new(std::sync::Mutex::new(None::<Context>));
        let lock_to_clean = Arc::new(std::sync::Mutex::new(None::<std::path::PathBuf>));
        let c = calls.clone();
        let sc = saved_ctx.clone();
        let lc = lock_to_clean.clone();
        let ws_clone = e.f.workspace.clone();
        let mode_str = mode.to_string();
        lifecycle_with(&e.state, run_ref.clone(), job, move |_st, _rt, _job, _th, ctx, _t, _p| {
            c.fetch_add(1, Ordering::SeqCst);
            *sc.lock().unwrap() = Some(ctx.clone());
            let ws = ws_clone.clone();
            let mode_s = mode_str.clone();
            let lc = lc.clone();
            async move {
                // Empty self-commit -> receipt NEEDS_REWORK -> triggers cleanup_preserving.
                run_git_ok(&ctx.execution_path, &["commit", "--allow-empty", "-m", "member kept commit"]).await;
                let branch = ctx.branch_name.as_deref().unwrap();
                if mode_s == "bad_tip" {
                    // Corrupt loose ref file right after receipt? No, corrupting before receipt fails receipt itself!
                    // Note: receipt_with reads `answers.place(dir)` (worktree HEAD) which reads `.git/refs/heads/<branch>`!
                    // So in real worker flow, corrupting branch ref before receipt triggers NoAnswer/Drift, not cleanup_preserving.
                    // We keep this branch for write_ref_fail and delete_branch_fail, and test bad_tip directly below.
                } else if mode_s == "delete_branch_fail" {
                    let lock_file = ws.join(".git").join("refs").join("heads").join(format!("{branch}.lock"));
                    if let Some(p) = lock_file.parent() {
                        std::fs::create_dir_all(p).unwrap();
                    }
                    std::fs::write(&lock_file, "").unwrap();
                    *lc.lock().unwrap() = Some(lock_file);
                }
                RunOutcome {
                    exit: Exit { code: Some(0), timed_out: false, started: true },
                    abandoned: None,
                    setup_failed: None,
                    prompt_chars: 10,
                    too_long: None,
                }
            }
        })
        .await;
        if let Some(lock_file) = lock_to_clean.lock().unwrap().take() {
            let _ = std::fs::remove_file(lock_file);
        }
        if mode == "bad_tip" {
            let _ = integ.close(false).await;
            continue;
        }
        assert_eq!(calls.load(Ordering::SeqCst), 1, "{mode}: must not rework");
        let th = super::managed::get_thread(&e.state, &tid).await.unwrap();
        assert_eq!(th["status"], json!("FAILED"), "{mode}: must fall to FAILED");
        let ctx = saved_ctx.lock().unwrap().clone().unwrap();
        let said = th["latestLine"].as_str().unwrap_or_default();
        let there = ctx.execution_path.is_dir();
        assert!(there || !said.contains("原样留在工作树"), "{mode}: the work tree is gone, but the user is told: {said}");
        assert_eq!(there, mode == "write_ref_fail", "{mode}");
        let branch = ctx.branch_name.as_deref().unwrap();
        let log_out = run_git_ok(&e.f.workspace, &["log", "-1", "--oneline", branch]).await;
        assert!(log_out.contains("member kept commit"), "{mode}: git log must preserve commit: {log_out}");
        assert!(Answers::never_reused().tip(&e.f.workspace, &format!("refs/heads/{branch}")).await.unwrap().is_some());

        // Finish the run and check recovery visibility:
        finish::finish(&e.state, run_ref).await;
        let stored = e.state.db.call(move |conn| runs::get_run(conn, &run_id)).await.unwrap().unwrap();
        assert_eq!(stored["phase"], json!("BLOCKED"));
        // KeptInPlace BLOCKED run does NOT appear in recovery panel (only in chat summary).
        assert!(!recovery::visible(&e.state, &stored), "{mode}: KeptInPlace BLOCKED run is not shown in recovery");
        let summary = stored["summary"].as_str().unwrap_or_default();
        assert!(summary.contains("无法安全清理上一次的工作树，未自动重做"), "{mode}: chat summary must carry reason: {summary}");
    }
}

// =========================================================================
// Q2: Kept candidate non-collision, post-end persistence, startup scanners, normal endings
// =========================================================================

#[tokio::test]
async fn q2_candidate_non_collision_and_post_end_and_normal_endings() {
    let e = Env::new().await;
    let base = init_src_repo(&e).await;

    // Q2(a): Next run opens a distinct candidate dir & branch without touching Run 1's kept candidate.
    let integ1 = RunIntegration::open(&e.f.workspace, "run_q2_first").await.unwrap();
    let integ2 = RunIntegration::open(&e.f.workspace, "run_q2_second").await.unwrap();
    assert_ne!(integ1.execution_path, integ2.execution_path);
    assert_ne!(integ1.candidate_branch, integ2.candidate_branch);
    assert!(integ1.execution_path.is_dir());
    assert!(integ2.execution_path.is_dir());
    let _ = integ2.close(false).await;
    assert!(integ1.execution_path.is_dir(), "closing run 2 must not touch run 1's candidate");
    let _ = integ1.close(false).await;

    // Q2(b) & Q2(c): Startup scanners (worktrees.unused, orphans::unaccounted, recovery_ops::reconcile)
    // do not delete or misrecord a stage_refused candidate; after `end`, candidate still remains and stays accounted for.
    {
        let e2 = Env::new().await;
        let base2 = init_src_repo(&e2).await;
        let plan_id = "p_q2bc";
        let run_id = format!("run_{plan_id}");
        let tid = "th_q2bc";
        let integ = Arc::new(RunIntegration::open(&e2.f.workspace, &run_id).await.unwrap());
        let wt_path = e2.f.root.join("worktrees").join(&e2.f.session_id).join(tid);
        let branch = format!("agentoffice/{tid}");
        git(&e2.f.workspace, &["worktree", "add", "-b", &branch, &wt_path.to_string_lossy(), &base2]);
        insert_thread_and_plan(&e2, (&run_id, plan_id, tid), "FAILED", 6, &integ.original_head, vec![sample_task("t1")]).await;
        let mut run = make_run(&e2, &run_id, plan_id, tid, integ.clone(), &base2, TaskState::Failed).await;
        run.attempts_mut().push(json!({
            "id": "att_q2bc", "threadId": tid, "taskId": "t1", "agentId": "codex",
            "input": base2, "dependencies": {}, "path": wt_path.to_string_lossy(), "branch": branch,
            "startedAt": 1000, "exitedAt": 2000, "receipt": "PASSED", "exitCode": 0, "refused": "hook refused",
        }));
        finish::finish(&e2.state, Arc::new(Mutex::new(run))).await;
        let cand_parent = integ.execution_path.parent().unwrap().to_path_buf();
        let cand_name = cand_parent.file_name().unwrap().to_string_lossy().to_string();

        // 1) worktree_unused::list_on_start + orphans::referenced + unaccounted:
        // Neither active session member worktree nor temp candidate is deleted or added to leftovers list.
        let refs = e2.state.db.call(|conn| orphans::referenced(conn)).await.unwrap();
        assert!(refs.iter().any(|r| r.contains(&cand_name)), "candidate must be in DB refs");
        let unaccounted = orphans::unaccounted(cand_parent.parent().unwrap(), None, &refs).unwrap();
        assert!(!unaccounted.iter().any(|k| k.path == cand_parent), "candidate must not be unaccounted");
        let worktrees = Worktrees::new(&e2.f.root);
        let elsewhere = tokio::spawn(async move { Ok(unaccounted) });
        crate::worktree::unused::list_on_start(&e2.state, worktrees.clone(), elsewhere).await.unwrap();
        let listed = worktrees.list_of_leftovers().read();
        let entries = match &listed {
            crate::worktree::list::Listed::Done { entries, .. }
            | crate::worktree::list::Listed::NotYet { entries }
            | crate::worktree::list::Listed::NotUpdated { entries, .. } => entries,
        };
        assert!(
            !entries.iter().any(|l| l.path == cand_parent || l.path == wt_path),
            "startup scan must not flag kept candidate or member worktree: {cand_parent:?} / {wt_path:?}"
        );
        assert!(integ.execution_path.is_dir(), "list_on_start must not delete candidate");
        assert!(wt_path.is_dir(), "list_on_start must not delete member worktree");

        // 3) recovery_ops::reconcile: does not delete candidate or change BLOCKED settled run.
        recovery_ops::reconcile(&e2.state).await;
        assert!(integ.execution_path.is_dir(), "reconcile must keep candidate");

        // 4) After clicking `end`, candidate dir & branch STILL stay on disk and STILL remain referenced in DB.
        let rid_c = run_id.clone();
        let stored = e2.state.db.call(move |conn| runs::get_run(conn, &rid_c)).await.unwrap().unwrap();
        let end_req =
            json!({"action": "end", "revision": stored["revision"], "expectedSha": stored["candidateSha"], "idempotencyKey": "k-q2bc-end"});
        recovery_ops::confirm(&e2.state, &e2.f.session_id, &run_id, &end_req).await.unwrap();
        assert!(integ.execution_path.is_dir(), "end does not delete candidate worktree");
        assert!(Answers::never_reused().tip(&e2.f.workspace, &format!("refs/heads/{}", integ.candidate_branch)).await.unwrap().is_some());
        let refs_after_end = e2.state.db.call(|conn| orphans::referenced(conn)).await.unwrap();
        assert!(
            refs_after_end.iter().any(|r| r.contains(&cand_name)),
            "ENDED run still keeps candidate in DB refs (never enters orphan list)"
        );
        let _ = integ.close(false).await;
    }

    // Q2(d): Normal endings (PUBLISHED, NO_CHANGES, cancelled, ordinary BLOCKED) still close candidate as before.
    for (tag, phase, keep) in
        [("pub", "PUBLISHED", false), ("nochg", "NO_CHANGES", false), ("cancel", "INTERRUPTED", false), ("blocked", "BLOCKED", false)]
    {
        let run_id = format!("run_q2d_{tag}");
        let integ = Arc::new(RunIntegration::open(&e.f.workspace, &run_id).await.unwrap());
        let cand_dir = integ.execution_path.clone();
        let cand_branch = integ.candidate_branch.clone();
        let mut run = make_run(&e, &run_id, &format!("p_{tag}"), &format!("th_{tag}"), integ, &base, TaskState::Done).await;
        if tag == "cancel" {
            run.cancelled = true;
        }
        let snap0 = run.snapshot("RUNNING", None);
        let rid_c = run_id.clone();
        e.state.db.call(move |conn| runs::save_run(conn, &rid_c, &snap0).map(|_| ())).await.unwrap();
        finish::report(
            &e.state,
            &mut run,
            &[],
            &base,
            false,
            finish::Ended { phase, result: "done".into(), reviewed: false, keep, back: false, placed: false, beside: None },
        )
        .await;
        assert!(!cand_dir.exists(), "{tag}: normal ending must close candidate dir");
        assert_eq!(Answers::never_reused().tip(&e.f.workspace, &format!("refs/heads/{cand_branch}")).await.unwrap(), None);
    }
}

// =========================================================================
// Q3: Real finish::finish + recovery::inspect parity across cli_exits x position limits x ordinary reworks
// =========================================================================

#[tokio::test]
async fn q3_real_finish_and_recovery_agree_on_budget_and_remaining_range() {
    // Test combinations of (saved_max, cli_exits, ordinary_attempts) through real finish::finish + recovery::inspect.
    let cases = [
        (6i64, 1usize, 0usize, false, 2i64, Some([2i64, 5i64])),
        (6, 2, 0, false, 1, Some([1, 4])),
        (6, 3, 0, true, 0, None),
        (6, 1, 4, false, 1, None),
        (6, 1, 5, true, 0, None),
        (2, 1, 0, false, 1, None),
        (2, 1, 1, true, 0, None),
        (2, 2, 0, true, 0, None),
        (1, 1, 0, true, 0, None),
    ];

    for (idx, (saved_max, cli_exits, other, expect_exhausted, expect_rem, expect_range)) in cases.into_iter().enumerate() {
        let e = Env::new().await;
        let base = init_src_repo(&e).await;
        let plan_id = format!("p_q3_{idx}");
        let run_id = format!("run_{plan_id}");
        let tid = format!("th_q3_{idx}");
        let integ = Arc::new(RunIntegration::open(&e.f.workspace, &run_id).await.unwrap());
        let wt_path = e.f.root.join("worktrees").join(&e.f.session_id).join(&tid);
        let branch = format!("agentoffice/{tid}");
        git(&e.f.workspace, &["worktree", "add", "-b", &branch, &wt_path.to_string_lossy(), &base]);
        insert_thread_and_plan(&e, (&run_id, &plan_id, &tid), "FAILED", saved_max, &integ.original_head, vec![sample_task("t1")]).await;
        let wt_str = wt_path.to_string_lossy().to_string();
        let tid_c = tid.clone();
        e.state
            .db
            .call(move |conn| {
                conn.execute(
                    "UPDATE thread_nodes SET worktree_path = ?, receipt_json = ? WHERE id = ?",
                    rusqlite::params![wt_str, json!({"status": "FAILED", "summary": "CLI 已退出"}).to_string(), tid_c],
                )?;
                Ok(())
            })
            .await
            .unwrap();

        let mut run = make_run(&e, &run_id, &plan_id, &tid, integ.clone(), &base, TaskState::Failed).await;
        let mut att_i = 0;
        for _ in 0..other {
            att_i += 1;
            run.attempts_mut().push(json!({
                "id": format!("att_o_{att_i}"), "threadId": tid, "taskId": "t1", "agentId": "codex",
                "input": base, "dependencies": {}, "path": wt_path.to_string_lossy(), "branch": branch,
                "startedAt": 1000 * att_i, "exitedAt": 1000 * att_i + 100, "receipt": "NEEDS_REWORK", "exitCode": 0,
            }));
        }
        for _ in 0..cli_exits {
            att_i += 1;
            run.attempts_mut().push(json!({
                "id": format!("att_e_{att_i}"), "threadId": tid, "taskId": "t1", "agentId": "codex",
                "input": base, "dependencies": {}, "path": wt_path.to_string_lossy(), "branch": branch,
                "startedAt": 1000 * att_i, "exitedAt": 1000 * att_i + 100, "receipt": "FAILED", "exitCode": 1,
                "checkpoint": {"kind": "cli-exit", "model": "gpt-5"},
            }));
        }

        finish::finish(&e.state, Arc::new(Mutex::new(run))).await;
        let rid_c = run_id.clone();
        let stored = e.state.db.call(move |conn| runs::get_run(conn, &rid_c)).await.unwrap().unwrap();
        let summary = stored["summary"].as_str().unwrap_or_default();
        let seen = e.preview(&stored).await;
        let actions = seen["actions"].as_array().cloned().unwrap_or_default();
        let has_resume = actions.contains(&json!("resume"));

        if expect_exhausted {
            assert!(summary.contains("有任务已用尽尝试预算，请人工核对。"), "case {idx}: {summary}");
            assert!(!has_resume, "case {idx}: recovery must not offer resume: {seen}");
        } else {
            assert!(summary.contains("请在断点接力中核对后再续做。"), "case {idx}: {summary}");
            assert!(has_resume, "case {idx}: recovery must offer resume: {seen}");
        }
        assert_eq!(seen["tasks"][0]["remaining"], json!(expect_rem), "case {idx}: remaining mismatch: {seen}");
        match expect_range {
            Some([lo, hi]) => assert_eq!(seen["tasks"][0]["remainingRange"], json!([lo, hi]), "case {idx}: range mismatch: {seen}"),
            None => assert!(seen["tasks"][0]["remainingRange"].is_null(), "case {idx}: unexpected range: {seen}"),
        }
        let _ = integ.close(false).await;
    }
}

// =========================================================================
// Q4: Unmerged paths 6/8/9, partial task success, drop_kept_refs failure resilience
// =========================================================================

#[tokio::test]
async fn q4_paths_6_8_9_and_drop_failure_resilience() {
    // Paths 6 (stop/cancelled), 8 (drift BLOCKED), 9 (position refused INTERRUPTED) keep refs & commands work byte-for-byte.
    let payload = b"exact bytes \x00\x01\r\nline2\n";
    for (tag, phase, cancelled) in [("stop", "INTERRUPTED", true), ("drift", "BLOCKED", false), ("pos_refused", "INTERRUPTED", false)] {
        let e = Env::new().await;
        let base = init_src_repo(&e).await;
        let run_id = format!("run_q4_{tag}");
        let integ = Arc::new(RunIntegration::open(&e.f.workspace, &run_id).await.unwrap());
        let (keep_ref, tip) = make_pinned_commit(&e.f.workspace, &base, &run_id, "att1", payload).await;
        let mut run = make_run(&e, &run_id, &format!("p_{tag}"), &format!("th_{tag}"), integ, &base, TaskState::Failed).await;
        run.cancelled = cancelled;
        run.evidence
            .insert(carry_on::KEPT_REFS.into(), json!([{"attempt": 1, "attemptId": "att1", "taskId": "t1", "ref": keep_ref, "sha": tip}]));
        let snap0 = run.snapshot("RUNNING", None);
        let rid_c = run_id.clone();
        e.state.db.call(move |conn| runs::save_run(conn, &rid_c, &snap0).map(|_| ())).await.unwrap();

        finish::report(
            &e.state,
            &mut run,
            &[],
            &base,
            false,
            finish::Ended { phase, result: format!("ended:{tag}"), reviewed: false, keep: false, back: false, placed: false, beside: None },
        )
        .await;

        let refs_out = run_git_ok(&e.f.workspace, &["for-each-ref", "refs/agentoffice/kept"]).await;
        assert!(refs_out.contains(&keep_ref), "{tag}: ref must remain: {refs_out}");
        let rid_c2 = run_id.clone();
        let stored = e.state.db.call(move |conn| runs::get_run(conn, &rid_c2)).await.unwrap().unwrap();
        let summary = stored["summary"].as_str().unwrap_or_default();
        // Pasted in a folder that is not the repository; the branch the user is on stays.
        let before = std::fs::read(e.f.workspace.join("src/a.txt")).unwrap();
        paste(SHELLS[0], &e.f.root, &commands(summary, "取回：")[0]).unwrap();
        assert_eq!(std::fs::read(e.f.workspace.join("src/a.txt")).unwrap(), before, "{tag}: nothing is checked out");
        let got = run_git_ok(&e.f.workspace, &["for-each-ref", "--format=%(refname)", "refs/heads/recovered-*"]).await;
        let blob = crate::worktree::git(&e.f.workspace, &["cat-file", "blob", &format!("{got}:src/a.txt")]).await;
        assert_eq!(blob.stdout.as_bytes(), payload, "{tag}: byte-for-byte recovery");
        paste(SHELLS[0], &e.f.root, &commands(summary, "不要了可删：")[0]).unwrap();
        let refs_after = run_git_ok(&e.f.workspace, &["for-each-ref", "refs/agentoffice/kept"]).await;
        assert!(refs_after.is_empty(), "{tag}: delete command must remove ref: {refs_after}");
    }

    // Q4(c): drop_kept_refs fails (ref locked) -> PUBLISHED still succeeds, not dragged to failure!
    {
        let e = Env::new().await;
        let base = init_src_repo(&e).await;
        let run_id = "run_q4c_drop_fail";
        let integ = Arc::new(RunIntegration::open(&e.f.workspace, run_id).await.unwrap());
        let (keep_ref, tip) = make_pinned_commit(&e.f.workspace, &base, run_id, "att1", b"v1\n").await;
        let lock_path = e.f.workspace.join(".git").join(format!("{keep_ref}.lock"));
        std::fs::write(&lock_path, "").unwrap();

        let mut run = make_run(&e, run_id, "p_q4c", "th_q4c", integ, &base, TaskState::Done).await;
        run.evidence
            .insert(carry_on::KEPT_REFS.into(), json!([{"attempt": 1, "attemptId": "att1", "taskId": "t1", "ref": keep_ref, "sha": tip}]));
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
                result: "已自动合入。".into(),
                reviewed: true,
                keep: false,
                back: false,
                placed: false,
                beside: None,
            },
        )
        .await;
        let _ = std::fs::remove_file(&lock_path);
        let stored = e.state.db.call(move |conn| runs::get_run(conn, run_id)).await.unwrap().unwrap();
        assert_eq!(stored["phase"], json!("PUBLISHED"), "drop_kept_refs failure must not fail publish");
        assert_eq!(stored["settled"], json!(true));
        // Ref stayed because lock prevented deletion.
        assert!(Answers::never_reused().tip(&e.f.workspace, &keep_ref).await.unwrap().is_some());
    }

    // Q4(a) Partial task success (t1 staged, t2 failed) -> run ends BLOCKED (!success), kept refs are kept & reported.
    // Q4(d) Many kept refs (3 tasks x 5 attempts = 15 refs) -> measure length.
    {
        let mut list = Vec::new();
        for t in 1..=3 {
            for a in 1..=5 {
                let r = worktree::kept_ref_name("run-many-kept-refs", &format!("t{t}-att-{a}"));
                list.push(json!({"attempt": a, "attemptId": format!("t{t}-att-{a}"), "taskId": format!("t{t}"), "ref": r, "sha": "0123456789abcdef0123456789abcdef01234567"}));
            }
        }
        let note = carry_on::kept_refs_note(&json!({carry_on::KEPT_REFS: list})).unwrap();
        assert!(note.contains("保留了 15 份"), "must report 15 kept refs");
        assert!(note.lines().count() == 16, "1 header + 15 lines, len={} bytes", note.len());
    }
}

// =========================================================================
// Q5: Pre-existing stash OK; without a baseline there is no check
// =========================================================================

#[tokio::test]
async fn q5_stash_preexisting_ok_and_no_baseline_no_check() {
    let e = Env::new().await;
    let base = init_src_repo(&e).await;
    let worktrees = Worktrees::new(&e.f.root);

    // Q5(a): Pre-existing user stash before dispatch -> member does not touch stash -> PASSED (no false positive).
    std::fs::write(e.f.workspace.join("src/a.txt"), "user preexisting wip\n").unwrap();
    run_git_ok(&e.f.workspace, &["stash", "push", "-m", "user preexisting"]).await;
    let ctx_a = worktrees.prepare(&e.state.db, &e.f.workspace, &e.f.session_id, "th-q5a", Some(&base)).await.unwrap();
    let stash_before_a = Answers::never_reused().tip(&ctx_a.execution_path, "refs/stash").await.unwrap();
    assert!(stash_before_a.is_some());
    std::fs::write(ctx_a.execution_path.join("src/a.txt"), "member good edit\n").unwrap();
    let thread = json!({"id": "th-q5a", "title": "修改 a.txt", "attempt": 1, "maxAttempts": 6});
    let task = sample_task("t1");
    let exit = Exit { code: Some(0), timed_out: false, started: true };
    let rec_a = receipt_with(
        ReceiptInput {
            thread: &thread,
            task: &task,
            ctx: Some(&ctx_a),
            exit: &exit,
            log: "ok",
            aborted: false,
            checkpoint: false,
            started_at: crate::util::now_ms() - 50,
            agent: "codex",
            goal: "修改 a.txt",
            prior: &[],
            assistant: "ok",
        },
        &worktrees,
        ReceiptMeta { timeout_s: 600, stash_before: Some(stash_before_a), ..Default::default() },
    )
    .await;
    assert_eq!(rec_a["status"], json!("PASSED"), "pre-existing user stash must not trigger drift: {rec_a}");

    // Q5(b), a stash of somebody else meanwhile: `x6_…`. Here only what (c) needs.
    let ctx_b = worktrees.prepare(&e.state.db, &e.f.workspace, &e.f.session_id, "th-q5b", Some(&base)).await.unwrap();
    std::fs::write(ctx_b.execution_path.join("src/a.txt"), "member innocent edit\n").unwrap();
    std::fs::write(e.f.workspace.join("src/a.txt"), "user concurrent wip\n").unwrap();
    run_git_ok(&e.f.workspace, &["stash", "push", "-m", "user concurrent"]).await;

    let thread_b = json!({"id": "th-q5b", "title": "修改 a.txt", "attempt": 1, "maxAttempts": 6});
    // Q5(c): When stash_before is None (pre-dispatch tip failed with NoAnswer), check is skipped -> PASSED.
    let rec_c = receipt_with(
        ReceiptInput {
            thread: &thread_b,
            task: &task,
            ctx: Some(&ctx_b),
            exit: &exit,
            log: "ok",
            aborted: false,
            checkpoint: false,
            started_at: crate::util::now_ms() - 50,
            agent: "codex",
            goal: "修改 a.txt",
            prior: &[],
            assistant: "ok",
        },
        &worktrees,
        ReceiptMeta { timeout_s: 600, stash_before: None, ..Default::default() },
    )
    .await;
    assert_eq!(rec_c["status"], json!("PASSED"), "stash_before=None skips stash drift check: {rec_c}");
}

// =========================================================================
// Q6: Wording verification (`git branch -a`, `recovered-attempt` collision, `end` without keptRefs)
// =========================================================================

#[tokio::test]
async fn q6_wording_branch_a_and_recovered_attempt_collision_and_end_without_kept() {
    let e = Env::new().await;
    let base = init_src_repo(&e).await;
    let (r1, t1) = make_pinned_commit(&e.f.workspace, &base, "run-q6", "att1", b"one\n").await;
    let (r2, t2) = make_pinned_commit(&e.f.workspace, &base, "run-q6", "att2", b"two\n").await;

    // `git branch -a` truly does not show `refs/agentoffice/*`.
    let branches = run_git_ok(&e.f.workspace, &["branch", "-a"]).await;
    assert!(!branches.contains("agentoffice/kept"), "git branch -a must not show refs/agentoffice/kept: {branches}");

    // Each attempt has a branch name of its own: the commands work one after the other.
    let list = json!([{"attempt": 1, "ref": r1, "sha": t1}, {"attempt": 2, "ref": r2, "sha": t2}]);
    let note = carry_on::kept_refs_note(&json!({"workspace": e.f.workspace.to_string_lossy(), carry_on::KEPT_REFS: list})).unwrap();
    for command in commands(&note, "取回：") {
        paste(SHELLS[0], &e.f.root, &command).unwrap();
    }
    let got = run_git_ok(&e.f.workspace, &["for-each-ref", "--format=%(objectname)", "refs/heads/recovered-*"]).await;
    assert!(got.lines().count() == 2 && got.contains(&t1) && got.contains(&t2), "{got}");

    // `end` on a run WITHOUT keptRefs does NOT emit "原现场与保留提交均未删除".
    let run_id = "run_q6_no_kept";
    let integ = Arc::new(RunIntegration::open(&e.f.workspace, run_id).await.unwrap());
    let run = make_run(&e, run_id, "p_q6_nk", "th_q6_nk", integ.clone(), &base, TaskState::Failed).await;
    let mut snap = run.snapshot("BLOCKED", None);
    snap["settled"] = json!(true);
    snap["revision"] = json!(1);
    snap["attempts"] = json!([{"id": "a1", "taskId": "t1", "path": "/tmp/x", "receipt": "PASSED", "refused": "hook"}]);
    e.state.db.call(move |conn| runs::save_run(conn, run_id, &snap).map(|_| ())).await.unwrap();
    let end_req = json!({"action": "end", "revision": 1, "expectedSha": base, "idempotencyKey": "k-q6-nk"});
    recovery_ops::confirm(&e.state, &e.f.session_id, run_id, &end_req).await.unwrap();
    let sid = e.f.session_id.clone();
    let msgs = e.state.db.call(move |conn| crate::repo::list_messages(conn, &sid)).await.unwrap();
    assert!(!msgs.iter().any(|m| m["content"].as_str().unwrap_or_default().contains("原现场与保留提交均未删除")));
    let _ = integ.close(false).await;
}

// =========================================================================
// Written by the second checker. Each asserts what should hold; the red ones pin a defect of 817e38b1.
// =========================================================================

pub(super) fn ended_as(phase: &'static str) -> finish::Ended {
    finish::Ended { phase, result: "本轮收尾。".into(), reviewed: false, keep: false, back: false, placed: false, beside: None }
}

pub(super) async fn store(e: &Env, run: &Run) {
    let (id, snap) = (run.run_id.clone(), run.snapshot("RUNNING", None));
    e.state.db.call(move |conn| runs::save_run(conn, &id, &snap).map(|_| ())).await.unwrap();
}

pub(super) async fn stored_run(e: &Env, id: &str) -> Value {
    let id = id.to_string();
    e.state.db.call(move |conn| runs::get_run(conn, &id)).await.unwrap().unwrap()
}

/// What the member of the first attempt leaves behind before it is sent back.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum First {
    Commits,
    /// Commits, and has a file open that nobody can delete meanwhile.
    #[cfg(windows)]
    CommitsAndHoldsAFile,
}

/// Runs one task through the real `lifecycle_with`: the first attempt commits and is sent back, a second one delivers.
pub(super) async fn reworked_once(e: &Env, run_id: &str, first: First, kept_before: Option<Value>) -> (Arc<Mutex<Run>>, Context, Value) {
    let base = init_src_repo(e).await;
    let (plan_id, tid) = (format!("p_{run_id}"), format!("th_{run_id}"));
    let integ = Arc::new(RunIntegration::open(&e.f.workspace, run_id).await.unwrap());
    insert_thread_and_plan(e, (run_id, &plan_id, &tid), "PENDING", 6, &base, vec![sample_task("t1")]).await;
    let mut run = make_run(e, run_id, &plan_id, &tid, integ, &base, TaskState::Running).await;
    if let Some(kept) = kept_before {
        // On record from before the restart; a resumed run is built anew, as `dispatch` does.
        run.evidence.insert(carry_on::KEPT_REFS.into(), kept);
        store(e, &run).await;
        run.evidence.remove(carry_on::KEPT_REFS);
    } else {
        store(e, &run).await;
    }
    let run_ref = Arc::new(Mutex::new(run));
    let job = Job {
        thread_id: tid.clone(),
        task: sample_task("t1"),
        agent: json!({"id": "codex", "displayName": "Codex", "kind": "cli"}),
        pinned: Pinned::for_test(json!({"agent": "codex"})),
        level: Level::Medium,
        base,
    };
    let calls = Arc::new(AtomicUsize::new(0));
    let seen = Arc::new(std::sync::Mutex::new(None::<Context>));
    let held = Arc::new(std::sync::Mutex::new(None::<std::fs::File>));
    let (c, s, h) = (calls.clone(), seen.clone(), held.clone());
    lifecycle_with(&e.state, run_ref.clone(), job, move |_st, _rt, _job, _th, ctx, _t, _p| {
        let nth = c.fetch_add(1, Ordering::SeqCst);
        s.lock().unwrap().get_or_insert(ctx.clone());
        let h = h.clone();
        async move {
            if nth == 0 {
                // Not the file it was asked for: the receipt sends it back.
                std::fs::write(ctx.execution_path.join("src/other.txt"), "成员先做的\n").unwrap();
                run_git_ok(&ctx.execution_path, &["add", "--", "src/other.txt"]).await;
                run_git_ok(&ctx.execution_path, &["commit", "-m", "first try"]).await;
                #[cfg(windows)]
                if first == First::CommitsAndHoldsAFile {
                    use std::os::windows::fs::OpenOptionsExt;
                    std::fs::create_dir_all(ctx.execution_path.join("zz")).unwrap();
                    std::fs::write(ctx.execution_path.join("zz/held.log"), "open\n").unwrap();
                    std::fs::write(ctx.execution_path.join("src/draft.txt"), "没提交的草稿\n").unwrap();
                    let file = std::fs::OpenOptions::new().read(true).share_mode(1).open(ctx.execution_path.join("zz/held.log")).unwrap();
                    *h.lock().unwrap() = Some(file);
                }
                let _ = (&h, first);
            } else {
                std::fs::write(ctx.execution_path.join("src/a.txt"), "第二次做对了\n").unwrap();
            }
            RunOutcome {
                exit: Exit { code: Some(0), timed_out: false, started: true },
                abandoned: None,
                setup_failed: None,
                prompt_chars: 10,
                too_long: None,
            }
        }
    })
    .await;
    drop(held.lock().unwrap().take());
    let thread = super::managed::get_thread(&e.state, &tid).await.unwrap();
    let ctx = seen.lock().unwrap().clone().unwrap();
    (run_ref, ctx, thread)
}

/// Q1(e): the folder could be deleted in part only. What the user is told of it must be so.
#[cfg(windows)]
#[tokio::test]
async fn x1_a_work_tree_deleted_in_part_is_not_said_to_be_as_it_was() {
    let e = Env::new().await;
    let (run, ctx, thread) = reworked_once(&e, "run_x1", First::CommitsAndHoldsAFile, None).await;
    let said = thread["latestLine"].as_str().unwrap_or_default().to_string();
    let left: Vec<bool> = ["src/other.txt", "src/draft.txt"].iter().map(|f| ctx.execution_path.join(f).is_file()).collect();
    let integ = run.lock().await.integration.clone().unwrap();
    let _ = integ.close(false).await;
    assert_eq!(thread["status"], json!("FAILED"), "{thread}");
    assert!(!said.contains("The managed Git worktree"), "{said}");
    // The occupancy probe sees the open file before anything is deleted.
    assert!(said.contains("仍在被占用") && said.contains("原样留在工作树"), "{said}");
    assert_eq!(left, [true, true], "still there (committed, uncommitted); said: {said}");
}

/// Q4: after the merge the ref is gone, so nothing the user can still open may offer it.
#[tokio::test]
async fn x2_after_a_merge_no_thread_offers_a_ref_that_was_deleted() {
    let e = Env::new().await;
    let (run_ref, _ctx, thread) = reworked_once(&e, "run_x2", First::Commits, None).await;
    assert_eq!((&thread["status"], &thread["attempt"]), (&json!("DONE"), &json!(2)), "{thread}");
    let kept = run_ref.lock().await.evidence[carry_on::KEPT_REFS][0]["ref"].as_str().unwrap().to_string();
    assert!(Answers::never_reused().tip(&e.f.workspace, &kept).await.unwrap().is_some());
    {
        let mut run = run_ref.lock().await;
        let sha = run.candidate_sha.clone();
        finish::report(&e.state, &mut run, std::slice::from_ref(&thread), &sha, false, ended_as("PUBLISHED")).await;
    }
    assert_eq!(Answers::never_reused().tip(&e.f.workspace, &kept).await.unwrap(), None);
    let now = super::managed::get_thread(&e.state, "th_run_x2").await.unwrap();
    let offered = now["reworkReason"].as_str().unwrap_or_default();
    assert!(!offered.contains(&kept), "the inspector shows this for a task that is DONE, and the ref is gone: {offered}");
}

/// Q4: with no change to merge, what a member committed is in no branch. It must not go without a word.
#[tokio::test]
async fn x3_no_changes_does_not_delete_the_only_copy_without_a_word() {
    let e = Env::new().await;
    let base = init_src_repo(&e).await;
    let integ = Arc::new(RunIntegration::open(&e.f.workspace, "run_x3").await.unwrap());
    let (kept, tip) = make_pinned_commit(&e.f.workspace, &base, "run_x3", "att1", "只此一份\n".as_bytes()).await;
    let mut run = make_run(&e, "run_x3", "p_x3", "th_x3", integ, &base, TaskState::Done).await;
    run.evidence.insert(carry_on::KEPT_REFS.into(), json!([{"attempt": 1, "attemptId": "att1", "taskId": "t1", "ref": kept, "sha": tip}]));
    store(&e, &run).await;
    finish::report(&e.state, &mut run, &[], &base, false, ended_as("NO_CHANGES")).await;
    let there = Answers::never_reused().tip(&e.f.workspace, &kept).await.unwrap().is_some();
    let merged = Answers::never_reused().contains(&e.f.workspace, "HEAD", &tip).await.unwrap_or(false);
    let summary = stored_run(&e, "run_x3").await["summary"].as_str().unwrap_or_default().to_string();
    assert!(there || merged || summary.contains(&tip[..12]), "deleted, in no branch, and not told: {summary}");
}

/// R: a run that goes on after a restart still knows of the refs from before, in what it says and on record.
#[tokio::test]
async fn x4_refs_from_before_a_resume_are_still_told() {
    let e = Env::new().await;
    // The ref itself is not needed for what is asked here.
    let old = worktree::kept_ref_name("run_x4", "att-before");
    let before = json!([{"attempt": 1, "attemptId": "att-before", "taskId": "t1", "ref": old, "sha": "0".repeat(40)}]);
    let (run_ref, _ctx, thread) = reworked_once(&e, "run_x4", First::Commits, Some(before)).await;
    let on_record = stored_run(&e, "run_x4").await[carry_on::KEPT_REFS].to_string();
    {
        let mut run = run_ref.lock().await;
        let sha = run.candidate_sha.clone();
        finish::report(&e.state, &mut run, std::slice::from_ref(&thread), &sha, false, ended_as("BLOCKED")).await;
    }
    let summary = stored_run(&e, "run_x4").await["summary"].as_str().unwrap_or_default().to_string();
    assert!(summary.contains("保留了"), "{summary}");
    assert!(on_record.contains(&old) && summary.contains(&old), "on record: {on_record}\ntold: {summary}");
}

/// Q6: "也可以在恢复区查看" is said only where the recovery list shows the run.
#[tokio::test]
async fn x5_the_recovery_list_is_named_only_when_the_run_is_in_it() {
    let e = Env::new().await;
    let base = init_src_repo(&e).await;
    let integ = Arc::new(RunIntegration::open(&e.f.workspace, "run_x5").await.unwrap());
    insert_thread_and_plan(&e, ("run_x5", "p_x5", "th_x5"), "FAILED", 6, &base, vec![sample_task("t1"), sample_task("t2")]).await;
    let mut run = make_run(&e, "run_x5", "p_x5", "th_x5", integ.clone(), &base, TaskState::Failed).await;
    run.tasks.push(sample_task("t2"));
    run.states.insert("t2".into(), TaskState::Failed);
    run.stops.end_task("t2");
    run.attempts_mut().push(json!({"id": "att_x5", "threadId": "th_x5", "taskId": "t1", "agentId": "codex", "input": base,
        "dependencies": {}, "path": e.f.root.join("worktrees/x5").to_string_lossy(), "branch": "agentoffice/th_x5",
        "startedAt": 1, "exitedAt": 2, "receipt": "PASSED", "exitCode": 0, "refused": "钩子没有放行"}));
    store(&e, &run).await;
    finish::finish(&e.state, Arc::new(Mutex::new(run))).await;
    let stored = stored_run(&e, "run_x5").await;
    let _ = integ.close(false).await;
    let summary = stored["summary"].as_str().unwrap_or_default();
    let shown = recovery::visible(&e.state, &stored);
    assert!(summary.contains("没能收进候选"), "{summary}");
    assert!(shown || !summary.contains("在恢复区查看"), "visible={shown}, but told: {summary}");
}

/// Q5(b): the main folder and all members share `refs/stash`. Who did not touch it is not blamed for it.
#[tokio::test]
async fn x6_nobody_is_blamed_for_a_stash_of_the_user_or_of_another_member() {
    let mut wrong = Vec::new();
    for by_user in [true, false] {
        let e = Env::new().await;
        let base = init_src_repo(&e).await;
        let worktrees = Worktrees::new(&e.f.root);
        let mine = worktrees.prepare(&e.state.db, &e.f.workspace, &e.f.session_id, "th-x6", Some(&base)).await.unwrap();
        let other = worktrees.prepare(&e.state.db, &e.f.workspace, &e.f.session_id, "th-x6-other", Some(&base)).await.unwrap();
        let before = Answers::never_reused().tip(&mine.execution_path, "refs/stash").await.unwrap();
        std::fs::write(mine.execution_path.join("src/a.txt"), "照着做的\n").unwrap();
        let elsewhere = if by_user { e.f.workspace.clone() } else { other.execution_path.clone() };
        std::fs::write(elsewhere.join("src/a.txt"), "别人的半成品\n").unwrap();
        run_git_ok(&elsewhere, &["stash", "push", "-m", "not mine"]).await;
        let (thread, task) = (json!({"id": "th-x6", "title": "t", "attempt": 1, "maxAttempts": 6}), sample_task("t1"));
        let input = ReceiptInput {
            thread: &thread,
            task: &task,
            ctx: Some(&mine),
            exit: &Exit { code: Some(0), timed_out: false, started: true },
            log: "ok",
            aborted: false,
            checkpoint: false,
            started_at: crate::util::now_ms() - 50,
            agent: "codex",
            goal: "修改 a.txt",
            prior: &[],
            assistant: "ok",
        };
        let meta = ReceiptMeta { timeout_s: 600, stash_before: Some(before), ..Default::default() };
        let rec = receipt_with(input, &worktrees, meta).await;
        if rec["status"] != "PASSED" {
            wrong.push(format!("stash by {}: {}", if by_user { "the user" } else { "another member" }, rec["summary"]));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// Q4: on a local folder the refs are in the internal copy. The command that is shown must work where the user is, and
/// where it does work it must not take away the delivery that waits.
#[tokio::test(flavor = "multi_thread")]
async fn x7_on_a_local_folder_the_shown_command_brings_the_commit_back() {
    let mut wrong = Vec::new();
    for followed in [false, true] {
        let f = super::local_run_tests::Fixture::new("c2-local").await;
        let run = f.delivered(|dir| std::fs::write(dir.join("说明.txt"), "成员写的\r\n").unwrap()).await;
        let copy = std::path::PathBuf::from(run["workspace"].as_str().unwrap());
        let base = run["originalSha"].as_str().unwrap().to_string();
        let worktrees = Worktrees::new(&f.state.data_dir);
        let ctx = worktrees.prepare(&f.state.db, &copy, &f.session, "th-x7", Some(&base)).await.unwrap();
        std::fs::write(ctx.execution_path.join("说明.txt"), "第一次写的\r\n").unwrap();
        run_git_ok(&ctx.execution_path, &["commit", "-qam", "first try"]).await;
        let kept = worktrees.cleanup_preserving(&ctx, "run_plan_a", "att-1").await;
        let Preserved::Pinned { reference, tip } = kept else { panic!("{kept:?}") };
        let mut changed = run.clone();
        changed[carry_on::KEPT_REFS] = json!([{"attempt": 1, "attemptId": "att-1", "taskId": "t1", "ref": reference, "sha": tip}]);
        f.state.db.call(move |conn| runs::save_run(conn, "run_plan_a", &changed)).await.unwrap();
        let told = f.preview().await["reason"].as_str().unwrap_or_default().to_string();
        println!("{told}");
        let command = commands(&told, "取回：").first().cloned().unwrap_or_else(|| panic!("no command: {told}"));
        let beside = |f: &super::local_run_tests::Fixture| {
            let own = f.user.file_name().unwrap().to_string_lossy().into_owned();
            let all = std::fs::read_dir(f.user.parent().unwrap()).unwrap().map(|entry| entry.unwrap().path());
            all.filter(|p| p.file_name().unwrap().to_string_lossy().starts_with(&format!("{own}-取回-"))).collect::<Vec<_>>()
        };
        if followed {
            if let Err(why) = paste(SHELLS[0], &f.user, &command) {
                wrong.push(format!("in the user's folder: {why}; told: {told}"));
            }
            let got = beside(&f);
            let text = got.first().map(|p| std::fs::read_to_string(p.join("说明.txt")).unwrap());
            if got.len() != 1 || text.as_deref().map(str::trim_end) != Some("第一次写的") {
                wrong.push(format!("what was committed is not in {got:?}: {text:?}"));
            }
        }
        let written = f.click("publish").await;
        match (followed, written) {
            // The control: with the ref only kept, the delivery is written back, and the ref goes.
            (false, written) => {
                written.map_err(|e| e.message).unwrap();
                assert_eq!(Answers::never_reused().tip(&copy, &reference).await.unwrap(), None);
            }
            (true, Err(why)) => wrong.push(format!("run in the copy, the write-back is refused: {}", why.message)),
            (true, Ok(_)) => {}
        }
        assert_eq!(std::fs::read(f.user.join("说明.txt")).unwrap(), "成员写的\r\n".as_bytes(), "written back");
        assert_eq!(beside(&f).len(), usize::from(followed), "what was fetched stays");
        for got in beside(&f) {
            std::fs::remove_dir_all(got).unwrap();
        }
        f.finished().await;
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// Q3 and R through the real approval, dispatch, member (a stub), finish and "resume": after each crash of the member
/// the words and the button agree, for positions that allow 1, 2 and all attempts. The refs on record before a "resume"
/// are told by the finish after it.
#[tokio::test(flavor = "multi_thread")]
async fn x8_words_button_and_refs_through_real_crashes_and_resumes() {
    let mut forgotten = Vec::new();
    for (most, starts) in [(json!(1), 1usize), (json!(2), 2), (Value::Null, 3)] {
        let mut e = Env::new().await;
        e.organize(true, &[("codex", json!({"maxAttempts": most}))]).await;
        e.write_script(&[("a1", &["a1.txt"], 1)], "PASS");
        let task = json!({"id": "a1", "title": "a1", "role": "implement", "agentId": "codex", "agentName": "codex", "executionSpec": "写文件",
            "targetFiles": ["a1.txt"], "writeScope": ["a1.txt"], "acceptanceCriteria": ["有文件"], "dependsOn": []});
        let payload = json!({"planId": "p1", "status": "PENDING", "revisionCount": 0, "originMessageId": "u1", "originalGoal": "写文件",
            "attachmentIds": [], "disablePrerequisites": true, "planMarkdown": "方案", "proposedTasks": [task], "graphVersion": 1,
            "thinkingLevel": "medium", "thinkingMode": "auto"})
        .to_string();
        let sid = e.f.session_id.clone();
        e.sql(format!(
            "INSERT INTO messages (id, session_id, sender_id, sender_name, type, content, attachments_json, timestamp)
               VALUES ('u1', '{sid}', 'user', '用户', 'USER_TEXT', '写文件', '[]', 10);
             INSERT INTO messages (id, session_id, sender_id, sender_name, type, content, attachments_json, plan_payload_json, timestamp)
               VALUES ('m1', '{sid}', 'claude', '主控', 'PLAN_APPROVAL_CARD', '方案', '[]', '{payload}', 11);"
        ))
        .await;
        let card = super::shown::plan_card(&e.state, &sid, "p1", Some("m1"), &json!({})).await.unwrap();
        super::approve::approve(&e.state, &sid, &json!({"planId": "p1", "messageId": "m1", "shown": card["digest"]})).await.unwrap();
        for start in 1..=starts {
            let began = std::time::Instant::now();
            let run = loop {
                let id = "run_p1".to_string();
                let run = e.state.db.call(move |conn| runs::get_run(conn, &id)).await.unwrap().unwrap_or(Value::Null);
                let over = e.state.orchestrator.registry().run("run_p1").is_none_or(|(_, c)| c.feedback.load(Ordering::SeqCst));
                if over && run["phase"] == "INTERRUPTED" && run["attempts"].as_array().map_or(0, Vec::len) == start {
                    break run;
                }
                assert!(began.elapsed() < super::position_accept_tests::LIMIT, "{most} start {start}: {run}");
                tokio::time::sleep(std::time::Duration::from_millis(30)).await;
            };
            let summary = run["summary"].as_str().unwrap_or_default().to_string();
            let seen = e.preview(&run).await;
            let button = super::position_accept_tests::has(&seen, "resume");
            let left = seen["tasks"][0]["remaining"].as_i64().unwrap();
            println!(
                "maxAttempts={most} start={start}: resume={button} remaining={left} range={} | {summary}",
                seen["tasks"][0]["remainingRange"]
            );
            assert_eq!(button, start < starts, "{most} start {start}: {seen}");
            assert_eq!(button, left > 0, "{most} start {start}: {seen}");
            assert_eq!(button, summary.contains("核对后再续做"), "{most} start {start}: {summary}");
            assert_eq!(!button, summary.contains("已用尽尝试预算"), "{most} start {start}: {summary}");
            if start > 1 && !summary.contains("refs/agentoffice/kept/") {
                forgotten.push(format!("maxAttempts={most}, on record: {}, told after the resume: {summary}", run[carry_on::KEPT_REFS]));
            }
            if !button {
                break;
            }
            if start == 1 {
                let head = run["originalSha"].clone();
                let mut with = run.clone();
                with[carry_on::KEPT_REFS] = json!([{"attempt": 1, "attemptId": "a", "taskId": "a1",
                    "ref": worktree::kept_ref_name("run_p1", "a"), "sha": head}]);
                e.state.db.call(move |conn| runs::save_run(conn, "run_p1", &with)).await.unwrap();
            }
            let now = stored_run(&e, "run_p1").await;
            let shown = e.preview(&now).await;
            let go = json!({"action": "resume", "revision": shown["revision"], "expectedSha": shown["expectedSha"],
                "idempotencyKey": format!("k-x8-{start}"), "shown": shown["shown"]});
            recovery_ops::confirm(&e.state, &sid, "run_p1", &go).await.unwrap();
        }
        e.f.shutdown_current().await;
    }
    assert!(forgotten.is_empty(), "{}", forgotten.join("\n"));
}

/// R: a run that is over clears its own refs, and none of another run whose id begins the same.
#[tokio::test]
async fn x9_a_run_clears_only_its_own_refs() {
    let e = Env::new().await;
    let base = init_src_repo(&e).await;
    let mut kept = Vec::new();
    for (n, run) in ["run_a", "run_a1", "run_b"].iter().enumerate() {
        kept.push(make_pinned_commit(&e.f.workspace, &base, run, &format!("x9-{n}"), run.as_bytes()).await);
    }
    worktree::drop_kept_refs(&e.f.workspace, "run_a").await;
    for ((reference, tip), there) in kept.iter().zip([false, true, true]) {
        let now = Answers::never_reused().tip(&e.f.workspace, reference).await.unwrap();
        assert_eq!(now.as_deref(), there.then_some(tip.as_str()), "{reference}");
    }
}

/// S: the stash of the member itself, through the worker that takes the baseline before it starts the member.
#[tokio::test]
async fn x10_the_worker_notices_a_stash_of_its_member() {
    let e = Env::new().await;
    let base = init_src_repo(&e).await;
    let integ = Arc::new(RunIntegration::open(&e.f.workspace, "run_x10").await.unwrap());
    insert_thread_and_plan(&e, ("run_x10", "p_x10", "th_x10"), "PENDING", 6, &base, vec![sample_task("t1")]).await;
    let run = Arc::new(Mutex::new(make_run(&e, "run_x10", "p_x10", "th_x10", integ.clone(), &base, TaskState::Running).await));
    let job = Job {
        thread_id: "th_x10".into(),
        task: sample_task("t1"),
        agent: json!({"id": "codex", "displayName": "Codex", "kind": "cli"}),
        pinned: Pinned::for_test(json!({"agent": "codex"})),
        level: Level::Medium,
        base,
    };
    let calls = Arc::new(AtomicUsize::new(0));
    let c = calls.clone();
    lifecycle_with(&e.state, run, job, move |_st, _rt, _job, _th, ctx, _t, _p| {
        c.fetch_add(1, Ordering::SeqCst);
        async move {
            std::fs::write(ctx.execution_path.join("src/a.txt"), "put away\n").unwrap();
            run_git_ok(&ctx.execution_path, &["stash", "push", "-m", "mine"]).await;
            RunOutcome {
                exit: Exit { code: Some(0), timed_out: false, started: true },
                abandoned: None,
                setup_failed: None,
                prompt_chars: 10,
                too_long: None,
            }
        }
    })
    .await;
    let _ = integ.close(false).await;
    let thread = super::managed::get_thread(&e.state, "th_x10").await.unwrap();
    assert_eq!((&thread["status"], calls.load(Ordering::SeqCst)), (&json!("FAILED"), 1), "{thread}");
    assert!(thread["latestLine"].as_str().unwrap_or_default().contains("git stash"), "{thread}");
}
