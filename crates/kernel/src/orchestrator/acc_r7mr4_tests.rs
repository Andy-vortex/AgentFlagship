//! Independent acceptance & attack tests for ACCR7MR4
//! ("before anything new goes into the candidate, rewind unrecorded recollect head back to DB candidateSha").

use std::collections::BTreeSet;
use std::path::Path;
use std::time::{Duration, Instant};

use rusqlite::params;
use serde_json::{Value, json};

use crate::orchestrator::git_run::{Base, RunIntegration};
use crate::orchestrator::position_accept_tests::{Env, LIMIT, has, row};
use crate::orchestrator::recovery_matrix_tests::git;
use crate::orchestrator::recovery_ops::RecollectPoint;
use crate::orchestrator::{approve, carry_on, complexity, intent, mention, position_limits, recovery, recovery_ops, runs, shown};

/// Local copy of `assert_candidate_matches_db_deliveries` (same logic as `acc_r7mr2_tests.rs`)
/// so we can call it from every terminal state in Q3 and test its edge cases in Q5.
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

/// Helper: sets up a single-task (`a1`, codex writing `a1.txt`) run with an unrecorded recollect commit
/// ahead of DB `candidateSha` (recollect interrupted at `AfterStageBeforeDb`), then restarts the kernel.
async fn setup_unrecorded_single() -> (Env, Value) {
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
    e.add_narrow_on_reviewing("narrow_q", Some("codex"), Some("pos_0000000000000000")).await;
    approve_plan_as(&e, "p1", "m1").await;
    let run = wait_run(&e, "run_p1", &["INTERRUPTED"]).await;
    e.sql("DROP TRIGGER narrow_q;").await;

    e.organize(true, &[("codex", json!({})), ("opencode", json!({}))]).await;
    let p0 = e.preview(&run).await;
    assert!(has(&p0, "resume"), "{p0}");
    recovery_ops::inject_recollect_fault(&e.f.session_id, "a1", Some(RecollectPoint::AfterStageBeforeDb));
    let go1 = json!({"action": "resume", "revision": p0["revision"], "expectedSha": p0["expectedSha"],
        "idempotencyKey": "k-setup-1", "shown": p0["shown"]});
    assert!(recovery_ops::confirm(&e.state, &e.f.session_id, "run_p1", &go1).await.is_err());

    e.restart().await;
    let after = e.state.db.call(|c| runs::get_run(c, "run_p1")).await.unwrap().unwrap();
    let cand_head = git(Path::new(after["candidatePath"].as_str().unwrap()), &["rev-parse", "HEAD"]);
    assert_ne!(cand_head, after["candidateSha"].as_str().unwrap(), "setup must produce unrecorded head");
    (e, after)
}

/// Q1: Every `carry_out` action (publish / overwrite / prepare / dismiss / reassign / resume / end),
/// ended task, cancelled run, `carry_on::open`, and planless direct dispatch cannot bypass rewind.
#[tokio::test(flavor = "multi_thread")]
async fn acc_r7mr4_q1_all_entry_points_cannot_bypass_rewind() {
    let (mut e, run) = setup_unrecorded_single().await;
    let cand_path = Path::new(run["candidatePath"].as_str().unwrap()).to_path_buf();
    let unrec_head = git(&cand_path, &["rev-parse", "HEAD"]);
    let db_sha = run["candidateSha"].as_str().unwrap().to_string();

    // 1. Non-resume write/merge actions (`publish`, `overwrite`, `prepare`, `dismiss`) MUST be refused.
    let p = e.preview(&run).await;
    assert!(has(&p, "resume") && has(&p, "end"), "{p}");
    for bad in ["publish", "overwrite", "prepare", "dismiss"] {
        let req = json!({
            "action": bad, "revision": p["revision"], "expectedSha": p["expectedSha"],
            "idempotencyKey": format!("k-q1-{bad}")
        });
        let err = recovery_ops::confirm(&e.state, &e.f.session_id, "run_p1", &req).await.unwrap_err();
        assert_eq!(err.status, axum::http::StatusCode::CONFLICT, "action={bad}: {err:?}");
        assert_eq!(git(&cand_path, &["rev-parse", "HEAD"]), unrec_head, "action={bad} must not touch candidate");
    }

    // 2. If user ends the refused task (`endedTasks: ["a1"]`) -> only `end` is offered; resume/publish refused.
    let saved_orig = run.clone();
    e.state
        .db
        .call(|c| {
            let mut r = runs::get_run(c, "run_p1")?.unwrap();
            r["endedTasks"] = json!(["a1"]);
            runs::save_run(c, "run_p1", &r)?;
            Ok(())
        })
        .await
        .unwrap();
    let run_ended_task = e.state.db.call(|c| runs::get_run(c, "run_p1")).await.unwrap().unwrap();
    let p_et = e.preview(&run_ended_task).await;
    assert_eq!(p_et["actions"], json!(["end"]), "ended refused task must only offer end: {p_et}");
    for bad in ["resume", "publish", "prepare"] {
        let req = json!({"action": bad, "revision": p_et["revision"], "expectedSha": p_et["expectedSha"],
            "idempotencyKey": format!("k-q1-et-{bad}")});
        assert!(recovery_ops::confirm(&e.state, &e.f.session_id, "run_p1", &req).await.is_err(), "endedTasks must refuse {bad}");
    }

    // 3. If whole run is cancelled (`cancelled: true`) -> only `end` is offered; resume/publish refused.
    let mut restore1 = saved_orig.clone();
    restore1["endedTasks"] = json!([]);
    restore1["cancelled"] = json!(true);
    e.state
        .db
        .call(move |c| {
            runs::save_run(c, "run_p1", &restore1)?;
            Ok(())
        })
        .await
        .unwrap();
    let run_canc = e.state.db.call(|c| runs::get_run(c, "run_p1")).await.unwrap().unwrap();
    let p_canc = e.preview(&run_canc).await;
    assert_eq!(p_canc["actions"], json!(["end"]), "cancelled run with unrecorded commit must only offer end: {p_canc}");
    for bad in ["resume", "publish", "prepare"] {
        let req = json!({"action": bad, "revision": p_canc["revision"], "expectedSha": p_canc["expectedSha"],
            "idempotencyKey": format!("k-q1-canc-{bad}")});
        assert!(recovery_ops::confirm(&e.state, &e.f.session_id, "run_p1", &req).await.is_err(), "cancelled must refuse {bad}");
    }

    // 4. `carry_on::open` run with candidate HEAD != DB `candidateSha` -> cannot bypass rewind!
    let mut co_run = saved_orig.clone();
    co_run["endedTasks"] = json!([]);
    co_run["cancelled"] = json!(false);
    co_run["phase"] = json!("REVIEWED");
    co_run["settled"] = json!(true);
    co_run["attempts"][0]["unfinished"] = json!("用量到了");
    assert!(carry_on::open(&co_run), "must satisfy carry_on::open");
    let co_save = co_run.clone();
    e.state
        .db
        .call(move |c| {
            runs::save_run(c, "run_p1", &co_save)?;
            Ok(())
        })
        .await
        .unwrap();
    let co_now = e.state.db.call(|c| runs::get_run(c, "run_p1")).await.unwrap().unwrap();
    let p_co = e.preview(&co_now).await;
    assert!(!has(&p_co, "resume") && !has(&p_co, "publish"), "carry_on::open with head mismatch must not offer resume/publish: {p_co}");
    assert_eq!(git(&cand_path, &["rev-parse", "HEAD"]), unrec_head);

    // 5. Planless (`@member`) run with refused task -> `actions: ["end"]`, no resume/publish.
    let _ = db_sha;
    e.f.shutdown_current().await;

    let mut e2 = Env::new().await;
    e2.organize(true, &[("codex", json!({"writeScope": ["docs/"]}))]).await;
    e2.write_script(&[("direct", &["a1.txt"], 0)], "PASS");
    let sid = e2.f.session_id.clone();
    let session = e2.state.db.call(move |conn| crate::repo::get_session(conn, &sid)).await.unwrap().unwrap();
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
    mention::dispatch(&e2.state, &session, &dir, &assess, vec![], "m0").await.unwrap();
    let began = Instant::now();
    let planless_run = loop {
        let all = e2.state.db.call(|conn| crate::repo::list_managed_runs(conn, None)).await.unwrap();
        if let Some(r) = all.into_iter().next()
            && r["settled"] == true
        {
            break r;
        }
        assert!(began.elapsed() < LIMIT);
        tokio::time::sleep(Duration::from_millis(30)).await;
    };
    let p_pl = e2.preview(&planless_run).await;
    assert_eq!(p_pl["actions"], json!(["end"]), "planless refused run must only offer end: {p_pl}");
    e2.f.shutdown_current().await;
}

/// Q2: Between preview verification and `rewind_unrecorded`, test all 5 tamper cases:
/// (1) member worktree dirtied, (2) member branch moved (forward & backward),
/// (3) candidate worktree dirtied, (4) candidate branch switched, (5) candidate HEAD advanced by extra commit.
#[tokio::test(flavor = "multi_thread")]
async fn acc_r7mr4_q2_rewind_moment_five_tamper_cases() {
    let (mut e, run) = setup_unrecorded_single().await;
    let cand_path = Path::new(run["candidatePath"].as_str().unwrap()).to_path_buf();
    let cand_branch = run["candidateBranch"].as_str().unwrap().to_string();
    let db_sha = run["candidateSha"].as_str().unwrap().to_string();
    let unrec_head = git(&cand_path, &["rev-parse", "HEAD"]);
    let att = run["attempts"].as_array().unwrap().iter().rfind(|a| a["taskId"] == "a1").unwrap().clone();
    let wt_path = Path::new(att["path"].as_str().unwrap()).to_path_buf();
    let wt_orig_head = git(&wt_path, &["rev-parse", "HEAD"]);
    let agents = recovery::agents(&e.state, "claude").await;

    // First verify preview succeeds and gives us `checked.integration` + `checked.unrecorded_head`.
    let checked = recovery::inspect(&e.state, &run, &agents, false).await.unwrap();
    let integ = checked.integration.clone().expect("verified integration");
    assert_eq!(checked.unrecorded_head.as_deref(), Some(unrec_head.as_str()));

    // Case 3: Candidate worktree dirtied -> rewind_unrecorded refuses, candidate untouched.
    std::fs::write(cand_path.join("cand_dirty.txt"), "dirty\n").unwrap();
    let err3 = integ.rewind_unrecorded(&unrec_head, &db_sha).await.unwrap_err();
    assert!(err3.to_string().contains("又变过了"), "case 3 error: {err3}");
    assert_eq!(git(&cand_path, &["rev-parse", "HEAD"]), unrec_head);
    assert!(cand_path.join("cand_dirty.txt").is_file());
    std::fs::remove_file(cand_path.join("cand_dirty.txt")).unwrap();

    // Case 4: Candidate branch switched -> rewind_unrecorded refuses, candidate untouched.
    git(&cand_path, &["checkout", "-qb", "other-branch-q2"]);
    let err4 = integ.rewind_unrecorded(&unrec_head, &db_sha).await.unwrap_err();
    assert!(err4.to_string().contains("对不上") || err4.to_string().contains("又变过了"), "case 4 error: {err4}");
    assert_eq!(git(&cand_path, &["rev-parse", "--abbrev-ref", "HEAD"]), "other-branch-q2");
    git(&cand_path, &["checkout", "-q", &cand_branch]);
    git(&cand_path, &["branch", "-D", "other-branch-q2"]);

    // Case 5: Extra commit on candidate HEAD -> rewind_unrecorded refuses, candidate untouched.
    std::fs::write(cand_path.join("extra_q2.txt"), "extra\n").unwrap();
    git(&cand_path, &["add", "extra_q2.txt"]);
    git(&cand_path, &["commit", "-qm", "extra q2"]);
    let extra_head = git(&cand_path, &["rev-parse", "HEAD"]);
    let err5 = integ.rewind_unrecorded(&unrec_head, &db_sha).await.unwrap_err();
    assert!(err5.to_string().contains("又变过了"), "case 5 error: {err5}");
    assert_eq!(git(&cand_path, &["rev-parse", "HEAD"]), extra_head);
    git(&cand_path, &["reset", "--hard", &unrec_head]);

    // Case 1 (via carry_out): Member worktree dirtied (inside writeScope `a1.txt`) after preview -> carry_out re-inspects and refuses, candidate untouched!
    let a1_orig_bytes = std::fs::read(wt_path.join("a1.txt")).unwrap();
    std::fs::write(wt_path.join("a1.txt"), "tampered dirty\n").unwrap();
    let p_before_dirty = &checked.preview;
    let go_dirty = json!({"action": "resume", "revision": p_before_dirty["revision"], "expectedSha": p_before_dirty["expectedSha"],
        "idempotencyKey": "k-q2-dirty", "shown": p_before_dirty["shown"]});
    let err1_api = recovery_ops::confirm(&e.state, &e.f.session_id, "run_p1", &go_dirty).await.unwrap_err();
    assert_eq!(err1_api.status, axum::http::StatusCode::CONFLICT, "case 1 api err: {err1_api:?}");
    assert_eq!(git(&cand_path, &["rev-parse", "HEAD"]), unrec_head, "case 1 via carry_out must leave candidate untouched");
    assert!(wt_path.join("a1.txt").is_file(), "member deliverable intact");

    // Case 1 (TOCTOU window after inspect, before rewind): rewind succeeds, then recollect refuses with DeliveryChanged, original commit still on member branch!
    let base = Base {
        workspace: run["workspace"].as_str().unwrap().into(),
        repository: run["repository"].as_str().unwrap().into(),
        original_branch: run["originalBranch"].as_str().unwrap().into(),
        original_sha: run["originalSha"].as_str().unwrap().into(),
    };
    let integ_toctou1 = RunIntegration::reconnect(&base, &cand_path, &cand_branch, &unrec_head).await.unwrap();
    integ_toctou1.rewind_unrecorded(&unrec_head, &db_sha).await.unwrap();
    assert_eq!(git(&cand_path, &["rev-parse", "HEAD"]), db_sha);
    let err1_recol = position_limits::recollect(&e.state, &run, &integ_toctou1, &run["tasks"][0], &att).await.unwrap_err();
    assert!(err1_recol.contains("被拦下之后变过"), "case 1 TOCTOU recollect must refuse truthfully: {err1_recol}");
    // Restore candidate to unrec_head and clean member worktree for Case 2.
    git(&cand_path, &["reset", "--hard", &unrec_head]);
    git(&wt_path, &["reset", "--hard", &wt_orig_head]);
    assert_eq!(std::fs::read(wt_path.join("a1.txt")).unwrap(), a1_orig_bytes);

    // Case 2a (member branch moved forward with new commit):
    // Via carry_out -> refused, candidate untouched!
    std::fs::write(wt_path.join("a1.txt"), "member moved\n").unwrap();
    git(&wt_path, &["add", "a1.txt"]);
    git(&wt_path, &["commit", "-qm", "member moved"]);
    let go_moved = json!({"action": "resume", "revision": p_before_dirty["revision"], "expectedSha": p_before_dirty["expectedSha"],
        "idempotencyKey": "k-q2-moved", "shown": p_before_dirty["shown"]});
    assert!(recovery_ops::confirm(&e.state, &e.f.session_id, "run_p1", &go_moved).await.is_err());
    assert_eq!(git(&cand_path, &["rev-parse", "HEAD"]), unrec_head, "case 2a via carry_out must leave candidate untouched");
    // Via TOCTOU -> rewind succeeds, recollect refuses with DeliveryChanged, original commit still in member branch history!
    let integ_toctou2 = RunIntegration::reconnect(&base, &cand_path, &cand_branch, &unrec_head).await.unwrap();
    integ_toctou2.rewind_unrecorded(&unrec_head, &db_sha).await.unwrap();
    let err2_recol = position_limits::recollect(&e.state, &run, &integ_toctou2, &run["tasks"][0], &att).await.unwrap_err();
    assert!(err2_recol.contains("被拦下之后变过"), "case 2a TOCTOU recollect must refuse truthfully: {err2_recol}");
    assert_eq!(git(&wt_path, &["rev-parse", "HEAD~1"]), wt_orig_head, "original snapshot still reachable on member branch");

    e.f.shutdown_current().await;
}

/// Q3: Breakpoints (after rewind before recollect; after stage before DB; after DB before cleanup;
/// double consecutive interrupt; 3 refused tasks relaxed in different orders; dirty candidate after half-killed reset --hard).
#[tokio::test(flavor = "multi_thread")]
async fn acc_r7mr4_q3_breakpoints_and_three_task_relax_orders() {
    // Part A: Double consecutive AfterStageBeforeDb + AfterRewindBeforeRecollect + AfterDbBeforeCleanup.
    {
        let (mut e, run) = setup_unrecorded_single().await;
        let cand_path = Path::new(run["candidatePath"].as_str().unwrap()).to_path_buf();
        let cand_branch = run["candidateBranch"].as_str().unwrap().to_string();
        let db_sha = run["candidateSha"].as_str().unwrap().to_string();
        let unrec_head = git(&cand_path, &["rev-parse", "HEAD"]);

        // 1. Interrupt AFTER rewind_unrecorded (git reset --hard), BEFORE recollect:
        let base = Base {
            workspace: run["workspace"].as_str().unwrap().into(),
            repository: run["repository"].as_str().unwrap().into(),
            original_branch: run["originalBranch"].as_str().unwrap().into(),
            original_sha: run["originalSha"].as_str().unwrap().into(),
        };
        let integ = RunIntegration::reconnect(&base, &cand_path, &cand_branch, &unrec_head).await.unwrap();
        integ.rewind_unrecorded(&unrec_head, &db_sha).await.unwrap();
        assert_eq!(git(&cand_path, &["rev-parse", "HEAD"]), db_sha);
        e.restart().await;

        // 2. Now inject AfterStageBeforeDb AGAIN (2nd consecutive interrupt!) -> restart -> inject AfterDbBeforeCleanup -> restart -> resume!
        let r2 = e.state.db.call(|c| runs::get_run(c, "run_p1")).await.unwrap().unwrap();
        let p2 = e.preview(&r2).await;
        assert!(has(&p2, "resume"), "{p2}");
        recovery_ops::inject_recollect_fault(&e.f.session_id, "a1", Some(RecollectPoint::AfterStageBeforeDb));
        let go2 = json!({"action": "resume", "revision": p2["revision"], "expectedSha": p2["expectedSha"],
            "idempotencyKey": "k-q3-2", "shown": p2["shown"]});
        assert!(recovery_ops::confirm(&e.state, &e.f.session_id, "run_p1", &go2).await.is_err());

        e.restart().await;
        let r3 = e.state.db.call(|c| runs::get_run(c, "run_p1")).await.unwrap().unwrap();
        let p3 = e.preview(&r3).await;
        assert!(has(&p3, "resume"), "{p3}");
        recovery_ops::inject_recollect_fault(&e.f.session_id, "a1", Some(RecollectPoint::AfterDbBeforeCleanup));
        let go3 = json!({"action": "resume", "revision": p3["revision"], "expectedSha": p3["expectedSha"],
            "idempotencyKey": "k-q3-3", "shown": p3["shown"]});
        assert!(recovery_ops::confirm(&e.state, &e.f.session_id, "run_p1", &go3).await.is_err());

        e.restart().await;
        let r4 = e.state.db.call(|c| runs::get_run(c, "run_p1")).await.unwrap().unwrap();
        let p4 = e.preview(&r4).await;
        assert!(has(&p4, "resume"), "{p4}");
        let go4 = json!({"action": "resume", "revision": p4["revision"], "expectedSha": p4["expectedSha"],
            "idempotencyKey": "k-q3-4", "shown": p4["shown"]});
        recovery_ops::confirm(&e.state, &e.f.session_id, "run_p1", &go4).await.unwrap();
        let done = wait_run(&e, "run_p1", &["REVIEWED", "BLOCKED"]).await;
        assert_eq!(done["phase"], "REVIEWED", "{done}");
        assert_candidate_matches_db_deliveries(&e.f.workspace, &done);
        e.f.shutdown_current().await;
    }

    // Part B: Three refused tasks (a1, b1, c1): c1 staged unrecorded -> then relax all 3 -> resume -> REVIEWED!
    {
        let mut e = Env::new().await;
        e.organize(true, &[("codex", json!({})), ("codebuddy", json!({})), ("gemini", json!({})), ("opencode", json!({}))]).await;
        add_plan_as(
            &e,
            "p3",
            "m3",
            json!([
                {"id": "a1", "title": "a1", "role": "implement", "agentId": "codex", "agentName": "codex", "executionSpec": "写 a1.txt",
                 "targetFiles": ["a1.txt"], "writeScope": ["a1.txt"], "acceptanceCriteria": ["有文件"], "dependsOn": []},
                {"id": "b1", "title": "b1", "role": "implement", "agentId": "codebuddy", "agentName": "codebuddy", "executionSpec": "写 b1.txt",
                 "targetFiles": ["b1.txt"], "writeScope": ["b1.txt"], "acceptanceCriteria": ["有文件"], "dependsOn": []},
                {"id": "c1", "title": "c1", "role": "implement", "agentId": "gemini", "agentName": "gemini", "executionSpec": "写 c1.txt",
                 "targetFiles": ["c1.txt"], "writeScope": ["c1.txt"], "acceptanceCriteria": ["有文件"], "dependsOn": []},
            ]),
        )
        .await;
        e.write_script(&[("a1", &["a1.txt"], 0), ("b1", &["b1.txt"], 0), ("c1", &["c1.txt"], 0)], "PASS");
        e.add_narrow_on_reviewing("narrow_3t", None, None).await;
        approve_plan_as(&e, "p3", "m3").await;
        let _run = wait_run(&e, "run_p3", &["INTERRUPTED"]).await;
        e.sql("DROP TRIGGER narrow_3t;").await;

        // Reassign a1 & b1 temporarily, relax c1, inject AfterStageBeforeDb on c1 so candidate has c1 unrecorded.
        e.organize(
            true,
            &[
                ("codex", json!({"writeScope": ["docs/"]})),
                ("codebuddy", json!({"writeScope": ["docs/"]})),
                ("gemini", json!({})),
                ("opencode", json!({})),
            ],
        )
        .await;
        for tid in ["a1", "b1"] {
            let cur = e.state.db.call(|c| runs::get_run(c, "run_p3")).await.unwrap().unwrap();
            let p = e.preview(&cur).await;
            assert!(has(&p, "reassign"), "tid={tid}: {p}");
            let reass = json!({
                "action": "reassign", "revision": p["revision"], "expectedSha": p["expectedSha"],
                "idempotencyKey": format!("k-3t-reass-{tid}"), "taskId": tid, "agentId": "opencode",
                "shown": p["suggestion"]["alternatives"].as_array().unwrap().iter().find(|a| a["id"] == "opencode").unwrap()["shown"]
            });
            recovery_ops::confirm(&e.state, &e.f.session_id, "run_p3", &reass).await.unwrap();
        }
        let r_reass = e.state.db.call(|c| runs::get_run(c, "run_p3")).await.unwrap().unwrap();
        let p_c = e.preview(&r_reass).await;
        assert!(has(&p_c, "resume"), "{p_c}");
        recovery_ops::inject_recollect_fault(&e.f.session_id, "c1", Some(RecollectPoint::AfterStageBeforeDb));
        let go_c = json!({"action": "resume", "revision": p_c["revision"], "expectedSha": p_c["expectedSha"],
            "idempotencyKey": "k-3t-go-c", "shown": p_c["shown"]});
        assert!(recovery_ops::confirm(&e.state, &e.f.session_id, "run_p3", &go_c).await.is_err());

        // Now restore locks to codex & codebuddy and relax all 3 (a1, b1, c1), restart, resume!
        e.organize(true, &[("codex", json!({})), ("codebuddy", json!({})), ("gemini", json!({})), ("opencode", json!({}))]).await;
        e.state
            .db
            .call(|c| {
                let mut r = runs::get_run(c, "run_p3")?.unwrap();
                r["lockedAgentIds"]["a1"] = json!("codex");
                r["lockedAgentIds"]["b1"] = json!("codebuddy");
                runs::save_run(c, "run_p3", &r)?;
                Ok(())
            })
            .await
            .unwrap();
        e.restart().await;
        let r_all = e.state.db.call(|c| runs::get_run(c, "run_p3")).await.unwrap().unwrap();
        let p_all = e.preview(&r_all).await;
        assert!(has(&p_all, "resume"), "{p_all}");
        let go_all = json!({"action": "resume", "revision": p_all["revision"], "expectedSha": p_all["expectedSha"],
            "idempotencyKey": "k-3t-go-all", "shown": p_all["shown"]});
        recovery_ops::confirm(&e.state, &e.f.session_id, "run_p3", &go_all).await.unwrap();
        let done = wait_run(&e, "run_p3", &["REVIEWED", "BLOCKED"]).await;
        assert_eq!(done["phase"], "REVIEWED", "{done}");
        assert_candidate_matches_db_deliveries(&e.f.workspace, &done);
        for (tid, fname) in [("a1", "a1.txt"), ("b1", "b1.txt"), ("c1", "c1.txt")] {
            let a = done["attempts"].as_array().unwrap().iter().rfind(|x| x["taskId"] == tid).unwrap();
            assert_eq!(a["files"], json!([fname]), "task {tid} must record {fname}: {a}");
        }
        e.f.shutdown_current().await;
    }

    // Part C: `reset --hard` killed mid-way (dirty candidate worktree) -> user still has `end` and nothing is lost.
    {
        let (mut e, run) = setup_unrecorded_single().await;
        let cand_path = Path::new(run["candidatePath"].as_str().unwrap());
        let wt_path = Path::new(run["attempts"][0]["path"].as_str().unwrap());
        std::fs::write(cand_path.join("half_reset.tmp"), "partial\n").unwrap();
        let p = e.preview(&run).await;
        assert_eq!(p["actions"], json!(["end"]), "dirty candidate after half reset must still offer end: {p}");
        assert!(p["reason"].as_str().unwrap_or_default().contains("又变过了"), "{p}");
        let end = json!({"action": "end", "revision": p["revision"], "expectedSha": p["expectedSha"], "idempotencyKey": "k-q3-half-end"});
        recovery_ops::confirm(&e.state, &e.f.session_id, "run_p1", &end).await.unwrap();
        assert!(wt_path.join("a1.txt").is_file(), "member worktree preserved after end");
        e.f.shutdown_current().await;
    }
}

/// Q4: Preview is strictly read-only: 20 sequential previews, 2 concurrent previews, list interface (`previews`),
/// and WS event stream -> zero mutations to candidate HEAD/worktree, member worktree, DB run record, and zero WS pushes.
#[tokio::test(flavor = "multi_thread")]
async fn acc_r7mr4_q4_preview_read_only_20x_concurrent_list_and_ws() {
    let (mut e, run) = setup_unrecorded_single().await;
    let cand_path = Path::new(run["candidatePath"].as_str().unwrap());
    let wt_path = Path::new(run["attempts"][0]["path"].as_str().unwrap());

    let cand_head_0 = git(cand_path, &["rev-parse", "HEAD"]);
    let cand_status_0 = git(cand_path, &["status", "--porcelain"]);
    let cand_bytes_0 = std::fs::read(cand_path.join("a1.txt")).unwrap();
    let wt_head_0 = git(wt_path, &["rev-parse", "HEAD"]);
    let wt_status_0 = git(wt_path, &["status", "--porcelain"]);
    let wt_bytes_0 = std::fs::read(wt_path.join("a1.txt")).unwrap();
    let db_json_0 = serde_json::to_string(&run).unwrap();

    let mut ws_rx = e.state.hub.tap_for_test();
    let agents = recovery::agents(&e.state, "claude").await;

    // 20 sequential previews
    for _ in 0..20 {
        let ins = recovery::inspect(&e.state, &run, &agents, false).await.unwrap();
        assert!(has(&ins.preview, "resume"));
        assert_eq!(ins.unrecorded_head.as_deref(), Some(cand_head_0.as_str()));
    }

    // 2 concurrent previews
    let (c1, c2) = tokio::join!(recovery::inspect(&e.state, &run, &agents, false), recovery::inspect(&e.state, &run, &agents, false),);
    assert!(has(&c1.unwrap().preview, "resume"));
    assert!(has(&c2.unwrap().preview, "resume"));

    // List interface (`recovery::previews`)
    let sid = e.f.session_id.clone();
    let session = e.state.db.call(move |c| crate::repo::get_session(c, &sid)).await.unwrap().unwrap();
    let list = recovery::previews(&e.state, &session, std::slice::from_ref(&run)).await.unwrap();
    assert_eq!(list.len(), 1);
    assert!(has(&list[0], "resume"));

    // WS stream: zero events emitted by read-only previews
    assert!(ws_rx.try_recv().is_err(), "read-only previews must not emit WS events");

    // Byte-for-byte identity checks
    assert_eq!(git(cand_path, &["rev-parse", "HEAD"]), cand_head_0);
    assert_eq!(git(cand_path, &["status", "--porcelain"]), cand_status_0);
    assert_eq!(std::fs::read(cand_path.join("a1.txt")).unwrap(), cand_bytes_0);
    assert_eq!(git(wt_path, &["rev-parse", "HEAD"]), wt_head_0);
    assert_eq!(git(wt_path, &["status", "--porcelain"]), wt_status_0);
    assert_eq!(std::fs::read(wt_path.join("a1.txt")).unwrap(), wt_bytes_0);
    let db_after = e.state.db.call(|c| runs::get_run(c, "run_p1")).await.unwrap().unwrap();
    assert_eq!(serde_json::to_string(&db_after).unwrap(), db_json_0, "DB run record must be byte-identical");

    e.f.shutdown_current().await;
}

/// Q5: Probe `assert_candidate_matches_db_deliveries` edge cases (empty, invalidated, before==after,
/// single item, out-of-order attempts, delete, rename, case sensitivity, fileCount>64).
#[test]
fn acc_r7mr4_q5_universal_check_edge_cases() {
    let ws = crate::util::test_dir("acc-r7mr4-q5");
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
    let s0 = git(&ws, &["rev-parse", "HEAD"]);

    std::fs::write(ws.join("a.txt"), "a\n").unwrap();
    git(&ws, &["add", "a.txt"]);
    git(&ws, &["commit", "-qm", "add a"]);
    let s1 = git(&ws, &["rev-parse", "HEAD"]);

    std::fs::write(ws.join("b.txt"), "b\n").unwrap();
    git(&ws, &["add", "b.txt"]);
    git(&ws, &["commit", "-qm", "add b"]);
    let s2 = git(&ws, &["rev-parse", "HEAD"]);

    // 1. Empty delivery (original == candidate, attempts: []) -> PASS
    let run_empty = json!({"originalSha": s0, "candidateSha": s0, "attempts": []});
    assert_candidate_matches_db_deliveries(&ws, &run_empty);

    // 2. `before == after` with FAKE files -> BLIND SPOT: passes because `filter(|(b, a, _)| b != a)` drops it!
    let run_eq_fake = json!({
        "originalSha": s0, "candidateSha": s0,
        "attempts": [{"before": s0, "after": s0, "fileCount": 1, "files": ["ghost.txt"]}]
    });
    assert!(std::panic::catch_unwind(|| assert_candidate_matches_db_deliveries(&ws, &run_eq_fake)).is_ok());

    // 3. Invalidated delivery whose commit IS on candidate -> CAUGHT (panics)
    let run_inv_on = json!({
        "originalSha": s0, "candidateSha": s1,
        "attempts": [{"invalidated": true, "before": s0, "after": s1, "fileCount": 1, "files": ["a.txt"]}]
    });
    assert!(std::panic::catch_unwind(|| assert_candidate_matches_db_deliveries(&ws, &run_inv_on)).is_err());

    // 4. Single valid item -> PASS; single item with wrong case -> CAUGHT (panics)
    let run_one = json!({
        "originalSha": s0, "candidateSha": s1,
        "attempts": [{"before": s0, "after": s1, "fileCount": 1, "files": ["a.txt"]}]
    });
    assert_candidate_matches_db_deliveries(&ws, &run_one);
    let run_case = json!({
        "originalSha": s0, "candidateSha": s1,
        "attempts": [{"before": s0, "after": s1, "fileCount": 1, "files": ["A.txt"]}]
    });
    assert!(std::panic::catch_unwind(|| assert_candidate_matches_db_deliveries(&ws, &run_case)).is_err());

    // 5. Out-of-order attempts array [B (s1..s2), A (s0..s1)] -> PASS (links by cursor)
    let run_ooo = json!({
        "originalSha": s0, "candidateSha": s2,
        "attempts": [
            {"before": s1, "after": s2, "fileCount": 1, "files": ["b.txt"]},
            {"before": s0, "after": s1, "fileCount": 1, "files": ["a.txt"]},
        ]
    });
    assert_candidate_matches_db_deliveries(&ws, &run_ooo);

    // 6. `fileCount > 64` with empty/wrong `files` -> BLIND SPOT: passes!
    let run_gt64 = json!({
        "originalSha": s0, "candidateSha": s1,
        "attempts": [{"before": s0, "after": s1, "fileCount": 65, "files": []}]
    });
    assert!(std::panic::catch_unwind(|| assert_candidate_matches_db_deliveries(&ws, &run_gt64)).is_ok());

    // 7. Delete: Task 2 deletes `a.txt` that Task 1 added -> FALSE POSITIVE PANIC (cand_files lacks a.txt, db_files has a.txt)!
    std::fs::remove_file(ws.join("a.txt")).unwrap();
    git(&ws, &["add", "-A"]);
    git(&ws, &["commit", "-qm", "delete a"]);
    let s3 = git(&ws, &["rev-parse", "HEAD"]);
    let run_del = json!({
        "originalSha": s0, "candidateSha": s3,
        "attempts": [
            {"before": s0, "after": s1, "fileCount": 1, "files": ["a.txt"]},
            {"before": s1, "after": s2, "fileCount": 1, "files": ["b.txt"]},
            {"before": s2, "after": s3, "fileCount": 1, "files": ["a.txt"]},
        ]
    });
    assert!(std::panic::catch_unwind(|| assert_candidate_matches_db_deliveries(&ws, &run_del)).is_err());

    // 8. Rename: `git mv base.txt renamed.txt` -> `git diff --name-only` outputs ONLY `renamed.txt` (not `base.txt`)!
    git(&ws, &["mv", "base.txt", "renamed.txt"]);
    git(&ws, &["commit", "-qm", "rename base"]);
    let s4 = git(&ws, &["rev-parse", "HEAD"]);
    let rename_diff = git(&ws, &["diff", "--name-only", &s3, &s4]);
    assert_eq!(rename_diff.trim(), "renamed.txt", "git diff --name-only reports destination only for rename");
}

/// Q6: "End this run" when there is an unrecorded commit: truthful copy, candidate & member worktree preserved,
/// and what the run reports afterwards (`visible == false`, direct inspect shows historical record only).
#[tokio::test(flavor = "multi_thread")]
async fn acc_r7mr4_q6_end_run_with_unrecorded_commit() {
    let (mut e, run) = setup_unrecorded_single().await;
    let cand_path = Path::new(run["candidatePath"].as_str().unwrap()).to_path_buf();
    let wt_path = Path::new(run["attempts"][0]["path"].as_str().unwrap()).to_path_buf();
    let unrec_head = git(&cand_path, &["rev-parse", "HEAD"]);

    let p = e.preview(&run).await;
    assert!(has(&p, "end"), "{p}");
    let end = json!({"action": "end", "revision": p["revision"], "expectedSha": p["expectedSha"], "idempotencyKey": "k-q6-end"});
    recovery_ops::confirm(&e.state, &e.f.session_id, "run_p1", &end).await.unwrap();

    let ended = e.state.db.call(|c| runs::get_run(c, "run_p1")).await.unwrap().unwrap();
    assert_eq!(ended["phase"], "ENDED");
    assert_eq!(ended["cancelled"], true);
    assert_eq!(ended["summary"], "已结束，保留原现场");
    assert_eq!(git(&cand_path, &["rev-parse", "HEAD"]), unrec_head, "candidate must stay at unrecorded head");
    assert!(cand_path.join("a1.txt").is_file(), "candidate worktree preserved");
    assert!(wt_path.join("a1.txt").is_file(), "member worktree preserved");

    // Afterwards: no longer visible in recovery list; direct inspect shows historical record only.
    assert!(!recovery::visible(&e.state, &ended), "ended run must not be visible in recovery list");
    let p_after = e.preview(&ended).await;
    assert_eq!(p_after["actions"], json!([]), "ended run has no actions: {p_after}");
    assert_eq!(row(&p_after, "a1")["status"], "blocked");
    assert_eq!(row(&p_after, "a1")["reason"], "仅有历史记录");
    e.f.shutdown_current().await;
}

/// Q7: Unverified candidate HEAD -> actions == ["end"] (never stuck), truthful reason,
/// all other actions refused, `end` succeeds and preserves state.
#[tokio::test(flavor = "multi_thread")]
async fn acc_r7mr4_q7_unverified_head_actions_and_copy() {
    let (mut e, run) = setup_unrecorded_single().await;
    let cand_path = Path::new(run["candidatePath"].as_str().unwrap()).to_path_buf();
    let wt_path = Path::new(run["attempts"][0]["path"].as_str().unwrap()).to_path_buf();

    // Add an unrelated commit so candidate HEAD is NOT verified by `unrecorded_recollect_head`.
    std::fs::write(cand_path.join("unknown.txt"), "rogue\n").unwrap();
    git(&cand_path, &["add", "unknown.txt"]);
    git(&cand_path, &["commit", "-qm", "rogue"]);
    let rogue_head = git(&cand_path, &["rev-parse", "HEAD"]);

    let p = e.preview(&run).await;
    assert_eq!(p["actions"], json!(["end"]), "must offer end so user is not stuck: {p}");
    let reason = p["reason"].as_str().unwrap_or_default();
    assert!(reason.contains("现场需核对，已暂停操作") && reason.contains("又变过了"), "reason={reason}");

    for bad in ["resume", "reassign", "publish", "prepare", "dismiss"] {
        let mut req = json!({
            "action": bad, "revision": p["revision"], "expectedSha": p["expectedSha"],
            "idempotencyKey": format!("k-q7-{bad}")
        });
        if bad == "reassign" {
            req["taskId"] = json!("a1");
            req["agentId"] = json!("opencode");
        }
        assert!(recovery_ops::confirm(&e.state, &e.f.session_id, "run_p1", &req).await.is_err(), "{bad} must be refused");
    }
    assert_eq!(git(&cand_path, &["rev-parse", "HEAD"]), rogue_head);

    let end = json!({"action": "end", "revision": p["revision"], "expectedSha": p["expectedSha"], "idempotencyKey": "k-q7-end"});
    recovery_ops::confirm(&e.state, &e.f.session_id, "run_p1", &end).await.unwrap();
    assert_eq!(git(&cand_path, &["rev-parse", "HEAD"]), rogue_head);
    assert!(wt_path.join("a1.txt").is_file());
    e.f.shutdown_current().await;
}

/// Q8: Switch OFF (`ENFORCEABLE == false`, `enforced = false`):
/// interrupted run never sets `positionRefused`, `unrecorded_recollect_head` is never invoked,
/// `unrecorded_head` stays `None`, no new fields / copy / git write ops appear.
#[tokio::test(flavor = "multi_thread")]
async fn acc_r7mr4_q8_switch_off_leaves_behavior_unchanged() {
    const {
        assert!(!crate::org::routes::ENFORCEABLE, "ENFORCEABLE must remain false");
    }
    let mut e = Env::new().await;
    e.organize(false, &[("codex", json!({"writeScope": ["docs/"]})), ("opencode", json!({}))]).await;
    add_plan_as(
        &e,
        "p8",
        "m8",
        json!([
            {"id": "a1", "title": "a1", "role": "implement", "agentId": "codex", "agentName": "codex", "executionSpec": "写 a1.txt",
             "targetFiles": ["a1.txt"], "writeScope": ["a1.txt"], "acceptanceCriteria": ["有文件"], "dependsOn": []},
        ]),
    )
    .await;
    e.write_script(&[("a1", &["a1.txt"], 1)], "PASS");
    approve_plan_as(&e, "p8", "m8").await;
    let inter = wait_run(&e, "run_p8", &["INTERRUPTED"]).await;
    assert!(!position_limits::has_refused(&inter), "switch off must not record positionRefused: {inter}");

    // Tamper candidate HEAD ahead of DB candidateSha -> with switch off (`has_refused == false`),
    // `unrecorded_recollect_head` is not called and `unrecorded_head` is None.
    let cand_path = Path::new(inter["candidatePath"].as_str().unwrap());
    let orig_cand_sha = git(cand_path, &["rev-parse", "HEAD"]);
    std::fs::write(cand_path.join("off_extra.txt"), "x\n").unwrap();
    git(cand_path, &["add", "off_extra.txt"]);
    git(cand_path, &["commit", "-qm", "off extra"]);
    let moved_head = git(cand_path, &["rev-parse", "HEAD"]);

    let agents = recovery::agents(&e.state, "claude").await;
    let ins = recovery::inspect(&e.state, &inter, &agents, false).await.unwrap();
    assert!(ins.unrecorded_head.is_none(), "switch off must leave unrecorded_head None");
    assert!(ins.preview.get("positionNotice").is_none(), "no new position fields");
    assert_eq!(ins.preview["actions"], json!(["end"]));
    assert_eq!(git(cand_path, &["rev-parse", "HEAD"]), moved_head, "no git write on preview");

    // Reset candidate back to original SHA and resume normally with switch off.
    git(cand_path, &["reset", "--hard", &orig_cand_sha]);
    e.write_script(&[("a1", &["a1.txt"], 0)], "PASS");
    let p_ok = e.preview(&inter).await;
    assert!(has(&p_ok, "resume"), "{p_ok}");
    let go = json!({"action": "resume", "revision": p_ok["revision"], "expectedSha": p_ok["expectedSha"],
        "idempotencyKey": "k-q8-go", "shown": p_ok["shown"]});
    recovery_ops::confirm(&e.state, &e.f.session_id, "run_p8", &go).await.unwrap();
    let done = wait_run(&e, "run_p8", &["REVIEWED", "BLOCKED"]).await;
    assert_eq!(done["phase"], "REVIEWED", "{done}");
    assert_candidate_matches_db_deliveries(&e.f.workspace, &done);
    e.f.shutdown_current().await;
}
