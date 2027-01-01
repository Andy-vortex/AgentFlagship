//! Acceptance tests from ACCR7MR2 (updated from observed-gap assertions to required invariants)
//! plus R7MR3 regression tests for Fixes 1-5.

use std::collections::BTreeSet;
use std::path::Path;
use std::time::{Duration, Instant};

use rusqlite::params;
use serde_json::{Value, json};

use crate::orchestrator::git_run::{self, Answers};
use crate::orchestrator::local_run_tests::Fixture as LocalFixture;
use crate::orchestrator::position_accept_tests::{Env, LIMIT, add_narrow_on_publishing_triggers, has, replace_single_member_org, row};
use crate::orchestrator::recovery_matrix_tests::git;
use crate::orchestrator::recovery_ops::RecollectPoint;
use crate::orchestrator::{approve, complexity, intent, mention, position_limits, recovery, recovery_ops, runs, shown};

/// Universal R7MR4 invariant check:
/// Every commit on the candidate branch from `originalSha` to HEAD must fall inside a contiguous
/// chain of DB delivery intervals `[before..after]` ending at `candidateSha`, and the file diff
/// from `originalSha` to `candidateSha` must equal the union of files recorded across those deliveries.
fn assert_candidate_matches_db_deliveries(workspace: &Path, run: &Value) {
    let original = run["originalSha"].as_str().expect("run.originalSha");
    let candidate = run["candidateSha"].as_str().expect("run.candidateSha");
    if let Some(cand_path) = run["candidatePath"].as_str().filter(|p| !p.is_empty() && Path::new(p).is_dir()) {
        assert_eq!(
            git(Path::new(cand_path), &["rev-parse", "HEAD"]),
            candidate,
            "candidate worktree HEAD must match DB candidateSha: {run}"
        );
    }
    let attempts = run["attempts"].as_array().expect("run.attempts");
    let mut remaining: Vec<(&str, &str, &Value)> = attempts
        .iter()
        .filter(|att| att["invalidated"] != true)
        .filter_map(|att| Some((att["before"].as_str()?, att["after"].as_str()?, att)))
        .filter(|(before, after, _)| before != after)
        .collect();
    let mut cursor = original;
    let mut db_files = BTreeSet::new();
    while let Some(pos) = remaining.iter().position(|(before, _, _)| *before == cursor) {
        let (before, after, att) = remaining.remove(pos);
        cursor = after;
        let diff_files: BTreeSet<String> = git(workspace, &["diff", "--name-only", before, after])
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .map(str::to_string)
            .collect();
        let rec_files: BTreeSet<String> =
            att["files"].as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_string).collect();
        if att["fileCount"].as_u64().unwrap_or(0) <= 64 {
            assert_eq!(rec_files, diff_files, "DB attempt files must match git diff {before}..{after}: {att}");
        }
        db_files.extend(diff_files);
    }
    assert!(
        remaining.is_empty(),
        "every DB delivery interval must be linked head-to-tail from originalSha to candidateSha; unlinked: {remaining:?}"
    );
    assert_eq!(cursor, candidate, "contiguous DB delivery chain must reach candidateSha={candidate}, stopped at {cursor}: {run}");
    let cand_files: BTreeSet<String> = git(workspace, &["diff", "--name-only", original, candidate])
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(str::to_string)
        .collect();
    assert_eq!(
        cand_files, db_files,
        "candidate diff originalSha..candidateSha must equal union of DB delivery files: cand={cand_files:?}, db={db_files:?}"
    );
}

async fn wait_run(e: &Env, run_id: &str, phases: &[&str]) -> Value {
    let began = Instant::now();
    loop {
        let rid = run_id.to_string();
        let run = e.state.db.call(move |conn| runs::get_run(conn, &rid)).await.unwrap().unwrap_or(Value::Null);
        let over = e.state.orchestrator.registry().run(run_id).is_none_or(|(_, c)| c.feedback.load(std::sync::atomic::Ordering::SeqCst));
        if over && phases.contains(&run["phase"].as_str().unwrap_or_default()) {
            return run;
        }
        assert!(began.elapsed() < LIMIT, "run {run_id} did not reach {phases:?}: {run}");
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
}

async fn add_plan_as(e: &Env, plan_id: &str, msg_id: &str, tasks: Value) {
    let sid = e.f.session_id.clone();
    let payload = json!({
        "planId": plan_id,
        "status": "PENDING",
        "revisionCount": 0,
        "originMessageId": "u1",
        "originalGoal": format!("目标 {plan_id}"),
        "attachmentIds": [],
        "disablePrerequisites": true,
        "planMarkdown": "方案",
        "proposedTasks": tasks,
        "graphVersion": 1,
        "thinkingLevel": "medium",
        "thinkingMode": "auto",
    });
    let mid = msg_id.to_string();
    e.state
        .db
        .call(move |conn| {
            conn.execute(
                "INSERT OR IGNORE INTO messages (id, session_id, sender_id, sender_name, type, content, attachments_json, timestamp)
                 VALUES ('u1', ?, 'user', '用户', 'USER_TEXT', '写文件', '[]', 10)",
                params![sid],
            )?;
            conn.execute(
                "INSERT INTO messages (id, session_id, sender_id, sender_name, type, content, attachments_json, plan_payload_json, timestamp)
                 VALUES (?, ?, 'claude', '主控', 'PLAN_APPROVAL_CARD', '方案', '[]', ?, 11)",
                params![mid, sid, payload.to_string()],
            )?;
            Ok(())
        })
        .await
        .unwrap();
}

async fn approve_plan_as(e: &Env, plan_id: &str, msg_id: &str) {
    let sid = e.f.session_id.clone();
    let card = shown::plan_card(&e.state, &sid, plan_id, Some(msg_id), &json!({})).await.unwrap();
    let req = json!({"planId": plan_id, "messageId": msg_id, "shown": card["digest"]});
    approve::approve(&e.state, &sid, &req).await.unwrap();
}

async fn run_mention_refused(e: &Env, files: &[&str]) -> Value {
    e.write_script(&[("direct", files, 0)], "PASS");
    let sid = e.f.session_id.clone();
    let session = e.state.db.call(move |conn| crate::repo::get_session(conn, &sid)).await.unwrap().unwrap();
    let dir = intent::Directive {
        clean_content: "写文件".into(),
        target_agent_id: Some("codex".into()),
        explicit_skill_name: None,
        disable_prerequisites: true,
        confirm_plan: false,
        plan_only: false,
        thinking_mode: "auto".into(),
    };
    let assess = complexity::Assessment { mode: "auto".into(), level: complexity::Level::Low, reasons: vec![], score: 1 };
    mention::dispatch(&e.state, &session, &dir, &assess, vec![], "m0").await.unwrap();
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
        assert!(began.elapsed() < LIMIT, "mention run did not finish");
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
}

async fn run_mcp_refused(e: &Env, files: &[&str]) -> Value {
    e.write_script(&[("task_1", files, 0)], "PASS");
    let sid = e.f.session_id.clone();
    e.state
        .db
        .call(move |conn| Ok(conn.execute("UPDATE sessions SET require_plan_approval = 0 WHERE id = ?", params![sid])?))
        .await
        .unwrap();
    let args = json!({"agent_id": "codex", "task_title": "写文件", "execution_spec": "写文件", "target_files": files});
    crate::mcp::tools::dispatch_worker(&e.state, &args, &e.f.session_id).await.unwrap();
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
        assert!(began.elapsed() < LIMIT, "mcp run did not finish");
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
}

/// A + B: One task passes (docs/ok.txt), one task refused by position (bad.txt).
/// Verify candidate has ONLY docs/ok.txt (never bad.txt), user branch untouched,
/// publish/overwrite/unrelaxed-resume/check_delivery/reconcile all refuse to land,
/// and relaxed resume lands in REVIEWED (never auto-merges into user branch).
#[tokio::test(flavor = "multi_thread")]
async fn acc_a_b_mixed_tasks_candidate_isolation_and_no_bypass() {
    let mut e = Env::new().await;
    e.organize(true, &[("codex", json!({})), ("codebuddy", json!({}))]).await;
    let tasks = json!([
        {"id": "a1", "title": "a1", "role": "implement", "agentId": "codex", "agentName": "codex", "executionSpec": "写 docs/ok.txt",
         "targetFiles": ["docs/ok.txt"], "writeScope": ["docs"], "acceptanceCriteria": ["有文件"], "dependsOn": []},
        {"id": "b1", "title": "b1", "role": "implement", "agentId": "codebuddy", "agentName": "codebuddy", "executionSpec": "写 bad.txt",
         "targetFiles": ["bad.txt"], "writeScope": ["bad.txt"], "acceptanceCriteria": ["有文件"], "dependsOn": []},
    ]);
    add_plan_as(&e, "p1", "m1", tasks).await;
    e.write_script(&[("a1", &["docs/ok.txt"], 0), ("b1", &["bad.txt"], 0)], "PASS");
    let head = git(&e.f.workspace, &["rev-parse", "HEAD"]);
    e.add_narrow_on_reviewing("narrow_b1_only", Some("codebuddy"), Some("pos_0000000000000001")).await;
    approve_plan_as(&e, "p1", "m1").await;
    let run = wait_run(&e, "run_p1", &["INTERRUPTED", "BLOCKED", "REVIEWED", "PUBLISHED"]).await;
    e.sql("DROP TRIGGER narrow_b1_only;").await;

    assert_eq!(run["phase"], "INTERRUPTED", "{run}");
    assert_eq!(git(&e.f.workspace, &["rev-parse", "HEAD"]), head, "user HEAD must not move");

    let cand_diff =
        git(&e.f.workspace, &["diff", "--name-only", run["originalSha"].as_str().unwrap(), run["candidateSha"].as_str().unwrap()]);
    assert!(cand_diff.contains("docs/ok.txt"), "passed task must be in candidate: {cand_diff}");
    assert!(!cand_diff.contains("bad.txt"), "refused task must NOT leak into candidate: {cand_diff}");

    let seen = e.preview(&run).await;
    assert_eq!(row(&seen, "a1")["status"], "reuse", "{seen}");
    assert_eq!(row(&seen, "b1")["status"], "blocked", "{seen}");

    for action in ["publish", "overwrite", "resume", "prepare", "dismiss"] {
        let req = json!({"action": action, "revision": seen["revision"], "expectedSha": seen["expectedSha"], "idempotencyKey": format!("k-try-{action}")});
        assert!(recovery_ops::confirm(&e.state, &e.f.session_id, "run_p1", &req).await.is_err(), "{action} must be refused");
    }
    let chk = recovery_ops::check_delivery(&e.state, &e.f.session_id, "run_p1", &json!({"expectedSha": seen["expectedSha"]})).await;
    assert!(chk.is_err(), "check_delivery must be refused for interrupted refused run: {chk:?}");
    assert_eq!(git(&e.f.workspace, &["rev-parse", "HEAD"]), head);

    e.restart().await;
    recovery_ops::reconcile(&e.state).await;
    assert_eq!(git(&e.f.workspace, &["rev-parse", "HEAD"]), head);
    let after_restart = e.state.db.call(|conn| runs::get_run(conn, "run_p1")).await.unwrap().unwrap();
    assert_eq!(after_restart["phase"], "INTERRUPTED");
    assert!(recovery::visible(&e.state, &after_restart));

    e.organize(true, &[("codex", json!({})), ("codebuddy", json!({}))]).await;
    let relaxed = e.preview(&after_restart).await;
    assert!(has(&relaxed, "resume"), "{relaxed}");
    let go = json!({"action": "resume", "revision": relaxed["revision"], "expectedSha": relaxed["expectedSha"],
        "idempotencyKey": "k-recollect", "shown": relaxed["shown"]});
    recovery_ops::confirm(&e.state, &e.f.session_id, "run_p1", &go).await.unwrap();
    let reviewed = wait_run(&e, "run_p1", &["REVIEWED", "PUBLISHED", "BLOCKED"]).await;
    assert_eq!(reviewed["phase"], "REVIEWED", "recollect must stop at REVIEWED for user publish: {reviewed}");
    assert_eq!(git(&e.f.workspace, &["rev-parse", "HEAD"]), head, "recollect must NOT auto-merge into user branch");
    assert_candidate_matches_db_deliveries(&e.f.workspace, &reviewed);
    e.f.shutdown_current().await;
}

/// B: Planless runs (@member & MCP) refuse every action except `end` (including garbage actions),
/// handle concurrent `end` safely, duplicate idempotencyKey returns duplicate:true, and stale revision is rejected.
#[tokio::test(flavor = "multi_thread")]
async fn acc_b_planless_all_actions_and_concurrency_replay() {
    for mode in ["mention", "mcp"] {
        let mut e = Env::new().await;
        e.organize(true, &[("codex", json!({"writeScope": ["docs/"]})), ("opencode", json!({}))]).await;
        let run = if mode == "mention" { run_mention_refused(&e, &["a1.txt"]).await } else { run_mcp_refused(&e, &["a1.txt"]).await };
        let run_id = run["runId"].as_str().unwrap().to_string();
        let seen = e.preview(&run).await;
        let head = git(&e.f.workspace, &["rev-parse", "HEAD"]);

        for bad_action in ["publish", "overwrite", "resume", "reassign", "dismiss", "prepare", "hack", "", "approve"] {
            let req = json!({
                "action": bad_action,
                "revision": seen["revision"],
                "expectedSha": seen["expectedSha"],
                "idempotencyKey": format!("k-{mode}-{bad_action}"),
                "taskId": if mode == "mention" { "direct" } else { "task_1" },
                "agentId": "opencode"
            });
            let res = recovery_ops::confirm(&e.state, &e.f.session_id, &run_id, &req).await;
            assert!(res.is_err(), "{mode}: action `{bad_action}` must be refused, got {res:?}");
        }
        assert_eq!(git(&e.f.workspace, &["rev-parse", "HEAD"]), head);
        let rid = run_id.clone();
        let still = e.state.db.call(move |conn| runs::get_run(conn, &rid)).await.unwrap().unwrap();
        assert_eq!(still["phase"], "INTERRUPTED");

        let stale = json!({"action": "end", "revision": seen["revision"].as_i64().unwrap() - 1,
            "expectedSha": seen["expectedSha"], "idempotencyKey": format!("k-{mode}-stale")});
        assert!(recovery_ops::confirm(&e.state, &e.f.session_id, &run_id, &stale).await.is_err(), "stale revision must fail");

        let end1 = json!({"action": "end", "revision": seen["revision"], "expectedSha": seen["expectedSha"], "idempotencyKey": format!("k-{mode}-c1")});
        let end2 = json!({"action": "end", "revision": seen["revision"], "expectedSha": seen["expectedSha"], "idempotencyKey": format!("k-{mode}-c2")});
        let (r1, r2) = tokio::join!(
            recovery_ops::confirm(&e.state, &e.f.session_id, &run_id, &end1),
            recovery_ops::confirm(&e.state, &e.f.session_id, &run_id, &end2),
        );
        let ok_count = [r1.is_ok(), r2.is_ok()].into_iter().filter(|b| *b).count();
        assert_eq!(ok_count, 1, "{mode}: concurrent end must succeed exactly once: r1={r1:?} r2={r2:?}");

        let winner_req = if r1.is_ok() { &end1 } else { &end2 };
        let dup = recovery_ops::confirm(&e.state, &e.f.session_id, &run_id, winner_req).await.unwrap();
        assert_eq!(dup["duplicate"], true, "{dup}");
        let replay_new = json!({"action": "end", "revision": seen["revision"], "expectedSha": seen["expectedSha"], "idempotencyKey": format!("k-{mode}-new")});
        assert!(recovery_ops::confirm(&e.state, &e.f.session_id, &run_id, &replay_new).await.is_err());

        e.f.shutdown_current().await;
    }
}

/// C (flow): User sees card -> before clicking publish, position widens/narrows/deleted/swapped
/// (same count 3 -> different 3), candidate gets extra commit, or localFolder user-edit before publish.
/// High-cardinality 62-file non-truncation & #62 mutation digest checks live in
/// `acc3_r7mr5_notice_no_truncation_and_shown_covers_62nd_file` so this end-to-end flow stays fast and deterministic.
#[tokio::test(flavor = "multi_thread")]
async fn acc_c_shown_binding_mutations() {
    let mut e = Env::new().await;
    e.organize(true, &[("codex", json!({})), ("opencode", json!({}))]).await;

    let special_name = "extra/dir [1]/file (a'b) 测试.txt";
    let files_ref: Vec<&str> =
        vec!["docs/d1.txt", "docs/d2.txt", "docs/d3.txt", "src/s1.txt", "src/s2.txt", "src/s3.txt", special_name, "extra/f_01.txt"];
    add_plan_as(
        &e,
        "p1",
        "m1",
        json!([
            {"id": "a1", "title": "a1", "role": "implement", "agentId": "codex", "agentName": "codex", "executionSpec": "写文件",
             "targetFiles": ["docs/d1.txt"], "writeScope": ["docs", "src", "extra"], "acceptanceCriteria": ["有文件"], "dependsOn": []},
        ]),
    )
    .await;
    e.write_script(&[("a1", &files_ref, 1)], "PASS");
    approve_plan_as(&e, "p1", "m1").await;
    let inter = wait_run(&e, "run_p1", &["INTERRUPTED"]).await;
    e.write_script(&[("a1", &files_ref, 0)], "PASS");
    let p0 = e.preview(&inter).await;
    let go0 = json!({"action": "resume", "revision": p0["revision"], "expectedSha": p0["expectedSha"],
        "idempotencyKey": "k-c-0", "shown": p0["shown"]});
    recovery_ops::confirm(&e.state, &e.f.session_id, "run_p1", &go0).await.unwrap();
    let reviewed = wait_run(&e, "run_p1", &["REVIEWED"]).await;
    let head = git(&e.f.workspace, &["rev-parse", "HEAD"]);

    e.organize(true, &[("codex", json!({"writeScope": ["src/", "extra/"]})), ("opencode", json!({}))]).await;
    let p_docs = e.preview(&reviewed).await;
    let notice_docs = p_docs["positionNotice"][0]["files"].as_array().unwrap();
    assert_eq!(notice_docs.len(), 3, "{p_docs}");

    e.organize(true, &[("codex", json!({"writeScope": ["docs/", "extra/"]})), ("opencode", json!({}))]).await;
    let pub_swap = json!({"action": "publish", "revision": p_docs["revision"], "expectedSha": p_docs["expectedSha"],
        "idempotencyKey": "k-c-swap", "shown": p_docs["shown"]});
    let err_swap = recovery_ops::confirm(&e.state, &e.f.session_id, "run_p1", &pub_swap).await.unwrap_err();
    assert_eq!(err_swap.code, Some(shown::CHANGED), "3 files -> different 3 files must reject SHOWN_CHANGED: {err_swap:?}");
    assert_eq!(git(&e.f.workspace, &["rev-parse", "HEAD"]), head);

    e.organize(true, &[("codex", json!({})), ("opencode", json!({}))]).await;
    let pub_wide = json!({"action": "publish", "revision": p_docs["revision"], "expectedSha": p_docs["expectedSha"],
        "idempotencyKey": "k-c-wide", "shown": p_docs["shown"]});
    let err_wide = recovery_ops::confirm(&e.state, &e.f.session_id, "run_p1", &pub_wide).await.unwrap_err();
    assert_eq!(err_wide.code, Some(shown::CHANGED), "widening from notice -> no notice must reject SHOWN_CHANGED: {err_wide:?}");

    e.organize(true, &[("opencode", json!({}))]).await;
    let pub_del = json!({"action": "publish", "revision": p_docs["revision"], "expectedSha": p_docs["expectedSha"],
        "idempotencyKey": "k-c-delpos", "shown": p_docs["shown"]});
    let err_del = recovery_ops::confirm(&e.state, &e.f.session_id, "run_p1", &pub_del).await.unwrap_err();
    assert_eq!(err_del.code, Some(shown::CHANGED), "deleting position must reject SHOWN_CHANGED: {err_del:?}");

    e.organize(true, &[("codex", json!({"canWrite": false})), ("opencode", json!({}))]).await;
    let p_all = e.preview(&reviewed).await;
    let list_all = p_all["positionNotice"][0]["files"].as_array().unwrap();
    assert_eq!(list_all.len(), 8, "positionNotice must include all 8 files without truncation");
    assert!(list_all.contains(&json!(special_name)), "special filename must be intact in positionNotice");

    e.organize(true, &[("codex", json!({"writeScope": ["docs/"]})), ("opencode", json!({}))]).await;
    let pub_5 = json!({"action": "publish", "revision": p_all["revision"], "expectedSha": p_all["expectedSha"],
        "idempotencyKey": "k-c-5", "shown": p_all["shown"]});
    let err_5 = recovery_ops::confirm(&e.state, &e.f.session_id, "run_p1", &pub_5).await.unwrap_err();
    assert_eq!(err_5.code, Some(shown::CHANGED), "{err_5:?}");

    let p_fresh = e.preview(&reviewed).await;
    let cand_path = Path::new(reviewed["candidatePath"].as_str().unwrap());
    std::fs::write(cand_path.join("sneak.txt"), "sneak\n").unwrap();
    git(cand_path, &["add", "sneak.txt"]);
    git(cand_path, &["commit", "-qm", "sneak"]);
    let pub_sneak = json!({"action": "publish", "revision": p_fresh["revision"], "expectedSha": p_fresh["expectedSha"],
        "idempotencyKey": "k-c-sneak", "shown": p_fresh["shown"]});
    assert!(
        recovery_ops::confirm(&e.state, &e.f.session_id, "run_p1", &pub_sneak).await.is_err(),
        "extra commit on candidate must be refused"
    );
    assert_eq!(git(&e.f.workspace, &["rev-parse", "HEAD"]), head);
    e.f.shutdown_current().await;

    let lf = LocalFixture::new("acc-c-local").await;
    let _run = lf
        .delivered(|cand| {
            std::fs::write(cand.join("说明.txt"), "成员改的版本\n").unwrap();
        })
        .await;
    let _seen = lf.preview().await;
    std::fs::write(lf.user.join("说明.txt"), "用户自己刚改的\n").unwrap();
    let _ = lf.click("publish").await;
    let on_disk = std::fs::read_to_string(lf.user.join("说明.txt")).unwrap();
    assert_eq!(on_disk, "用户自己刚改的\n", "publish must not overwrite user's own edit in local folder");
}

/// D + Q3: Every refused state has a working `end` path; `end` preserves worktree & candidate,
/// and allows a subsequent run in the same session to succeed to PUBLISHED.
/// Also verifies real `@member` run persists `repository` / `originalBranch`, checks worktree (and reports
/// explicitly when Git times out or when legacy record lacks git_base).
#[tokio::test(flavor = "multi_thread")]
async fn acc_d_q3_way_out_under_all_faults_and_end_preserves_state() {
    let mut e = Env::new().await;
    e.organize(true, &[("codex", json!({})), ("opencode", json!({}))]).await;
    add_plan_as(
        &e,
        "p1",
        "m1",
        json!([
            {"id": "a1", "title": "a1", "role": "implement", "agentId": "codex", "agentName": "codex", "executionSpec": "写 a1.txt",
             "targetFiles": ["a1.txt"], "writeScope": ["a1.txt"], "acceptanceCriteria": ["有文件"], "dependsOn": []},
        ]),
    )
    .await;
    e.write_script(&[("a1", &["a1.txt"], 0)], "PASS");
    e.add_narrow_on_reviewing("narrow_d1", Some("codex"), Some("pos_0000000000000000")).await;
    approve_plan_as(&e, "p1", "m1").await;
    let run = wait_run(&e, "run_p1", &["INTERRUPTED"]).await;
    e.sql("DROP TRIGGER narrow_d1;").await;
    let wt = run["attempts"][0]["path"].as_str().unwrap().to_string();
    let cand_branch = run["candidateBranch"].as_str().unwrap().to_string();
    let cand_sha = run["candidateSha"].as_str().unwrap().to_string();

    e.set_dangling_position("codex").await;
    let p_lost = e.preview(&run).await;
    assert!(has(&p_lost, "end"), "lost_position must offer end: {p_lost}");

    e.organize(true, &[("opencode", json!({}))]).await;
    let p_del = e.preview(&run).await;
    assert!(has(&p_del, "end"), "deleted position must offer end: {p_del}");

    e.cli_remove("codex");
    let p_nomem = e.preview(&run).await;
    assert!(has(&p_nomem, "end"), "removed member must offer end: {p_nomem}");

    let agents = recovery::agents(&e.state, "claude").await;
    let zero_answers = Answers::of_one_check(Duration::ZERO);
    let p_nogit = recovery::inspect_with(&e.state, &run, &agents, false, &zero_answers).await.unwrap().preview;
    assert!(has(&p_nogit, "end"), "git timeout on planned refused run must still offer end: {p_nogit}");

    let end = json!({"action": "end", "revision": p_del["revision"], "expectedSha": p_del["expectedSha"], "idempotencyKey": "k-d-end1"});
    recovery_ops::confirm(&e.state, &e.f.session_id, "run_p1", &end).await.unwrap();
    assert_eq!(e.state.db.call(|c| runs::get_run(c, "run_p1")).await.unwrap().unwrap()["phase"], "ENDED");
    assert!(Path::new(&wt).join("a1.txt").is_file(), "end must preserve worktree");
    assert_eq!(git(&e.f.workspace, &["rev-parse", &cand_branch]), cand_sha, "end must preserve candidate branch");

    e.restart().await;
    e.organize(true, &[("codex", json!({})), ("opencode", json!({}))]).await;
    add_plan_as(
        &e,
        "p2",
        "m2",
        json!([
            {"id": "c1", "title": "c1", "role": "implement", "agentId": "opencode", "agentName": "opencode", "executionSpec": "写 c1.txt",
             "targetFiles": ["c1.txt"], "writeScope": ["c1.txt"], "acceptanceCriteria": ["有文件"], "dependsOn": []},
        ]),
    )
    .await;
    e.write_script(&[("c1", &["c1.txt"], 0)], "PASS");
    approve_plan_as(&e, "p2", "m2").await;
    let run2 = wait_run(&e, "run_p2", &["PUBLISHED", "REVIEWED", "BLOCKED"]).await;
    assert_eq!(run2["phase"], "PUBLISHED", "same session must still dispatch cleanly after end: {run2}");
    e.f.shutdown_current().await;

    // Part 2: Real @member run omits repository/originalBranch -> explicitly says worktree was NOT checked!
    // When git_base IS present, inspect verifies worktree (attaches diff) and git timeout appends error note.
    let mut e2 = Env::new().await;
    e2.organize(true, &[("codex", json!({"writeScope": ["docs/"]}))]).await;
    let run_m = run_mention_refused(&e2, &["a1.txt"]).await;
    let run_mid = run_m["runId"].as_str().unwrap().to_string();
    let wt_m = run_m["attempts"][0]["path"].as_str().unwrap().to_string();

    // Real @member run without repository/originalBranch -> explicitly states worktree not checked.
    let p_real = e2.preview(&run_m).await;
    let real_reason = row(&p_real, "direct")["reason"].as_str().unwrap().to_string();
    assert!(real_reason.contains("未核对工作树"), "missing git_base must explicitly say worktree not checked: {real_reason}");
    assert_eq!(p_real["actions"], json!(["end"]), "{p_real}");

    // With git_base populated: normal inspect verifies worktree and attaches diff; zero timeout appends error note.
    let target = git_run::RunIntegration::target(&e2.f.workspace).await.unwrap();
    let mut run_with_base = run_m.clone();
    run_with_base["repository"] = json!(target.repository);
    run_with_base["originalBranch"] = json!(target.original_branch);
    let p_ok = e2.preview(&run_with_base).await;
    assert!(row(&p_ok, "direct")["diff"].is_string(), "with git_base present, inspect must verify worktree and attach diff: {p_ok}");

    let agents2 = recovery::agents(&e2.state, "claude").await;
    let zero2 = Answers::of_one_check(Duration::ZERO);
    let p_git_err = recovery::inspect_with(&e2.state, &run_with_base, &agents2, false, &zero2).await.unwrap().preview;
    let row_reason_zero = row(&p_git_err, "direct")["reason"].as_str().unwrap().to_string();
    assert!(row_reason_zero.contains("工作树核对未完成"), "git timeout must append error note: {row_reason_zero}");
    assert_eq!(p_git_err["actions"], json!(["end"]), "must still offer end when git fails: {p_git_err}");

    let moved = e2.f.root.join("moved-ws");
    std::fs::rename(&e2.f.workspace, &moved).unwrap();
    let p_moved = e2.preview(&run_m).await;
    assert_eq!(p_moved["actions"], json!(["end"]), "moved workspace must still offer end: {p_moved}");
    let end_m =
        json!({"action": "end", "revision": p_moved["revision"], "expectedSha": p_moved["expectedSha"], "idempotencyKey": "k-d-moved"});
    recovery_ops::confirm(&e2.state, &e2.f.session_id, &run_mid, &end_m).await.unwrap();
    assert_eq!(e2.state.db.call(move |c| runs::get_run(c, &run_mid)).await.unwrap().unwrap()["phase"], "ENDED");
    assert!(Path::new(&wt_m).join("a1.txt").is_file(), "worktree stays intact after end");
    let _ = std::fs::rename(&moved, &e2.f.workspace);
    e2.f.shutdown_current().await;
}

impl Env {
    fn cli_remove(&self, id: &str) {
        self.state.cli_store.write().unwrap().retain(|a| a["id"] != id);
    }
}

/// E + Fix 4a: Verbatim copy audit for planless runs (initial, swapped position, relaxed).
/// Whenever Settings is mentioned, it MUST clarify "改了之后要重新发起才算数", and swapping position
/// must NOT display the new position name on an already-refused planless run.
#[tokio::test(flavor = "multi_thread")]
async fn acc_e_verbatim_copy_audit() {
    let mut e = Env::new().await;
    e.organize(true, &[("codex", json!({"writeScope": ["docs/"]})), ("opencode", json!({}))]).await;
    let run_m = run_mention_refused(&e, &["a1.txt"]).await;
    let p_m1 = e.preview(&run_m).await;
    let summary = run_m["summary"].as_str().unwrap_or_default();
    let card_reason = p_m1["reason"].as_str().unwrap_or_default();
    let row_reason1 = row(&p_m1, "direct")["reason"].as_str().unwrap_or_default();
    eprintln!("[E_MENTION_SUMMARY] {summary}");
    eprintln!("[E_MENTION_CARD_REASON] {card_reason}");
    eprintln!("[E_MENTION_ROW_REASON] {row_reason1}");

    for text in [summary, card_reason, row_reason1] {
        assert!(!text.contains("改派"), "planless must not mention 改派: {text}");
        if text.contains("设置 → 团队 → 组织架构") {
            assert!(text.contains("要重新发起才算数"), "planless must clarify restart required: {text}");
        }
    }

    // Swap codex's position to a DIFFERENT position name ("安全审计员", scope ["src/"]) after refusal.
    e.swap_position("codex", "安全审计员", json!(["src/"])).await;
    let p_m2 = e.preview(&run_m).await;
    let row_reason2 = row(&p_m2, "direct")["reason"].as_str().unwrap_or_default();
    eprintln!("[E_MENTION_AFTER_SWAP_ROW_REASON] {row_reason2}");
    assert!(!row_reason2.contains("安全审计员"), "planless refused row must not show swapped new position: {row_reason2}");
    assert!(row_reason2.contains("要重新发起才算数"), "planless swapped row must clarify restart required: {row_reason2}");

    // Relax codex completely -> still shows recorded refusal with restart clarification.
    e.organize(true, &[("codex", json!({})), ("opencode", json!({}))]).await;
    let p_m3 = e.preview(&run_m).await;
    let row_reason3 = row(&p_m3, "direct")["reason"].as_str().unwrap_or_default();
    eprintln!("[E_MENTION_AFTER_RELAX_ROW_REASON] {row_reason3}");
    assert!(row_reason3.contains("要重新发起才算数"), "planless relaxed row must clarify restart required: {row_reason3}");
    e.f.shutdown_current().await;
}

/// F: Unified `position_limits::refused_tasks` matrix.
#[test]
fn acc_f_refused_tasks_unification_matrix() {
    assert_eq!(
        position_limits::refused_tasks(
            &json!({"tasks":[{"id":"a1"}],"taskThreads":{"a1":"t1"},"attempts":[{"taskId":"a1","threadId":"t1","invalidated":false,"positionRefused":{"files":["a.txt"]}}]})
        ),
        vec!["a1"]
    );
    assert!(
        position_limits::refused_tasks(&json!({"tasks":[{"id":"a1"}],"taskThreads":{"a1":"t1"},"attempts":[{"taskId":"a1","threadId":"t1","invalidated":true,"positionRefused":{"files":["a.txt"]}}]})).is_empty()
    );
    assert!(
        position_limits::refused_tasks(&json!({"tasks":[{"id":"a1"}],"taskThreads":{"a1":"t_new"},"attempts":[{"taskId":"a1","threadId":"t_old","invalidated":false,"positionRefused":{"files":["a.txt"]}}]})).is_empty()
    );
    assert_eq!(
        position_limits::refused_tasks(
            &json!({"tasks":[{"id":"a1"}],"taskThreads":{},"attempts":[{"taskId":"a1","threadId":"t1","invalidated":false,"positionRefused":{"files":["a.txt"]}}]})
        ),
        vec!["a1"]
    );
    assert_eq!(
        position_limits::refused_tasks(
            &json!({"taskThreads":{"direct":"t1"},"attempts":[{"taskId":"direct","threadId":"t1","invalidated":false,"positionRefused":{"files":["a.txt"]}}]})
        ),
        vec!["direct"]
    );
}

/// Q1 (Fix 2): Local folder auto write-back (`batch_review::write_back` -> `local/publish::land`) when task was staged
/// within scope, then position narrowed before write_back -> MUST NOT write into user's folder, MUST land in
/// INTERRUPTED / ORG_SCOPE_REFUSED with positionNotice + shown, and user clicking publish with shown in recovery
/// MUST succeed without being blocked again by before_merge!
#[tokio::test(flavor = "multi_thread")]
async fn acc_q1_local_folder_auto_write_back_after_narrowing() {
    use crate::orchestrator::recovery_matrix_tests::{find_on_path, write_stub};
    let user_dir = crate::util::test_dir("acc-q1-local-user");
    std::fs::write(user_dir.join("package.json"), r#"{"name":"q1","scripts":{"test":"node -e \"\""}}"#).unwrap();
    let lf = LocalFixture::of("acc-q1-local", user_dir).await;
    let orig_on_disk = std::fs::read_to_string(lf.user.join("说明.txt")).unwrap();
    let node = find_on_path("node");
    let stub = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packages/kernel-conformance/stubs/scripted-cli.mjs");
    let stub = git_run::realpath(&stub).unwrap();
    let bin = lf.data.join("bin");
    for m in ["claude", "opencode"] {
        write_stub(&bin, m, &node, &stub, &lf.data.join("stub-calls.log"), &lf.data.join("script.json"));
    }
    let ext = if cfg!(windows) { ".cmd" } else { "" };
    *lf.state.cli_store.write().unwrap() = ["claude", "opencode"]
        .iter()
        .map(|id| {
            json!({"id": id, "name": id, "displayName": id.to_uppercase(), "packageName": id, "installed": true,
            "executablePath": bin.join(format!("{id}{ext}")).to_string_lossy()})
        })
        .collect();
    let ws_key = lf.user.to_string_lossy().to_string();
    let ws_key_consent = ws_key.clone();
    let policy = json!({
        "cliReviewByWorkspace": {&ws_key: true},
        "approvedVerificationChecksByWorkspace": {&ws_key: ["test"]}
    })
    .to_string();
    lf.state
        .db
        .call(move |conn| {
            conn.execute(
                "INSERT OR REPLACE INTO app_settings (key, value_json, updated_at) VALUES ('model_routing_policy', ?1, 1)",
                [policy],
            )?;
            let set = crate::consent::CommandSet {
                workspace_key: ws_key_consent,
                source: crate::consent::PACKAGE_SCRIPTS_SOURCE.into(),
                origin: crate::consent::PACKAGE_SCRIPTS_ORIGIN.into(),
                commands: vec![crate::consent::Command { name: "test".into(), command: r#"node -e """#.into() }],
            };
            let req = crate::consent::check_commands(conn, &set)?;
            crate::consent::decide(conn, req["id"].as_str().unwrap(), true, req["contentHash"].as_str().unwrap())?;
            Ok(())
        })
        .await
        .unwrap();
    replace_single_member_org(&lf.state, "opencode").await;

    let script = json!({
        "review": {"verdict": "PASS"},
        "workers": [{"match": "[执行单] t1 ", "exit": 0, "lines": ["done"], "lineDelayMs": 1, "write": {"说明.txt": "越界写回内容\n"}}]
    });
    std::fs::write(lf.data.join("script.json"), script.to_string()).unwrap();

    // Narrow opencode to ["docs/"] right when run enters PUBLISHING (after review, before write_back lands!).
    add_narrow_on_publishing_triggers(&lf.state, "orchestration_run:run_p_q1").await;

    lf.card("p_q1", json!({"proposedTasks": [
        {"id": "t1", "agentId": "opencode", "title": "改说明", "role": "implement", "executionSpec": "改 说明.txt", "targetFiles": ["说明.txt"], "writeScope": ["说明.txt"]}
    ]})).await;
    lf.approve("p_q1").await.unwrap();

    let began = Instant::now();
    let run = loop {
        let r = lf.state.db.call(|conn| runs::get_run(conn, "run_p_q1")).await.unwrap().unwrap_or(Value::Null);
        let over =
            lf.state.orchestrator.registry().run("run_p_q1").is_none_or(|(_, c)| c.feedback.load(std::sync::atomic::Ordering::SeqCst));
        if over && ["PUBLISHED", "REVIEWED", "INTERRUPTED", "BLOCKED"].contains(&r["phase"].as_str().unwrap_or_default()) {
            break r;
        }
        assert!(began.elapsed() < LIMIT, "q1 local run did not finish: {r}");
        tokio::time::sleep(Duration::from_millis(30)).await;
    };
    lf.state.db.call(|conn| Ok(conn.execute_batch("DROP TRIGGER narrow_q1_local_ins; DROP TRIGGER narrow_q1_local_upd;")?)).await.unwrap();

    let on_disk = std::fs::read_to_string(lf.user.join("说明.txt")).unwrap();
    let summary = run["summary"].as_str().unwrap_or_default();
    assert_eq!(on_disk, orig_on_disk, "user folder file MUST NOT be modified when narrowed before write_back!");
    assert_ne!(on_disk, "越界写回内容\n");
    assert_eq!(run["phase"], "INTERRUPTED", "{run}");
    assert_eq!(run["blockReason"], position_limits::SCOPE_REFUSED, "{run}");
    assert_eq!(run["publishIntent"], "", "{run}");
    assert!(!summary.contains("已写回"), "summary must not claim written back: {summary}");

    // Recovery card MUST show publish + end, positionNotice with full file list + reason, and shown digest.
    let seen = lf.preview_of("run_p_q1").await;
    eprintln!("[Q1_LOCAL_SUMMARY] {summary}");
    eprintln!("[Q1_LOCAL_CARD_ACTIONS] {}", seen["actions"]);
    eprintln!("[Q1_LOCAL_CARD_REASON] {}", seen["reason"].as_str().unwrap_or_default());
    eprintln!("[Q1_LOCAL_CARD_NOTICE] {}", seen["positionNotice"]);
    assert!(has(&seen, "publish") && has(&seen, "end"), "card must offer publish and end: {seen}");
    assert_eq!(seen["positionNotice"][0]["files"], json!(["说明.txt"]), "{seen}");
    assert!(seen["positionNotice"][0]["reason"].as_str().is_some_and(|s| !s.is_empty()), "{seen}");
    assert!(seen["shown"].is_string(), "{seen}");

    // Clicking publish WITHOUT shown -> MUST be refused, user folder untouched.
    let no_shown =
        json!({"action": "publish", "revision": seen["revision"], "expectedSha": seen["expectedSha"], "idempotencyKey": "k-q1-noshown"});
    let err = recovery_ops::confirm(&lf.state, &lf.session, "run_p_q1", &no_shown).await.unwrap_err();
    assert_eq!(err.code, Some(shown::MISSING), "{err:?}");
    assert_eq!(std::fs::read_to_string(lf.user.join("说明.txt")).unwrap(), orig_on_disk);

    // User's own click WITH shown in recovery -> MUST NOT be blocked by before_merge; writes to user's folder!
    let with_shown = json!({"action": "publish", "revision": seen["revision"], "expectedSha": seen["expectedSha"],
        "idempotencyKey": "k-q1-user-ok", "shown": seen["shown"]});
    recovery_ops::confirm(&lf.state, &lf.session, "run_p_q1", &with_shown).await.unwrap();
    assert_eq!(
        std::fs::read_to_string(lf.user.join("说明.txt")).unwrap(),
        "越界写回内容\n",
        "user-approved recovery write-back must succeed"
    );
    let final_run = lf.state.db.call(|conn| runs::get_run(conn, "run_p_q1")).await.unwrap().unwrap();
    assert_eq!(final_run["phase"], "PUBLISHED", "{final_run}");
}

/// Q2: Planless refused card when sources disagree + contract check that RecoveryTask.agentId is never null.
#[tokio::test(flavor = "multi_thread")]
async fn acc_q2_planless_reconstruct_mismatched_sources() {
    let mut e = Env::new().await;
    e.organize(true, &[("codex", json!({"writeScope": ["docs/"]}))]).await;
    let base_run = run_mention_refused(&e, &["a1.txt"]).await;
    let run_id = base_run["runId"].as_str().unwrap().to_string();
    let tid = base_run["taskThreads"]["direct"].as_str().unwrap().to_string();

    // (a) Delete the thread_node row from DB
    let tid_del = tid.clone();
    e.state.db.call(move |conn| Ok(conn.execute("DELETE FROM thread_nodes WHERE id = ?", params![tid_del])?)).await.unwrap();
    let p_a = e.preview(&base_run).await;
    assert_eq!(p_a["actions"], json!(["end"]), "(a) deleted thread_node must still offer end: {p_a}");
    assert_eq!(row(&p_a, "direct")["status"], "blocked");

    // (b) Empty taskThreads `{}`
    let mut run_b = base_run.clone();
    run_b["taskThreads"] = json!({});
    let p_b = e.preview(&run_b).await;
    assert_eq!(p_b["actions"], json!(["end"]), "(b) empty taskThreads must still offer end: {p_b}");
    assert_eq!(row(&p_b, "direct")["status"], "blocked");

    // (c) Refused attempt points to non-existent task `ghost` while `direct` is in taskThreads (not refused).
    let mut run_c = base_run.clone();
    run_c["attempts"][0]["taskId"] = json!("ghost");
    let p_c = e.preview(&run_c).await;
    assert_eq!(p_c["actions"], json!(["end"]), "(c) ghost refused attempt must still offer end: {p_c}");
    assert_eq!(row(&p_c, "direct")["reason"], "未交付，不会继续");
    assert!(row(&p_c, "ghost")["reason"].as_str().unwrap_or_default().contains("a1.txt"));

    // (d) Damaged data missing agentId everywhere -> RecoveryTask.agentId MUST be a string (""), never null!
    let mut run_d = base_run.clone();
    run_d["lockedAgentIds"] = json!({});
    run_d["attempts"][0]["agentId"] = Value::Null;
    let p_d = e.preview(&run_d).await;
    assert!(row(&p_d, "direct")["agentId"].is_string(), "agentId must be string even on damaged data: {}", row(&p_d, "direct"));

    let end = json!({"action": "end", "revision": p_a["revision"], "expectedSha": p_a["expectedSha"], "idempotencyKey": "k-q2-end"});
    recovery_ops::confirm(&e.state, &e.f.session_id, &run_id, &end).await.unwrap();
    e.f.shutdown_current().await;
}

/// Fix 1a: Interrupt recollect AFTER stage and BEFORE DB commit -> worktree MUST still exist, DB STILL says
/// positionRefused, kernel restart + second `resume` MUST finish cleanly with exact content and ONE commit (no duplicate).
#[tokio::test(flavor = "multi_thread")]
async fn r7mr3_recollect_interrupted_after_stage_before_db_then_restart_and_resume() {
    let mut e = Env::new().await;
    e.organize(true, &[("codex", json!({})), ("opencode", json!({}))]).await;
    add_plan_as(
        &e,
        "p1",
        "m1",
        json!([
            {"id": "a1", "title": "a1", "role": "implement", "agentId": "codex", "agentName": "codex", "executionSpec": "写 a1.txt",
             "targetFiles": ["a1.txt"], "writeScope": ["a1.txt"], "acceptanceCriteria": ["有文件"], "dependsOn": []},
        ]),
    )
    .await;
    e.write_script(&[("a1", &["a1.txt"], 0)], "PASS");
    e.add_narrow_on_reviewing("narrow_f1a", Some("codex"), Some("pos_0000000000000000")).await;
    approve_plan_as(&e, "p1", "m1").await;
    let run = wait_run(&e, "run_p1", &["INTERRUPTED"]).await;
    e.sql("DROP TRIGGER narrow_f1a;").await;
    let wt = run["attempts"][0]["path"].as_str().unwrap().to_string();
    let cand_before = run["candidateSha"].as_str().unwrap().to_string();

    // Relax codex, inject fault AFTER stage and BEFORE DB write.
    e.organize(true, &[("codex", json!({})), ("opencode", json!({}))]).await;
    let relaxed = e.preview(&run).await;
    assert!(has(&relaxed, "resume"), "{relaxed}");
    recovery_ops::inject_recollect_fault(&e.f.session_id, "a1", Some(RecollectPoint::AfterStageBeforeDb));
    let go1 = json!({"action": "resume", "revision": relaxed["revision"], "expectedSha": relaxed["expectedSha"],
        "idempotencyKey": "k-f1a-1", "shown": relaxed["shown"]});
    let err = recovery_ops::confirm(&e.state, &e.f.session_id, "run_p1", &go1).await.unwrap_err();
    assert!(err.message.contains("注入故障"), "{err:?}");

    // Worktree MUST still exist! DB attempt MUST still have positionRefused and no `after`!
    assert!(Path::new(&wt).is_dir() && Path::new(&wt).join("a1.txt").is_file(), "worktree MUST NOT be deleted before DB commit!");
    let after_fail = e.state.db.call(|c| runs::get_run(c, "run_p1")).await.unwrap().unwrap();
    assert_eq!(after_fail["phase"], "INTERRUPTED", "{after_fail}");
    assert_eq!(after_fail["candidateSha"], cand_before, "{after_fail}");
    assert!(after_fail["attempts"][0][position_limits::REFUSED].is_object(), "{after_fail}");
    assert!(after_fail["attempts"][0]["after"].is_null(), "{after_fail}");

    // Preview before restart: still offers resume and truthfully sees the kept worktree!
    let p_mid = e.preview(&after_fail).await;
    assert!(has(&p_mid, "resume"), "card must still offer resume after pre-DB failure: {p_mid}");
    assert_eq!(row(&p_mid, "a1")["status"], "retry", "{p_mid}");

    // Full kernel restart!
    e.restart().await;
    assert!(Path::new(&wt).is_dir(), "worktree still present after restart");
    let after_restart = e.state.db.call(|c| runs::get_run(c, "run_p1")).await.unwrap().unwrap();
    assert!(after_restart["attempts"][0][position_limits::REFUSED].is_object(), "{after_restart}");
    let p_restart = e.preview(&after_restart).await;
    assert!(has(&p_restart, "resume"), "card must offer resume after restart: {p_restart}");
    assert_eq!(row(&p_restart, "a1")["status"], "retry", "{p_restart}");

    // Click resume again -> must complete idempotently (no second commit, no "成果目录变过"), clean up worktree, land in REVIEWED!
    let cand_path = Path::new(after_restart["candidatePath"].as_str().unwrap());
    let head_before_retry = git(cand_path, &["rev-parse", "HEAD"]);
    let go2 = json!({"action": "resume", "revision": p_restart["revision"], "expectedSha": p_restart["expectedSha"],
        "idempotencyKey": "k-f1a-2", "shown": p_restart["shown"]});
    recovery_ops::confirm(&e.state, &e.f.session_id, "run_p1", &go2).await.unwrap();
    let done = wait_run(&e, "run_p1", &["REVIEWED", "BLOCKED"]).await;
    assert_eq!(done["phase"], "REVIEWED", "{done}");
    assert_eq!(done["candidateSha"], head_before_retry, "retry must NOT create a second duplicate commit");
    assert!(!Path::new(&wt).exists(), "worktree must be cleaned up after successful DB commit");
    let diff = git(&e.f.workspace, &["diff", "--name-only", done["originalSha"].as_str().unwrap(), done["candidateSha"].as_str().unwrap()]);
    assert_eq!(diff.trim(), "a1.txt", "candidate must have exact file content: {diff}");
    let att = done["attempts"].as_array().unwrap().iter().rfind(|a| a["taskId"] == "a1").unwrap();
    assert_ne!(att["before"], att["after"], "recollected attempt must have before != after: {att}");
    assert_eq!(att["files"], json!(["a1.txt"]), "recollected attempt files must be [\"a1.txt\"]: {att}");
    assert_candidate_matches_db_deliveries(&e.f.workspace, &done);
    e.f.shutdown_current().await;
}

/// Fix 1b: Interrupt recollect AFTER DB commit and BEFORE worktree cleanup -> DB ALREADY records `after` &
/// removes `positionRefused`, restart + second `resume` sees task as `reuse` and finishes to `REVIEWED` cleanly.
#[tokio::test(flavor = "multi_thread")]
async fn r7mr3_recollect_interrupted_after_db_before_cleanup_then_restart_and_resume() {
    let mut e = Env::new().await;
    e.organize(true, &[("codex", json!({})), ("opencode", json!({}))]).await;
    add_plan_as(
        &e,
        "p1",
        "m1",
        json!([
            {"id": "a1", "title": "a1", "role": "implement", "agentId": "codex", "agentName": "codex", "executionSpec": "写 a1.txt",
             "targetFiles": ["a1.txt"], "writeScope": ["a1.txt"], "acceptanceCriteria": ["有文件"], "dependsOn": []},
        ]),
    )
    .await;
    e.write_script(&[("a1", &["a1.txt"], 0)], "PASS");
    e.add_narrow_on_reviewing("narrow_f1b", Some("codex"), Some("pos_0000000000000000")).await;
    approve_plan_as(&e, "p1", "m1").await;
    let run = wait_run(&e, "run_p1", &["INTERRUPTED"]).await;
    e.sql("DROP TRIGGER narrow_f1b;").await;
    let wt = run["attempts"][0]["path"].as_str().unwrap().to_string();

    e.organize(true, &[("codex", json!({})), ("opencode", json!({}))]).await;
    let relaxed = e.preview(&run).await;
    recovery_ops::inject_recollect_fault(&e.f.session_id, "a1", Some(RecollectPoint::AfterDbBeforeCleanup));
    let go1 = json!({"action": "resume", "revision": relaxed["revision"], "expectedSha": relaxed["expectedSha"],
        "idempotencyKey": "k-f1b-1", "shown": relaxed["shown"]});
    let err = recovery_ops::confirm(&e.state, &e.f.session_id, "run_p1", &go1).await.unwrap_err();
    assert!(err.message.contains("注入故障"), "{err:?}");

    // Worktree is still on disk (cleanup didn't run yet), AND DB ALREADY committed `after` and removed `positionRefused`!
    assert!(Path::new(&wt).is_dir(), "cleanup did not run yet");
    let after_fail = e.state.db.call(|c| runs::get_run(c, "run_p1")).await.unwrap().unwrap();
    assert!(after_fail["attempts"][0]["after"].is_string(), "DB must already have after: {after_fail}");
    assert!(after_fail["attempts"][0].get(position_limits::REFUSED).is_none(), "positionRefused must be removed: {after_fail}");
    assert_eq!(after_fail["candidateSha"], after_fail["attempts"][0]["after"], "{after_fail}");

    // Restart kernel -> task is now `reuse`, card offers `resume` ("只重新验收当前候选，不重做实现").
    e.restart().await;
    let after_restart = e.state.db.call(|c| runs::get_run(c, "run_p1")).await.unwrap().unwrap();
    let p_restart = e.preview(&after_restart).await;
    assert_eq!(row(&p_restart, "a1")["status"], "reuse", "{p_restart}");
    assert!(has(&p_restart, "resume"), "{p_restart}");
    assert_eq!(p_restart["reason"], "只重新验收当前候选，不重做实现", "{p_restart}");

    let go2 = json!({"action": "resume", "revision": p_restart["revision"], "expectedSha": p_restart["expectedSha"],
        "idempotencyKey": "k-f1b-2", "shown": p_restart["shown"]});
    recovery_ops::confirm(&e.state, &e.f.session_id, "run_p1", &go2).await.unwrap();
    let done = wait_run(&e, "run_p1", &["REVIEWED", "BLOCKED"]).await;
    assert_eq!(done["phase"], "REVIEWED", "{done}");
    let diff = git(&e.f.workspace, &["diff", "--name-only", done["originalSha"].as_str().unwrap(), done["candidateSha"].as_str().unwrap()]);
    assert_eq!(diff.trim(), "a1.txt");
    assert_candidate_matches_db_deliveries(&e.f.workspace, &done);
    e.f.shutdown_current().await;
}

/// Fix 1c: Two refused tasks in one run: task 1 recollects & commits to DB, task 2 fails before DB commit.
/// Task 1's DB state MUST remain committed (never rolled back after its worktree was cleaned up),
/// task 2's worktree MUST remain intact, and next `resume` finishes task 2 cleanly to REVIEWED.
#[tokio::test(flavor = "multi_thread")]
async fn r7mr3_recollect_two_refused_tasks_first_commits_second_fails() {
    let mut e = Env::new().await;
    e.organize(true, &[("codex", json!({})), ("codebuddy", json!({}))]).await;
    add_plan_as(
        &e,
        "p1",
        "m1",
        json!([
            {"id": "a1", "title": "a1", "role": "implement", "agentId": "codex", "agentName": "codex", "executionSpec": "写 a1.txt",
             "targetFiles": ["a1.txt"], "writeScope": ["a1.txt"], "acceptanceCriteria": ["有文件"], "dependsOn": []},
            {"id": "b1", "title": "b1", "role": "implement", "agentId": "codebuddy", "agentName": "codebuddy", "executionSpec": "写 b1.txt",
             "targetFiles": ["b1.txt"], "writeScope": ["b1.txt"], "acceptanceCriteria": ["有文件"], "dependsOn": []},
        ]),
    )
    .await;
    e.write_script(&[("a1", &["a1.txt"], 0), ("b1", &["b1.txt"], 0)], "PASS");
    e.add_narrow_on_reviewing("narrow_both", None, None).await;
    approve_plan_as(&e, "p1", "m1").await;
    let run = wait_run(&e, "run_p1", &["INTERRUPTED"]).await;
    e.sql("DROP TRIGGER narrow_both;").await;
    let wt_a = run["attempts"].as_array().unwrap().iter().find(|a| a["taskId"] == "a1").unwrap()["path"].as_str().unwrap().to_string();
    let wt_b = run["attempts"].as_array().unwrap().iter().find(|a| a["taskId"] == "b1").unwrap()["path"].as_str().unwrap().to_string();

    // Relax both, fail on b1 before DB commit.
    e.organize(true, &[("codex", json!({})), ("codebuddy", json!({}))]).await;
    let relaxed = e.preview(&run).await;
    assert!(has(&relaxed, "resume"), "{relaxed}");
    recovery_ops::inject_recollect_fault(&e.f.session_id, "b1", Some(RecollectPoint::AfterStageBeforeDb));
    let go1 = json!({"action": "resume", "revision": relaxed["revision"], "expectedSha": relaxed["expectedSha"],
        "idempotencyKey": "k-f1c-1", "shown": relaxed["shown"]});
    assert!(recovery_ops::confirm(&e.state, &e.f.session_id, "run_p1", &go1).await.is_err());

    // a1 is ALREADY committed in DB and cleaned up; b1 is STILL refused and its worktree is STILL intact!
    let mid = e.state.db.call(|c| runs::get_run(c, "run_p1")).await.unwrap().unwrap();
    let att_a = mid["attempts"].as_array().unwrap().iter().find(|a| a["taskId"] == "a1").unwrap();
    let att_b = mid["attempts"].as_array().unwrap().iter().find(|a| a["taskId"] == "b1").unwrap();
    assert!(att_a["after"].is_string() && att_a.get(position_limits::REFUSED).is_none(), "a1 must stay committed: {att_a}");
    assert!(!Path::new(&wt_a).exists(), "a1 worktree was cleaned up after commit");
    assert!(att_b["after"].is_null() && att_b[position_limits::REFUSED].is_object(), "b1 must stay refused: {att_b}");
    assert!(Path::new(&wt_b).join("b1.txt").is_file(), "b1 worktree must stay intact");

    // Second resume finishes b1 cleanly -> REVIEWED with both files!
    let p2 = e.preview(&mid).await;
    assert_eq!(row(&p2, "a1")["status"], "reuse", "{p2}");
    assert_eq!(row(&p2, "b1")["status"], "retry", "{p2}");
    assert!(has(&p2, "resume"), "{p2}");
    let go2 = json!({"action": "resume", "revision": p2["revision"], "expectedSha": p2["expectedSha"],
        "idempotencyKey": "k-f1c-2", "shown": p2["shown"]});
    recovery_ops::confirm(&e.state, &e.f.session_id, "run_p1", &go2).await.unwrap();
    let done = wait_run(&e, "run_p1", &["REVIEWED", "BLOCKED"]).await;
    assert_eq!(done["phase"], "REVIEWED", "{done}");
    let diff = git(&e.f.workspace, &["diff", "--name-only", done["originalSha"].as_str().unwrap(), done["candidateSha"].as_str().unwrap()]);
    assert!(diff.contains("a1.txt") && diff.contains("b1.txt"), "both files must be in candidate: {diff}");
    assert_candidate_matches_db_deliveries(&e.f.workspace, &done);
    e.f.shutdown_current().await;
}

/// Fix 3: `notices_for_publish` MUST fail-closed (refuse to publish) when `run["org"]` is damaged.
#[tokio::test(flavor = "multi_thread")]
async fn r7mr3_notices_for_publish_fails_closed_on_corrupted_run_org() {
    let mut e = Env::new().await;
    e.organize(true, &[("codex", json!({})), ("opencode", json!({}))]).await;
    add_plan_as(
        &e,
        "p1",
        "m1",
        json!([
            {"id": "a1", "title": "a1", "role": "implement", "agentId": "codex", "agentName": "codex", "executionSpec": "写 a1.txt",
             "targetFiles": ["a1.txt"], "writeScope": ["a1.txt"], "acceptanceCriteria": ["有文件"], "dependsOn": []},
        ]),
    )
    .await;
    e.write_script(&[("a1", &["a1.txt"], 1)], "PASS");
    approve_plan_as(&e, "p1", "m1").await;
    let inter = wait_run(&e, "run_p1", &["INTERRUPTED"]).await;
    e.write_script(&[("a1", &["a1.txt"], 0)], "PASS");
    let p0 = e.preview(&inter).await;
    let go0 = json!({"action": "resume", "revision": p0["revision"], "expectedSha": p0["expectedSha"],
        "idempotencyKey": "k-f3-0", "shown": p0["shown"]});
    recovery_ops::confirm(&e.state, &e.f.session_id, "run_p1", &go0).await.unwrap();
    let reviewed = wait_run(&e, "run_p1", &["REVIEWED"]).await;
    let head = git(&e.f.workspace, &["rev-parse", "HEAD"]);

    // Preview while healthy (no positionNotice, no shown).
    let plain = e.preview(&reviewed).await;
    assert!(plain.get("positionNotice").is_none() && plain.get("shown").is_none(), "{plain}");

    // Corrupt `run["org"]` directly in DB so `Applied::for_run` returns Err while `Applied::now` is still healthy!
    e.sql(
        "UPDATE app_settings SET value_json = json_set(value_json, '$.org', 'corrupted')
         WHERE key = 'orchestration_run:run_p1';",
    )
    .await;

    let pub_req =
        json!({"action": "publish", "revision": plain["revision"], "expectedSha": plain["expectedSha"], "idempotencyKey": "k-f3-pub"});
    let err = recovery_ops::confirm(&e.state, &e.f.session_id, "run_p1", &pub_req).await.unwrap_err();
    eprintln!("[FIX3_CORRUPTED_ORG_PUBLISH_ERR] code={:?} message={}", err.code, err.message);
    assert_eq!(git(&e.f.workspace, &["rev-parse", "HEAD"]), head, "HEAD must NOT move when run.org is unreadable");
    assert!(!err.message.is_empty(), "{err:?}");
    e.f.shutdown_current().await;
}

/// Fix 5a: `notices_for_publish` + `shown` check MUST run inside the same transaction as `runs::claim`.
/// Narrowing position inside a trigger fired by `runs::claim` MUST reject publish and roll back the claim.
#[tokio::test(flavor = "multi_thread")]
async fn r7mr3_publish_notice_check_is_atomic_with_claim_tx() {
    let mut e = Env::new().await;
    e.organize(true, &[("codex", json!({})), ("opencode", json!({}))]).await;
    add_plan_as(
        &e,
        "p1",
        "m1",
        json!([
            {"id": "a1", "title": "a1", "role": "implement", "agentId": "codex", "agentName": "codex", "executionSpec": "写 a1.txt",
             "targetFiles": ["a1.txt"], "writeScope": ["a1.txt"], "acceptanceCriteria": ["有文件"], "dependsOn": []},
        ]),
    )
    .await;
    e.write_script(&[("a1", &["a1.txt"], 1)], "PASS");
    approve_plan_as(&e, "p1", "m1").await;
    let inter = wait_run(&e, "run_p1", &["INTERRUPTED"]).await;
    e.write_script(&[("a1", &["a1.txt"], 0)], "PASS");
    let p0 = e.preview(&inter).await;
    let go0 = json!({"action": "resume", "revision": p0["revision"], "expectedSha": p0["expectedSha"],
        "idempotencyKey": "k-f5a-0", "shown": p0["shown"]});
    recovery_ops::confirm(&e.state, &e.f.session_id, "run_p1", &go0).await.unwrap();
    let reviewed = wait_run(&e, "run_p1", &["REVIEWED"]).await;
    let head = git(&e.f.workspace, &["rev-parse", "HEAD"]);
    let plain = e.preview(&reviewed).await;
    assert!(plain.get("shown").is_none(), "{plain}");

    // Narrow codex right when `runs::claim` inserts its `recovery_claim:` row!
    // If `notices_for_publish` was moved BEFORE `conn.transaction()`, it would NOT see this narrowing and would merge!
    e.add_narrow_on_claim("narrow_at_claim").await;

    let pub_req =
        json!({"action": "publish", "revision": plain["revision"], "expectedSha": plain["expectedSha"], "idempotencyKey": "k-f5a-pub"});
    let err = recovery_ops::confirm(&e.state, &e.f.session_id, "run_p1", &pub_req).await.unwrap_err();
    e.sql("DROP TRIGGER narrow_at_claim;").await;
    assert_eq!(err.code, Some(shown::MISSING), "narrowing at claim must reject SHOWN_MISSING inside tx: {err:?}");
    assert_eq!(git(&e.f.workspace, &["rev-parse", "HEAD"]), head, "HEAD must not move");
    e.f.shutdown_current().await;
}

/// Fix 5b: `claim_change` MUST call `assert_approved` for `action == "resume"` inside the claim transaction.
/// Tampering the plan card right inside `runs::claim` (after `inspect`, before `claim_change`) MUST roll back
/// the claim transaction (revision unchanged, no recovery_claim row persisted).
#[tokio::test(flavor = "multi_thread")]
async fn r7mr3_claim_change_resume_asserts_approved_in_tx() {
    let mut e = Env::new().await;
    e.organize(true, &[("codex", json!({})), ("opencode", json!({}))]).await;
    add_plan_as(
        &e,
        "p1",
        "m1",
        json!([
            {"id": "a1", "title": "a1", "role": "implement", "agentId": "codex", "agentName": "codex", "executionSpec": "写 a1.txt",
             "targetFiles": ["a1.txt"], "writeScope": ["a1.txt"], "acceptanceCriteria": ["有文件"], "dependsOn": []},
        ]),
    )
    .await;
    e.write_script(&[("a1", &["a1.txt"], 1)], "PASS");
    approve_plan_as(&e, "p1", "m1").await;
    let inter = wait_run(&e, "run_p1", &["INTERRUPTED"]).await;
    let rev_before = inter["revision"].as_i64().unwrap();
    let p0 = e.preview(&inter).await;
    assert!(has(&p0, "resume"), "{p0}");

    // Tamper the plan card status right when `runs::claim` writes `recovery_claim:` (after `inspect`, before `claim_change`)!
    e.sql(
        "CREATE TRIGGER tamper_plan_at_claim AFTER INSERT ON app_settings
         WHEN NEW.key LIKE 'recovery_claim:%'
         BEGIN UPDATE messages SET plan_payload_json = json_set(plan_payload_json, '$.status', 'REJECTED') WHERE id = 'm1'; END;",
    )
    .await;

    let go = json!({"action": "resume", "revision": p0["revision"], "expectedSha": p0["expectedSha"],
        "idempotencyKey": "k-f5b-resume", "shown": p0["shown"]});
    let err = recovery_ops::confirm(&e.state, &e.f.session_id, "run_p1", &go).await.unwrap_err();
    e.sql("DROP TRIGGER tamper_plan_at_claim;").await;
    assert!(err.message.contains("原方案、主控或工作区无法核对"), "must fail with assert_approved error: {err:?}");

    // Crucial: the claim transaction MUST have rolled back (revision unchanged, no recovery_claim persisted)!
    let after = e.state.db.call(|c| runs::get_run(c, "run_p1")).await.unwrap().unwrap();
    assert_eq!(after["revision"].as_i64().unwrap(), rev_before, "claim tx must roll back without bumping revision: {after}");
    let claim_count: i64 = e
        .state
        .db
        .call(|c| Ok(c.query_row("SELECT COUNT(*) FROM app_settings WHERE key LIKE 'recovery_claim:%k-f5b-resume%'", [], |r| r.get(0))?))
        .await
        .unwrap();
    assert_eq!(claim_count, 0, "claim tx must roll back without persisting recovery_claim");
    e.f.shutdown_current().await;
}

/// R7MR4 Leak 1: Candidate has unrecorded recollect commit for B while A is ahead of B in tasks;
/// when both A and B are relaxed and `resume` runs, B's DB delivery MUST record B's real files
/// (`before != after`, `files == ["b1.txt"]`), and narrowing B afterwards MUST show `b1.txt` in `positionNotice`.
#[tokio::test(flavor = "multi_thread")]
async fn r7mr4_leak1_two_refused_b_staged_unrecorded_then_both_relaxed() {
    let mut e = Env::new().await;
    e.organize(true, &[("codex", json!({})), ("codebuddy", json!({})), ("opencode", json!({}))]).await;
    add_plan_as(
        &e,
        "p1",
        "m1",
        json!([
            {"id": "a1", "title": "a1", "role": "implement", "agentId": "codex", "agentName": "codex", "executionSpec": "写 a1.txt",
             "targetFiles": ["a1.txt"], "writeScope": ["a1.txt"], "acceptanceCriteria": ["有文件"], "dependsOn": []},
            {"id": "b1", "title": "b1", "role": "implement", "agentId": "codebuddy", "agentName": "codebuddy", "executionSpec": "写 b1.txt",
             "targetFiles": ["b1.txt"], "writeScope": ["b1.txt"], "acceptanceCriteria": ["有文件"], "dependsOn": []},
        ]),
    )
    .await;
    e.write_script(&[("a1", &["a1.txt"], 0), ("b1", &["b1.txt"], 0)], "PASS");
    e.add_narrow_on_reviewing("narrow_both_l1", None, None).await;
    approve_plan_as(&e, "p1", "m1").await;
    let run = wait_run(&e, "run_p1", &["INTERRUPTED"]).await;
    e.sql("DROP TRIGGER narrow_both_l1;").await;

    // Step 2 check: relaxing ONLY b1 while a1 is still blocked does not offer `resume` on the card.
    e.organize(true, &[("codex", json!({"writeScope": ["docs/"]})), ("codebuddy", json!({})), ("opencode", json!({}))]).await;
    let p_only_b = e.preview(&run).await;
    eprintln!("[LEAK1_ONLY_B_RELAXED] actions={}", p_only_b["actions"]);

    // Reach the state where candidate has b1's unrecorded commit while a1 was skipped in recollect:
    // reassign a1 to opencode so `resume` is offered, inject AfterStageBeforeDb on b1.
    let reass = json!({
        "action": "reassign", "revision": p_only_b["revision"], "expectedSha": p_only_b["expectedSha"],
        "idempotencyKey": "k-l1-reass", "taskId": "a1", "agentId": "opencode",
        "shown": p_only_b["suggestion"]["alternatives"].as_array().unwrap().iter().find(|a| a["id"] == "opencode").unwrap()["shown"]
    });
    recovery_ops::confirm(&e.state, &e.f.session_id, "run_p1", &reass).await.unwrap();
    let run_reass = e.state.db.call(|c| runs::get_run(c, "run_p1")).await.unwrap().unwrap();
    let p_go1 = e.preview(&run_reass).await;
    assert!(has(&p_go1, "resume"), "{p_go1}");
    recovery_ops::inject_recollect_fault(&e.f.session_id, "b1", Some(RecollectPoint::AfterStageBeforeDb));
    let go1 = json!({"action": "resume", "revision": p_go1["revision"], "expectedSha": p_go1["expectedSha"],
        "idempotencyKey": "k-l1-go1", "shown": p_go1["shown"]});
    assert!(recovery_ops::confirm(&e.state, &e.f.session_id, "run_p1", &go1).await.is_err());

    // Step 3: Relax a1 too (and restore a1 lock to codex), restart kernel, click resume.
    e.organize(true, &[("codex", json!({})), ("codebuddy", json!({})), ("opencode", json!({}))]).await;
    e.state
        .db
        .call(|c| {
            let mut r = runs::get_run(c, "run_p1")?.unwrap();
            r["lockedAgentIds"]["a1"] = json!("codex");
            runs::save_run(c, "run_p1", &r)?;
            Ok(())
        })
        .await
        .unwrap();
    e.restart().await;
    let after_restart = e.state.db.call(|c| runs::get_run(c, "run_p1")).await.unwrap().unwrap();
    let p_go2 = e.preview(&after_restart).await;
    assert!(has(&p_go2, "resume"), "{p_go2}");
    let go2 = json!({"action": "resume", "revision": p_go2["revision"], "expectedSha": p_go2["expectedSha"],
        "idempotencyKey": "k-l1-go2", "shown": p_go2["shown"]});
    recovery_ops::confirm(&e.state, &e.f.session_id, "run_p1", &go2).await.unwrap();
    let reviewed = wait_run(&e, "run_p1", &["REVIEWED", "BLOCKED"]).await;
    assert_eq!(reviewed["phase"], "REVIEWED", "{reviewed}");
    assert_candidate_matches_db_deliveries(&e.f.workspace, &reviewed);

    // Assertions (ought to be): B's DB attempt MUST record b1.txt and non-empty before..after == b1.txt.
    let att_b = reviewed["attempts"].as_array().unwrap().iter().rfind(|a| a["taskId"] == "b1").unwrap();
    assert_eq!(att_b["files"], json!(["b1.txt"]), "B's recorded files must equal [\"b1.txt\"]: {att_b}");
    assert_ne!(att_b["before"], att_b["after"], "B's before..after must be non-empty: {att_b}");
    let b_diff = git(&e.f.workspace, &["diff", "--name-only", att_b["before"].as_str().unwrap(), att_b["after"].as_str().unwrap()]);
    assert_eq!(b_diff.trim(), "b1.txt", "B's before..after git diff must be b1.txt: {b_diff}");

    // Narrowing B afterwards MUST show b1.txt in recovery card positionNotice!
    e.organize(true, &[("codex", json!({})), ("codebuddy", json!({"writeScope": ["docs/"]})), ("opencode", json!({}))]).await;
    let p_narrow = e.preview(&reviewed).await;
    let notices = p_narrow["positionNotice"].as_array().expect("positionNotice must be present after narrowing B");
    assert!(
        notices.iter().any(|n| n["taskId"] == "b1" && n["files"].as_array().unwrap().contains(&json!("b1.txt"))),
        "positionNotice must include b1.txt: {p_narrow}"
    );
    assert_candidate_matches_db_deliveries(&e.f.workspace, &reviewed);
    e.f.shutdown_current().await;
}

/// R7MR4 Leak 2: B is refused -> relaxed -> recollect interrupted before DB commit -> B is narrowed again ->
/// restart -> B is reassigned to another member who only writes an allowed file -> publish.
/// B's out-of-scope file MUST NOT land in user's branch without user seeing it in positionNotice and approving!
#[tokio::test(flavor = "multi_thread")]
async fn r7mr4_leak2_unrecorded_recollect_then_narrow_and_reassign_must_not_leak() {
    let mut e = Env::new().await;
    e.organize(true, &[("codebuddy", json!({})), ("opencode", json!({}))]).await;
    add_plan_as(
        &e,
        "p1",
        "m1",
        json!([
            {"id": "b1", "title": "b1", "role": "implement", "agentId": "codebuddy", "agentName": "codebuddy", "executionSpec": "写文件",
             "targetFiles": ["docs/ok.txt"], "writeScope": ["b1.txt", "docs"], "acceptanceCriteria": ["有文件"], "dependsOn": []},
        ]),
    )
    .await;
    e.write_script(&[("b1", &["docs/ok.txt", "b1.txt"], 0)], "PASS");
    e.add_narrow_on_reviewing("narrow_b1_l2", Some("codebuddy"), Some("pos_0000000000000000")).await;
    approve_plan_as(&e, "p1", "m1").await;
    let run = wait_run(&e, "run_p1", &["INTERRUPTED"]).await;
    e.sql("DROP TRIGGER narrow_b1_l2;").await;

    // Relax B -> resume -> interrupt recollect AFTER stage and BEFORE DB commit.
    e.organize(true, &[("codebuddy", json!({})), ("opencode", json!({}))]).await;
    let p_rel = e.preview(&run).await;
    assert!(has(&p_rel, "resume"), "{p_rel}");
    recovery_ops::inject_recollect_fault(&e.f.session_id, "b1", Some(RecollectPoint::AfterStageBeforeDb));
    let go1 = json!({"action": "resume", "revision": p_rel["revision"], "expectedSha": p_rel["expectedSha"],
        "idempotencyKey": "k-l2-go1", "shown": p_rel["shown"]});
    assert!(recovery_ops::confirm(&e.state, &e.f.session_id, "run_p1", &go1).await.is_err());

    // Narrow B again and restart kernel!
    e.organize(true, &[("codebuddy", json!({"writeScope": ["docs/"]})), ("opencode", json!({}))]).await;
    e.restart().await;
    let after_restart = e.state.db.call(|c| runs::get_run(c, "run_p1")).await.unwrap().unwrap();
    let p_narrow = e.preview(&after_restart).await;
    assert_eq!(row(&p_narrow, "b1")["status"], "blocked", "{p_narrow}");
    assert!(has(&p_narrow, "reassign"), "{p_narrow}");

    // Reassign B to opencode (who only writes allowed docs/ok.txt), then resume to REVIEWED.
    let reass = json!({
        "action": "reassign", "revision": p_narrow["revision"], "expectedSha": p_narrow["expectedSha"],
        "idempotencyKey": "k-l2-reass", "taskId": "b1", "agentId": "opencode",
        "shown": p_narrow["suggestion"]["alternatives"].as_array().unwrap().iter().find(|a| a["id"] == "opencode").unwrap()["shown"]
    });
    recovery_ops::confirm(&e.state, &e.f.session_id, "run_p1", &reass).await.unwrap();
    let script = json!({
        "review": {"verdict": "PASS"},
        "workers": [{"match": "[执行单] b1 ", "exit": 0, "lines": ["已写入，完成。"], "lineDelayMs": 1, "write": {"docs/ok.txt": "opencode clean\n"}}]
    });
    std::fs::write(e.f.root.join("script.json"), script.to_string()).unwrap();
    let run_reass = e.state.db.call(|c| runs::get_run(c, "run_p1")).await.unwrap().unwrap();
    let p_go2 = e.preview(&run_reass).await;
    assert!(has(&p_go2, "resume"), "{p_go2}");
    let go2 = json!({"action": "resume", "revision": p_go2["revision"], "expectedSha": p_go2["expectedSha"],
        "idempotencyKey": "k-l2-go2", "shown": p_go2["shown"]});
    recovery_ops::confirm(&e.state, &e.f.session_id, "run_p1", &go2).await.unwrap();
    let reviewed = wait_run(&e, "run_p1", &["REVIEWED", "BLOCKED"]).await;
    assert_eq!(reviewed["phase"], "REVIEWED", "{reviewed}");
    assert_candidate_matches_db_deliveries(&e.f.workspace, &reviewed);

    // Publish without any out-of-scope notice for b1.txt -> b1.txt MUST NOT land in user's workspace!
    let p_pub = e.preview(&reviewed).await;
    let notice_has_b1 = p_pub["positionNotice"]
        .as_array()
        .is_some_and(|arr| arr.iter().any(|n| n["files"].as_array().is_some_and(|f| f.contains(&json!("b1.txt")))));
    let mut pub_req = json!({
        "action": "publish", "revision": p_pub["revision"], "expectedSha": p_pub["expectedSha"],
        "idempotencyKey": "k-l2-pub"
    });
    if let Some(sh) = p_pub.get("shown").and_then(Value::as_str) {
        pub_req["shown"] = json!(sh);
    }
    recovery_ops::confirm(&e.state, &e.f.session_id, "run_p1", &pub_req).await.unwrap();
    assert!(
        !e.f.workspace.join("b1.txt").exists() || notice_has_b1,
        "out-of-scope b1.txt leaked into user workspace without positionNotice! preview={p_pub}"
    );
    assert!(e.f.workspace.join("docs/ok.txt").is_file(), "reassigned member's allowed file must land");
    e.f.shutdown_current().await;
}

/// R7MR4 read-only preview guarantee: opening the recovery card (without clicking any action)
/// MUST NOT modify the candidate branch HEAD or a single byte of the candidate worktree.
#[tokio::test(flavor = "multi_thread")]
async fn r7mr4_preview_is_read_only_on_unrecorded_recollect() {
    let mut e = Env::new().await;
    e.organize(true, &[("codex", json!({})), ("opencode", json!({}))]).await;
    add_plan_as(
        &e,
        "p1",
        "m1",
        json!([
            {"id": "a1", "title": "a1", "role": "implement", "agentId": "codex", "agentName": "codex", "executionSpec": "写 a1.txt",
             "targetFiles": ["a1.txt"], "writeScope": ["a1.txt"], "acceptanceCriteria": ["有文件"], "dependsOn": []},
        ]),
    )
    .await;
    e.write_script(&[("a1", &["a1.txt"], 0)], "PASS");
    e.add_narrow_on_reviewing("narrow_ro", Some("codex"), Some("pos_0000000000000000")).await;
    approve_plan_as(&e, "p1", "m1").await;
    let run = wait_run(&e, "run_p1", &["INTERRUPTED"]).await;
    e.sql("DROP TRIGGER narrow_ro;").await;

    // Relax and interrupt recollect AFTER stage, BEFORE DB commit -> candidate is ahead of DB candidateSha.
    e.organize(true, &[("codex", json!({})), ("opencode", json!({}))]).await;
    let p0 = e.preview(&run).await;
    recovery_ops::inject_recollect_fault(&e.f.session_id, "a1", Some(RecollectPoint::AfterStageBeforeDb));
    let go1 = json!({"action": "resume", "revision": p0["revision"], "expectedSha": p0["expectedSha"],
        "idempotencyKey": "k-ro-1", "shown": p0["shown"]});
    assert!(recovery_ops::confirm(&e.state, &e.f.session_id, "run_p1", &go1).await.is_err());

    let after_fail = e.state.db.call(|c| runs::get_run(c, "run_p1")).await.unwrap().unwrap();
    let cand_path = Path::new(after_fail["candidatePath"].as_str().unwrap());
    let head_before = git(cand_path, &["rev-parse", "HEAD"]);
    let status_before = git(cand_path, &["status", "--porcelain"]);
    let bytes_before = std::fs::read(cand_path.join("a1.txt")).expect("a1.txt must be in unrecorded candidate");
    assert_ne!(head_before, after_fail["candidateSha"].as_str().unwrap());

    // Open recovery preview multiple times (including after kernel restart) without clicking any button.
    let p1 = e.preview(&after_fail).await;
    assert!(has(&p1, "resume"), "{p1}");
    assert_eq!(git(cand_path, &["rev-parse", "HEAD"]), head_before, "preview MUST NOT rewind candidate HEAD!");
    assert_eq!(git(cand_path, &["status", "--porcelain"]), status_before, "preview MUST NOT touch candidate worktree!");
    assert_eq!(std::fs::read(cand_path.join("a1.txt")).unwrap(), bytes_before, "preview MUST NOT alter a single byte!");

    e.restart().await;
    let after_restart = e.state.db.call(|c| runs::get_run(c, "run_p1")).await.unwrap().unwrap();
    let p2 = e.preview(&after_restart).await;
    assert!(has(&p2, "resume"), "{p2}");
    assert_eq!(git(cand_path, &["rev-parse", "HEAD"]), head_before, "post-restart preview MUST NOT rewind candidate HEAD!");
    assert_eq!(std::fs::read(cand_path.join("a1.txt")).unwrap(), bytes_before, "post-restart preview MUST NOT alter candidate bytes!");

    // Now click resume -> rewinds and re-stages cleanly to REVIEWED.
    let go2 = json!({"action": "resume", "revision": p2["revision"], "expectedSha": p2["expectedSha"],
        "idempotencyKey": "k-ro-2", "shown": p2["shown"]});
    recovery_ops::confirm(&e.state, &e.f.session_id, "run_p1", &go2).await.unwrap();
    let done = wait_run(&e, "run_p1", &["REVIEWED", "BLOCKED"]).await;
    assert_eq!(done["phase"], "REVIEWED", "{done}");
    assert_candidate_matches_db_deliveries(&e.f.workspace, &done);
    e.f.shutdown_current().await;
}

/// R7MR4 rejection & preservation guarantee:
/// (1) When candidate HEAD cannot be verified against DB or any pending refused snapshot, `resume` is refused,
///     `end` remains available, and clicking `end` preserves both candidate and member worktree untouched.
/// (2) `RunIntegration::rewind_unrecorded` MUST verify candidate HEAD equals the verified `expected_head` and
///     worktree is clean before resetting; if HEAD moved or worktree is dirty, it refuses without modifying candidate.
#[tokio::test(flavor = "multi_thread")]
async fn r7mr4_unverified_candidate_head_refuses_resume_and_end_preserves_state() {
    // Part 1: Direct unit test on RunIntegration::rewind_unrecorded head & cleanliness checks.
    {
        let ws = crate::util::test_dir("r7mr4-rewind-guard");
        for args in [
            vec!["init", "-q", "-b", "main"],
            vec!["config", "user.email", "test@example.invalid"],
            vec!["config", "user.name", "test"],
            vec!["config", "commit.gpgsign", "false"],
        ] {
            git(&ws, &args);
        }
        std::fs::write(ws.join("base.txt"), "base\n").unwrap();
        git(&ws, &["add", "."]);
        git(&ws, &["commit", "-qm", "init"]);
        let base_sha = git(&ws, &["rev-parse", "HEAD"]);
        let integ = git_run::RunIntegration::open(&ws, "run_rw").await.unwrap();
        let data = crate::util::test_dir("r7mr4-rewind-data");
        let db = crate::db::Db::start(crate::db::open_database(&data).unwrap().conn);
        let child = crate::worktree::Worktrees::new(&data).prepare(&db, &ws, "s1", "t1", Some(&base_sha)).await.unwrap();
        std::fs::write(child.execution_path.join("a.txt"), "a\n").unwrap();
        let staged = integ.stage(&child, &base_sha, None, None).await.unwrap();
        let verified_head = staged.sha.clone();

        // Tamper candidate worktree with an extra commit AFTER `verified_head` -> rewind_unrecorded MUST refuse!
        std::fs::write(integ.execution_path.join("extra.txt"), "extra\n").unwrap();
        git(&integ.execution_path, &["add", "extra.txt"]);
        git(&integ.execution_path, &["commit", "-qm", "tamper"]);
        let tampered_head = git(&integ.execution_path, &["rev-parse", "HEAD"]);
        assert_ne!(tampered_head, verified_head);
        let err = integ.rewind_unrecorded(&verified_head, &base_sha).await.unwrap_err();
        assert!(err.to_string().contains("又变过了"), "must refuse tampered candidate HEAD: {err}");
        assert_eq!(git(&integ.execution_path, &["rev-parse", "HEAD"]), tampered_head, "tampered candidate HEAD must NOT be reset!");

        // Put candidate back at verified_head, make it dirty -> rewind_unrecorded MUST refuse!
        git(&integ.execution_path, &["reset", "--hard", &verified_head]);
        std::fs::write(integ.execution_path.join("dirty.txt"), "dirty\n").unwrap();
        let err_dirty = integ.rewind_unrecorded(&verified_head, &base_sha).await.unwrap_err();
        assert!(err_dirty.to_string().contains("又变过了"), "must refuse dirty candidate worktree: {err_dirty}");
        assert_eq!(git(&integ.execution_path, &["rev-parse", "HEAD"]), verified_head, "dirty candidate HEAD must NOT be reset!");
        std::fs::remove_file(integ.execution_path.join("dirty.txt")).unwrap();

        // Clean and at verified_head -> rewind_unrecorded succeeds!
        integ.rewind_unrecorded(&verified_head, &base_sha).await.unwrap();
        assert_eq!(git(&integ.execution_path, &["rev-parse", "HEAD"]), base_sha);
        assert_eq!(integ.source_ref().await, base_sha);

        crate::worktree::Worktrees::new(&data).cleanup(&child).await;
        // Nothing else has the commit made here by hand, and the candidate would stay for it.
        git(&ws, &["branch", "tampered", &tampered_head]);
        integ.close(false).await.unwrap();
        db.close();
    }

    // Part 2: Full run where candidate has an unverified commit -> preview refuses resume, offers end,
    // and clicking end preserves candidate HEAD and member worktree untouched.
    let mut e = Env::new().await;
    e.organize(true, &[("codex", json!({})), ("opencode", json!({}))]).await;
    add_plan_as(
        &e,
        "p1",
        "m1",
        json!([
            {"id": "a1", "title": "a1", "role": "implement", "agentId": "codex", "agentName": "codex", "executionSpec": "写 a1.txt",
             "targetFiles": ["a1.txt"], "writeScope": ["a1.txt"], "acceptanceCriteria": ["有文件"], "dependsOn": []},
        ]),
    )
    .await;
    e.write_script(&[("a1", &["a1.txt"], 0)], "PASS");
    e.add_narrow_on_reviewing("narrow_unv", Some("codex"), Some("pos_0000000000000000")).await;
    approve_plan_as(&e, "p1", "m1").await;
    let run = wait_run(&e, "run_p1", &["INTERRUPTED"]).await;
    e.sql("DROP TRIGGER narrow_unv;").await;
    let wt = run["attempts"][0]["path"].as_str().unwrap().to_string();
    let cand_path = Path::new(run["candidatePath"].as_str().unwrap());

    // Add an unrelated commit directly to the candidate branch so it matches neither DB nor any refused snapshot.
    std::fs::write(cand_path.join("rogue.txt"), "rogue\n").unwrap();
    git(cand_path, &["add", "rogue.txt"]);
    git(cand_path, &["commit", "-qm", "rogue"]);
    let rogue_head = git(cand_path, &["rev-parse", "HEAD"]);

    e.organize(true, &[("codex", json!({})), ("opencode", json!({}))]).await;
    let seen = e.preview(&run).await;
    assert!(!has(&seen, "resume"), "unverified candidate head must not offer resume: {seen}");
    assert_eq!(seen["actions"], json!(["end"]), "end must remain available: {seen}");
    assert!(seen["reason"].as_str().unwrap_or_default().contains("又变过了"), "{seen}");

    let end = json!({"action": "end", "revision": seen["revision"], "expectedSha": seen["expectedSha"], "idempotencyKey": "k-unv-end"});
    recovery_ops::confirm(&e.state, &e.f.session_id, "run_p1", &end).await.unwrap();
    let ended = e.state.db.call(|c| runs::get_run(c, "run_p1")).await.unwrap().unwrap();
    assert_eq!(ended["phase"], "ENDED", "{ended}");
    assert_eq!(git(cand_path, &["rev-parse", "HEAD"]), rogue_head, "end must leave candidate untouched");
    assert!(Path::new(&wt).join("a1.txt").is_file(), "end must leave member worktree untouched");
    e.f.shutdown_current().await;
}
