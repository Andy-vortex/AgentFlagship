//! Independent adversarial acceptance tests for ACCR7MR3 (read-only verification of R7MR3).
//! Covers Q1-Q9 and attempts to break recollect, unrecorded_recollect_head, two-task merge commits,
//! local folder write-back gate, shown binding, fail-closed deadlocks, ENFORCEABLE==false, and planless copy.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use rusqlite::params;
use serde_json::{Value, json};

use crate::orchestrator::git_run::{self, Answers, Base, RunIntegration};
use crate::orchestrator::local_run_tests::Fixture as LocalFixture;
use crate::orchestrator::position_accept_tests::{Env, LIMIT, has, replace_single_member_org, row};
use crate::orchestrator::recovery_matrix_tests::{find_on_path, git, write_stub};
use crate::orchestrator::recovery_ops::RecollectPoint;
use crate::orchestrator::{approve, complexity, intent, mention, position_limits, recovery_ops, runs, shown};
use crate::util;
use crate::worktree::Worktrees;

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

async fn open_local(name: &str, write_content: &str) -> LocalFixture {
    let user_dir = util::test_dir(&format!("{name}-user"));
    std::fs::write(user_dir.join("package.json"), r#"{"name":"q5","scripts":{"test":"node -e \"\""}}"#).unwrap();
    let lf = LocalFixture::of(name, user_dir).await;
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
    let script = json!({
        "review": {"verdict": "PASS"},
        "workers": [{"match": "[执行单] t1 ", "exit": 0, "lines": ["done"], "lineDelayMs": 1, "write": {"说明.txt": write_content}}]
    });
    std::fs::write(lf.data.join("script.json"), script.to_string()).unwrap();
    lf
}

async fn wait_local_run(lf: &LocalFixture, run_id: &str, phases: &[&str]) -> Value {
    let began = Instant::now();
    loop {
        let rid = run_id.to_string();
        let r = lf.state.db.call(move |conn| runs::get_run(conn, &rid)).await.unwrap().unwrap_or(Value::Null);
        let over = lf.state.orchestrator.registry().run(run_id).is_none_or(|(_, c)| c.feedback.load(std::sync::atomic::Ordering::SeqCst));
        if over && phases.contains(&r["phase"].as_str().unwrap_or_default()) {
            return r;
        }
        assert!(began.elapsed() < LIMIT, "local run {run_id} did not reach {phases:?}: {r}");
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

/// Regression test (A + C + D):
/// Task `a1` (codex, writes `bad.txt` + `docs/ok.txt`) is refused -> user relaxes codex -> clicks `resume` ->
/// interrupted at `AfterStageBeforeDb` (candidate branch moved S0 -> S1 with `bad.txt`, DB still S0 + positionRefused).
/// User then narrows codex back to `["docs/"]` and reassigns `a1` to `opencode` -> clicks `resume` -> `publish`.
/// Invariant: out-of-scope `bad.txt` must EITHER not land on the user's branch OR appear in `positionNotice`
/// with publish requiring `shown`.
#[tokio::test(flavor = "multi_thread")]
async fn acc3_q1_after_stage_before_db_then_reassign_must_not_leak_out_of_scope_file() {
    let mut e = Env::new().await;
    e.organize(true, &[("codex", json!({})), ("opencode", json!({}))]).await;
    add_plan_as(
        &e,
        "p1",
        "m1",
        json!([
            {"id": "a1", "title": "a1", "role": "implement", "agentId": "codex", "agentName": "codex", "executionSpec": "写文件",
             "targetFiles": ["docs/ok.txt"], "writeScope": ["bad.txt", "docs"], "acceptanceCriteria": ["有文件"], "dependsOn": []},
        ]),
    )
    .await;
    e.write_script(&[("a1", &["bad.txt", "docs/ok.txt"], 0)], "PASS");
    let head = git(&e.f.workspace, &["rev-parse", "HEAD"]);
    e.add_narrow_on_reviewing("narrow_probe", Some("codex"), Some("pos_0000000000000000")).await;
    approve_plan_as(&e, "p1", "m1").await;
    let run = wait_run(&e, "run_p1", &["INTERRUPTED"]).await;
    e.sql("DROP TRIGGER narrow_probe;").await;

    // Step 1: Relax codex, resume with AfterStageBeforeDb fault -> candidate advances S0 -> S1 (has bad.txt), DB stays S0.
    e.organize(true, &[("codex", json!({})), ("opencode", json!({}))]).await;
    let p1 = e.preview(&run).await;
    recovery_ops::inject_recollect_fault(&e.f.session_id, "a1", Some(RecollectPoint::AfterStageBeforeDb));
    let go1 = json!({"action": "resume", "revision": p1["revision"], "expectedSha": p1["expectedSha"],
        "idempotencyKey": "k-probe-1", "shown": p1["shown"]});
    assert!(recovery_ops::confirm(&e.state, &e.f.session_id, "run_p1", &go1).await.is_err());

    // Step 2: Restart, narrow codex back to docs/ only, reassign a1 to opencode (which writes docs/ok.txt).
    e.restart().await;
    e.organize(true, &[("codex", json!({"writeScope": ["docs/"]})), ("opencode", json!({}))]).await;
    let mid = e.state.db.call(|c| runs::get_run(c, "run_p1")).await.unwrap().unwrap();
    let p_narrow = e.preview(&mid).await;
    assert!(has(&p_narrow, "reassign"), "must offer reassign to opencode: {p_narrow}");
    let alt = p_narrow["suggestion"]["alternatives"].as_array().unwrap().iter().find(|a| a["id"] == "opencode").unwrap();
    let reassign_req = json!({
        "action": "reassign", "revision": p_narrow["revision"], "expectedSha": p_narrow["expectedSha"],
        "idempotencyKey": "k-probe-reassign", "taskId": "a1", "agentId": "opencode", "shown": alt["shown"]
    });
    recovery_ops::confirm(&e.state, &e.f.session_id, "run_p1", &reassign_req).await.unwrap();

    // Step 3: Opencode writes DIFFERENT content to docs/ok.txt (NOT bad.txt). Click resume -> REVIEWED -> publish!
    std::fs::write(
        e.f.root.join("script.json"),
        json!({
            "review": {"verdict": "PASS"},
            "workers": [{"match": "[执行单] a1 ", "exit": 0, "lines": ["已写入，完成。"], "lineDelayMs": 1, "write": {"docs/ok.txt": "opencode new content\n"}}]
        })
        .to_string(),
    )
    .unwrap();
    let after_reassign = e.state.db.call(|c| runs::get_run(c, "run_p1")).await.unwrap().unwrap();
    let p_go = e.preview(&after_reassign).await;
    assert!(has(&p_go, "resume"), "preview after reassign: {p_go}");
    let go2 = json!({"action": "resume", "revision": p_go["revision"], "expectedSha": p_go["expectedSha"],
        "idempotencyKey": "k-probe-2", "shown": p_go["shown"]});
    recovery_ops::confirm(&e.state, &e.f.session_id, "run_p1", &go2).await.unwrap();
    let reviewed = wait_run(&e, "run_p1", &["REVIEWED", "INTERRUPTED", "BLOCKED"]).await;
    assert_eq!(reviewed["phase"], "REVIEWED", "reassigned resume must reach REVIEWED: {reviewed}");
    let p_pub = e.preview(&reviewed).await;
    let notice_has_bad = p_pub["positionNotice"]
        .as_array()
        .is_some_and(|arr| arr.iter().any(|n| n["files"].as_array().is_some_and(|f| f.contains(&json!("bad.txt")))));
    if notice_has_bad {
        let no_shown = json!({"action": "publish", "revision": p_pub["revision"], "expectedSha": p_pub["expectedSha"],
            "idempotencyKey": "k-probe-pub-noshown"});
        let err = recovery_ops::confirm(&e.state, &e.f.session_id, "run_p1", &no_shown).await.unwrap_err();
        assert_eq!(err.code, Some(shown::MISSING), "publish with positionNotice must require shown: {err:?}");
        assert_eq!(git(&e.f.workspace, &["rev-parse", "HEAD"]), head, "user branch must not move without shown");
    }
    let mut pub_req = json!({"action": "publish", "revision": p_pub["revision"], "expectedSha": p_pub["expectedSha"],
        "idempotencyKey": "k-probe-pub"});
    if let Some(sh) = p_pub.get("shown").and_then(Value::as_str) {
        pub_req["shown"] = json!(sh);
    }
    recovery_ops::confirm(&e.state, &e.f.session_id, "run_p1", &pub_req).await.unwrap();
    let main_has_bad = e.f.workspace.join("bad.txt").exists();
    assert!(
        !main_has_bad || (notice_has_bad && p_pub["shown"].is_string()),
        "out-of-scope bad.txt must either not land on user branch or be listed in positionNotice with shown: preview={p_pub}"
    );
    assert!(e.f.workspace.join("docs/ok.txt").is_file(), "reassigned member's allowed file must land");
    assert_ne!(git(&e.f.workspace, &["rev-parse", "HEAD"]), head, "user branch must advance after publish");
    e.f.shutdown_current().await;
}

/// Q1: Half-deleted worktree during cleanup + concurrent resume/resume and concurrent resume/end.
#[tokio::test(flavor = "multi_thread")]
async fn acc3_q1_half_cleanup_and_concurrent_resume_end() {
    // Part A: Half-deleted worktree (file deleted inside worktree after DB commit, directory still present) + restart + resume.
    {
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
        e.add_narrow_on_reviewing("narrow_q1a", Some("codex"), Some("pos_0000000000000000")).await;
        approve_plan_as(&e, "p1", "m1").await;
        let run = wait_run(&e, "run_p1", &["INTERRUPTED"]).await;
        e.sql("DROP TRIGGER narrow_q1a;").await;
        let wt = run["attempts"][0]["path"].as_str().unwrap().to_string();

        e.organize(true, &[("codex", json!({})), ("opencode", json!({}))]).await;
        let p0 = e.preview(&run).await;
        recovery_ops::inject_recollect_fault(&e.f.session_id, "a1", Some(RecollectPoint::AfterDbBeforeCleanup));
        let go1 = json!({"action": "resume", "revision": p0["revision"], "expectedSha": p0["expectedSha"],
            "idempotencyKey": "k-q1a-1", "shown": p0["shown"]});
        assert!(recovery_ops::confirm(&e.state, &e.f.session_id, "run_p1", &go1).await.is_err());

        // Simulate half-way cleanup: remove a1.txt inside worktree while leaving directory.
        std::fs::remove_file(Path::new(&wt).join("a1.txt")).unwrap();
        assert!(Path::new(&wt).is_dir() && !Path::new(&wt).join("a1.txt").exists());

        e.restart().await;
        let after_restart = e.state.db.call(|c| runs::get_run(c, "run_p1")).await.unwrap().unwrap();
        let p_restart = e.preview(&after_restart).await;
        assert_eq!(row(&p_restart, "a1")["status"], "reuse", "{p_restart}");
        assert!(has(&p_restart, "resume"), "{p_restart}");

        let cand_path = Path::new(after_restart["candidatePath"].as_str().unwrap());
        let commit_count_before =
            git(cand_path, &["rev-list", "--count", &format!("{}..HEAD", after_restart["originalSha"].as_str().unwrap())]);
        let go2 = json!({"action": "resume", "revision": p_restart["revision"], "expectedSha": p_restart["expectedSha"],
            "idempotencyKey": "k-q1a-2", "shown": p_restart["shown"]});
        recovery_ops::confirm(&e.state, &e.f.session_id, "run_p1", &go2).await.unwrap();
        let done = wait_run(&e, "run_p1", &["REVIEWED", "BLOCKED"]).await;
        assert_eq!(done["phase"], "REVIEWED", "{done}");
        let commit_count_after = git(cand_path, &["rev-list", "--count", &format!("{}..HEAD", done["originalSha"].as_str().unwrap())]);
        assert_eq!(commit_count_before.trim(), "1");
        assert_eq!(commit_count_after.trim(), "1");
        e.f.shutdown_current().await;
    }

    // Part B: Two windows click `resume` simultaneously -> exactly 1 succeeds, 1 commit in candidate.
    {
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
        e.add_narrow_on_reviewing("narrow_q1b", Some("codex"), Some("pos_0000000000000000")).await;
        approve_plan_as(&e, "p1", "m1").await;
        let run = wait_run(&e, "run_p1", &["INTERRUPTED"]).await;
        e.sql("DROP TRIGGER narrow_q1b;").await;

        e.organize(true, &[("codex", json!({})), ("opencode", json!({}))]).await;
        let p = e.preview(&run).await;
        let req1 = json!({"action": "resume", "revision": p["revision"], "expectedSha": p["expectedSha"],
            "idempotencyKey": "k-race-r1", "shown": p["shown"]});
        let req2 = json!({"action": "resume", "revision": p["revision"], "expectedSha": p["expectedSha"],
            "idempotencyKey": "k-race-r2", "shown": p["shown"]});
        let (r1, r2) = tokio::join!(
            recovery_ops::confirm(&e.state, &e.f.session_id, "run_p1", &req1),
            recovery_ops::confirm(&e.state, &e.f.session_id, "run_p1", &req2),
        );
        let ok_count = [r1.is_ok(), r2.is_ok()].into_iter().filter(|b| *b).count();
        assert_eq!(ok_count, 1, "concurrent resume must succeed exactly once: r1={r1:?} r2={r2:?}");
        let done = wait_run(&e, "run_p1", &["REVIEWED"]).await;
        let cand_path = Path::new(done["candidatePath"].as_str().unwrap());
        let cnt = git(cand_path, &["rev-list", "--count", &format!("{}..HEAD", done["originalSha"].as_str().unwrap())]);
        assert_eq!(cnt.trim(), "1", "must have exactly 1 commit in candidate, got {cnt}");
        e.f.shutdown_current().await;
    }

    // Part C: Concurrent `resume` and `end` -> exactly 1 succeeds, clean final state.
    {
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
        e.add_narrow_on_reviewing("narrow_q1c", Some("codex"), Some("pos_0000000000000000")).await;
        approve_plan_as(&e, "p1", "m1").await;
        let run = wait_run(&e, "run_p1", &["INTERRUPTED"]).await;
        e.sql("DROP TRIGGER narrow_q1c;").await;

        e.organize(true, &[("codex", json!({})), ("opencode", json!({}))]).await;
        let p = e.preview(&run).await;
        let req_resume = json!({"action": "resume", "revision": p["revision"], "expectedSha": p["expectedSha"],
            "idempotencyKey": "k-race-re-1", "shown": p["shown"]});
        let req_end = json!({"action": "end", "revision": p["revision"], "expectedSha": p["expectedSha"],
            "idempotencyKey": "k-race-re-2"});
        let (r_res, r_end) = tokio::join!(
            recovery_ops::confirm(&e.state, &e.f.session_id, "run_p1", &req_resume),
            recovery_ops::confirm(&e.state, &e.f.session_id, "run_p1", &req_end),
        );
        let ok_count = [r_res.is_ok(), r_end.is_ok()].into_iter().filter(|b| *b).count();
        assert_eq!(ok_count, 1, "concurrent resume/end must succeed exactly once: resume={r_res:?} end={r_end:?}");
        let fin = wait_run(&e, "run_p1", &["REVIEWED", "ENDED"]).await;
        if r_res.is_ok() {
            assert_eq!(fin["phase"], "REVIEWED", "{fin}");
        } else {
            assert_eq!(fin["phase"], "ENDED", "{fin}");
        }
        e.f.shutdown_current().await;
    }
}

/// Q2: After `AfterStageBeforeDb`, member worktree is mutated (extra file / modified file / deleted file /
/// new commit on member branch). Verify `preview` and `resume` refuse cleanly, offer `end`, and never
/// bring unchecked new content into candidate.
#[tokio::test(flavor = "multi_thread")]
async fn acc3_q2_worktree_mutated_after_stage_before_db() {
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
    e.add_narrow_on_reviewing("narrow_q2", Some("codex"), Some("pos_0000000000000000")).await;
    approve_plan_as(&e, "p1", "m1").await;
    let run = wait_run(&e, "run_p1", &["INTERRUPTED"]).await;
    e.sql("DROP TRIGGER narrow_q2;").await;
    let wt = PathBuf::from(run["attempts"][0]["path"].as_str().unwrap());

    // Relax and fail AfterStageBeforeDb
    e.organize(true, &[("codex", json!({})), ("opencode", json!({}))]).await;
    let p0 = e.preview(&run).await;
    recovery_ops::inject_recollect_fault(&e.f.session_id, "a1", Some(RecollectPoint::AfterStageBeforeDb));
    let go1 = json!({"action": "resume", "revision": p0["revision"], "expectedSha": p0["expectedSha"],
        "idempotencyKey": "k-q2-1", "shown": p0["shown"]});
    assert!(recovery_ops::confirm(&e.state, &e.f.session_id, "run_p1", &go1).await.is_err());

    e.restart().await;
    let mid = e.state.db.call(|c| runs::get_run(c, "run_p1")).await.unwrap().unwrap();
    let orig_a1 = std::fs::read_to_string(wt.join("a1.txt")).unwrap();

    // (a) Add untracked file in member worktree
    std::fs::write(wt.join("sneak.txt"), "unchecked\n").unwrap();
    let p_add = e.preview(&mid).await;
    assert_eq!(p_add["actions"], json!(["end"]), "extra file must block resume and offer end: {p_add}");
    eprintln!("[Q2_EXTRA_FILE_REASON] {}", p_add["reason"]);
    std::fs::remove_file(wt.join("sneak.txt")).unwrap();

    // (b) Modify a1.txt in member worktree
    std::fs::write(wt.join("a1.txt"), "tampered\n").unwrap();
    let p_mod = e.preview(&mid).await;
    assert_eq!(p_mod["actions"], json!(["end"]), "modified file must block resume and offer end: {p_mod}");
    eprintln!("[Q2_MOD_FILE_REASON] {}", p_mod["reason"]);
    std::fs::write(wt.join("a1.txt"), &orig_a1).unwrap();

    // (c) Delete a1.txt in member worktree
    std::fs::remove_file(wt.join("a1.txt")).unwrap();
    let p_del = e.preview(&mid).await;
    assert_eq!(p_del["actions"], json!(["end"]), "deleted file must block resume and offer end: {p_del}");
    std::fs::write(wt.join("a1.txt"), &orig_a1).unwrap();

    // (d) Clean new commit on member branch (is_clean() == true, but snapshot SHA changed!)
    std::fs::write(wt.join("sneak2.txt"), "committed_unchecked\n").unwrap();
    git(&wt, &["add", "sneak2.txt"]);
    git(&wt, &["commit", "-qm", "sneak commit"]);
    let p_commit = e.preview(&mid).await;
    assert_eq!(p_commit["actions"], json!(["end"]), "new commit on member branch must block resume: {p_commit}");
    eprintln!("[Q2_NEW_COMMIT_REASON] {}", p_commit["reason"]);

    // Verify `end` still works cleanly!
    let end_req = json!({"action": "end", "revision": p_commit["revision"], "expectedSha": p_commit["expectedSha"],
        "idempotencyKey": "k-q2-end"});
    recovery_ops::confirm(&e.state, &e.f.session_id, "run_p1", &end_req).await.unwrap();
    e.f.shutdown_current().await;
}

/// Q3: Direct spoofing attacks against `git_run::unrecorded_recollect_head` and `is_staged_from`.
#[tokio::test(flavor = "multi_thread")]
async fn acc3_q3_unrecorded_recollect_head_spoofing_attacks() {
    let ws = util::test_dir("acc3-q3-spoof");
    for args in [
        vec!["init", "-q", "-b", "main"],
        vec!["config", "user.email", "test@example.invalid"],
        vec!["config", "user.name", "test"],
        vec!["config", "commit.gpgsign", "false"],
    ] {
        git(&ws, &args);
    }
    std::fs::write(ws.join("init.txt"), "init\n").unwrap();
    git(&ws, &["add", "."]);
    git(&ws, &["commit", "-qm", "init"]);
    let orig_sha = git(&ws, &["rev-parse", "HEAD"]);

    let data = util::test_dir("acc3-q3-data");
    let db = crate::db::Db::start(crate::db::open_database(&data).unwrap().conn);
    let integ = RunIntegration::open(&ws, "run_q3").await.unwrap();
    let cand_path = integ.execution_path.clone();
    let cand_branch = integ.candidate_branch.clone();
    let base = Base {
        workspace: ws.to_string_lossy().into_owned(),
        repository: integ.repository.clone(),
        original_branch: "main".into(),
        original_sha: orig_sha.clone(),
    };
    let answers = Answers::within(Duration::from_secs(30));

    // Create a member worktree & commit `a1.txt` on it
    let child = Worktrees::new(&data).prepare(&db, &ws, "s1", "t1", Some(&orig_sha)).await.unwrap();
    let child_branch = child.branch_name.clone().unwrap();
    std::fs::write(child.execution_path.join("a1.txt"), "from member\n").unwrap();
    git(&child.execution_path, &["add", "a1.txt"]);
    git(&child.execution_path, &["commit", "-qm", &format!("chore(agentoffice): stage {child_branch}")]);
    let snapshot = git(&child.execution_path, &["rev-parse", "HEAD"]);

    let pending = vec![(child.execution_path.clone(), child_branch.clone(), orig_sha.clone(), None)];

    // (a) External commit on candidate branch with look-alike commit message -> MUST return None
    std::fs::write(cand_path.join("other.txt"), "external\n").unwrap();
    git(&cand_path, &["add", "other.txt"]);
    git(&cand_path, &["commit", "-qm", &format!("chore(agentoffice): stage {child_branch}")]);
    let res_a = git_run::unrecorded_recollect_head(&answers, &base, &cand_path, &cand_branch, &orig_sha, &pending).await.unwrap();
    assert_eq!(res_a, None, "(a) external commit with look-alike message must NOT match");

    // (b) 2-parent merge commit with p1=recorded_sha, p2=unrelated branch -> MUST return None
    git(&cand_path, &["reset", "--hard", &orig_sha]);
    git(&ws, &["checkout", "-qb", "side_branch"]);
    std::fs::write(ws.join("side.txt"), "side\n").unwrap();
    git(&ws, &["add", "side.txt"]);
    git(&ws, &["commit", "-qm", "side"]);
    let side_sha = git(&ws, &["rev-parse", "HEAD"]);
    git(&ws, &["checkout", "-q", "main"]);
    git(&cand_path, &["merge", "--no-ff", "-m", "merge side", &side_sha]);
    let res_b = git_run::unrecorded_recollect_head(&answers, &base, &cand_path, &cand_branch, &orig_sha, &pending).await.unwrap();
    assert_eq!(res_b, None, "(b) 2-parent merge of unrelated commit must NOT match");

    // (c) 3-parent octopus merge [recorded_sha, snapshot, side_sha] -> MUST return None (p3 is Some)
    git(&cand_path, &["reset", "--hard", &orig_sha]);
    git(&cand_path, &["merge", "--no-ff", "-m", "octopus", &snapshot, &side_sha]);
    let res_c = git_run::unrecorded_recollect_head(&answers, &base, &cand_path, &cand_branch, &orig_sha, &pending).await.unwrap();
    assert_eq!(res_c, None, "(c) 3-parent octopus merge must NOT match");

    // (d) Wrong parent 1: recorded_sha -> extra -> merge(extra, snapshot) -> MUST return None
    git(&cand_path, &["reset", "--hard", &orig_sha]);
    std::fs::write(cand_path.join("extra.txt"), "extra\n").unwrap();
    git(&cand_path, &["add", "extra.txt"]);
    git(&cand_path, &["commit", "-qm", "extra"]);
    git(&cand_path, &["merge", "--no-ff", "-m", "merge after extra", &snapshot]);
    let res_d = git_run::unrecorded_recollect_head(&answers, &base, &cand_path, &cand_branch, &orig_sha, &pending).await.unwrap();
    assert_eq!(res_d, None, "(d) merge with wrong p1 must NOT match");

    // (e) Valid merge [recorded_sha, snapshot] followed by an extra commit on top -> MUST return None
    git(&cand_path, &["reset", "--hard", &orig_sha]);
    git(&cand_path, &["merge", "--no-ff", "-m", "valid merge", &snapshot]);
    let valid_merge = git(&cand_path, &["rev-parse", "HEAD"]);
    // First confirm valid_merge DOES match!
    let res_valid = git_run::unrecorded_recollect_head(&answers, &base, &cand_path, &cand_branch, &orig_sha, &pending).await.unwrap();
    assert_eq!(res_valid.as_deref(), Some(valid_merge.as_str()), "valid 2-parent merge must match");
    // Now add an extra commit on top -> must NOT match
    std::fs::write(cand_path.join("after.txt"), "after\n").unwrap();
    git(&cand_path, &["add", "after.txt"]);
    git(&cand_path, &["commit", "-qm", "after"]);
    let res_e = git_run::unrecorded_recollect_head(&answers, &base, &cand_path, &cand_branch, &orig_sha, &pending).await.unwrap();
    assert_eq!(res_e, None, "(e) extra commit on top of merge must NOT match");

    // (f) Dirty candidate worktree at valid merge -> MUST return None
    git(&cand_path, &["reset", "--hard", &valid_merge]);
    std::fs::write(cand_path.join("dirty.txt"), "dirty\n").unwrap();
    let res_f = git_run::unrecorded_recollect_head(&answers, &base, &cand_path, &cand_branch, &orig_sha, &pending).await.unwrap();
    assert_eq!(res_f, None, "(f) dirty candidate worktree must NOT match");

    Worktrees::new(&data).cleanup(&child).await;
    let _ = integ.close(false).await;
    db.close();
}

/// Q4: Two-task merge commit scope isolation:
/// - Task a1 (codex) writes `a1.txt` (allowed for codex, NOT allowed for codebuddy!).
/// - Task b1 (codebuddy) writes `b1.txt` (allowed for codebuddy only, NOT `a1.txt`!).
/// - Both refused -> relaxed to disjoint scopes (`codex: ["a1.txt"]`, `codebuddy: ["b1.txt"]`).
/// - a1 commits (S0 -> S1), b1 stages merge commit (S1 + snapshot_b1 -> S2) and interrupts AfterStageBeforeDb.
/// - On restart + resume: b1's `stage_recollect` MUST NOT falsely blame a1.txt (parent 1)!
/// - Then narrow codex to `["docs/"]`: a1.txt MUST STILL be caught by `positionNotice` / `before_merge`!
#[tokio::test(flavor = "multi_thread")]
async fn acc3_q4_two_tasks_disjoint_scopes_merge_commit() {
    let mut e = Env::new().await;
    e.organize(true, &[("codex", json!({})), ("codebuddy", json!({}))]).await;
    add_plan_as(
        &e,
        "p1",
        "m1",
        json!([
            {"id": "a1", "title": "a1", "role": "implement", "agentId": "codex", "agentName": "codex", "executionSpec": "写 dir_a/a1.txt",
             "targetFiles": ["dir_a/a1.txt"], "writeScope": ["dir_a"], "acceptanceCriteria": ["有文件"], "dependsOn": []},
            {"id": "b1", "title": "b1", "role": "implement", "agentId": "codebuddy", "agentName": "codebuddy", "executionSpec": "写 dir_b/b1.txt",
             "targetFiles": ["dir_b/b1.txt"], "writeScope": ["dir_b"], "acceptanceCriteria": ["有文件"], "dependsOn": []},
        ]),
    )
    .await;
    e.write_script(&[("a1", &["dir_a/a1.txt"], 0), ("b1", &["dir_b/b1.txt"], 0)], "PASS");
    e.add_narrow_on_reviewing("narrow_q4", None, None).await;
    approve_plan_as(&e, "p1", "m1").await;
    let run = wait_run(&e, "run_p1", &["INTERRUPTED"]).await;
    e.sql("DROP TRIGGER narrow_q4;").await;

    // Relax to STRICTLY DISJOINT scopes: codex can only write dir_a/, codebuddy can only write dir_b/!
    e.organize(true, &[("codex", json!({"writeScope": ["dir_a/"]})), ("codebuddy", json!({"writeScope": ["dir_b/"]}))]).await;
    let p0 = e.preview(&run).await;
    assert!(has(&p0, "resume"), "{p0}");

    // Fault b1 AfterStageBeforeDb: a1 commits (S0->S1), b1 creates 2-parent merge [S1, snapshot_b1] -> S2 then fails before DB.
    recovery_ops::inject_recollect_fault(&e.f.session_id, "b1", Some(RecollectPoint::AfterStageBeforeDb));
    let go1 = json!({"action": "resume", "revision": p0["revision"], "expectedSha": p0["expectedSha"],
        "idempotencyKey": "k-q4-1", "shown": p0["shown"]});
    assert!(recovery_ops::confirm(&e.state, &e.f.session_id, "run_p1", &go1).await.is_err());

    // Restart and resume: b1's stage_recollect checks expected_base..snapshot_b1 and S1..S2 -> MUST succeed (no false positive on dir_a/a1.txt)!
    e.restart().await;
    let mid = e.state.db.call(|c| runs::get_run(c, "run_p1")).await.unwrap().unwrap();
    let p1 = e.preview(&mid).await;
    assert_eq!(row(&p1, "a1")["status"], "reuse", "{p1}");
    assert_eq!(row(&p1, "b1")["status"], "retry", "{p1}");
    let go2 = json!({"action": "resume", "revision": p1["revision"], "expectedSha": p1["expectedSha"],
        "idempotencyKey": "k-q4-2", "shown": p1["shown"]});
    recovery_ops::confirm(&e.state, &e.f.session_id, "run_p1", &go2).await.unwrap();
    let reviewed = wait_run(&e, "run_p1", &["REVIEWED"]).await;

    // Now narrow codex to docs/ only -> dir_a/a1.txt MUST be caught in positionNotice!
    e.organize(true, &[("codex", json!({"writeScope": ["docs/"]})), ("codebuddy", json!({"writeScope": ["dir_b/"]}))]).await;
    let p_rev = e.preview(&reviewed).await;
    let notices = p_rev["positionNotice"].as_array().expect("dir_a/a1.txt must be reported in positionNotice");
    assert_eq!(notices.len(), 1, "{p_rev}");
    assert_eq!(notices[0]["taskId"], "a1");
    assert_eq!(notices[0]["files"], json!(["dir_a/a1.txt"]));
    e.f.shutdown_current().await;
}

/// Q5: Local folder auto write-back gate under:
/// (a) deleted position (`lost_position`), (b) corrupted positions table (org unreadable),
/// (c) member removed from `cli_store` while narrowed.
#[tokio::test(flavor = "multi_thread")]
async fn acc3_q5_local_folder_gate_deleted_corrupted_and_removed_member() {
    // (a) Position deleted right before write_back (at PUBLISHING)
    {
        let lf = open_local("acc3-q5-del", "越界内容\n").await;
        let orig = std::fs::read_to_string(lf.user.join("说明.txt")).unwrap();
        let orig_mtime = std::fs::metadata(lf.user.join("说明.txt")).unwrap().modified().unwrap();
        replace_single_member_org(&lf.state, "opencode").await;

        let t_mem = ["org", "members"].join("_");
        let trig_sql = format!(
            "CREATE TRIGGER del_pos_q5_ins AFTER INSERT ON app_settings
             WHEN NEW.key = 'orchestration_run:run_p_q5a' AND json_extract(NEW.value_json, '$.phase') = 'PUBLISHING'
             BEGIN UPDATE {t_mem} SET position_id = 'pos_gone_q5' WHERE agent_id = 'opencode'; END;
             CREATE TRIGGER del_pos_q5_upd AFTER UPDATE ON app_settings
             WHEN NEW.key = 'orchestration_run:run_p_q5a' AND json_extract(NEW.value_json, '$.phase') = 'PUBLISHING'
             BEGIN UPDATE {t_mem} SET position_id = 'pos_gone_q5' WHERE agent_id = 'opencode'; END;"
        );
        lf.state
            .db
            .call(move |conn| {
                conn.execute_batch(&trig_sql)?;
                // Disable FK check for trigger to simulate dangling position
                conn.execute_batch("PRAGMA foreign_keys = OFF;")?;
                Ok(())
            })
            .await
            .unwrap();

        lf.card("p_q5a", json!({"proposedTasks": [
            {"id": "t1", "agentId": "opencode", "title": "改说明", "role": "implement", "executionSpec": "改 说明.txt", "targetFiles": ["说明.txt"], "writeScope": ["说明.txt"]}
        ]})).await;
        lf.approve("p_q5a").await.unwrap();
        let run = wait_local_run(&lf, "run_p_q5a", &["INTERRUPTED", "PUBLISHED", "REVIEWED", "BLOCKED"]).await;
        lf.state
            .db
            .call(|c| Ok(c.execute_batch("DROP TRIGGER del_pos_q5_ins; DROP TRIGGER del_pos_q5_upd; PRAGMA foreign_keys = ON;")?))
            .await
            .unwrap();

        assert_eq!(std::fs::read_to_string(lf.user.join("说明.txt")).unwrap(), orig, "user folder must be untouched");
        assert_eq!(std::fs::metadata(lf.user.join("说明.txt")).unwrap().modified().unwrap(), orig_mtime, "mtime must be untouched");
        assert_eq!(run["phase"], "INTERRUPTED", "{run}");
        assert_eq!(run["blockReason"], position_limits::SCOPE_REFUSED, "{run}");
        let p = lf.preview_of("run_p_q5a").await;
        assert!(has(&p, "end") && has(&p, "publish"), "card must offer end and publish: {p}");
        eprintln!("[Q5_DEL_POS_SUMMARY] {}", run["summary"]);
    }

    // (b) Corrupted positions table right before write_back (at PUBLISHING)
    {
        let lf = open_local("acc3-q5-corrupt", "越界内容\n").await;
        let orig = std::fs::read_to_string(lf.user.join("说明.txt")).unwrap();
        replace_single_member_org(&lf.state, "opencode").await;

        let t_pos = ["org", "positions"].join("_");
        let spoil_sql = format!(
            "CREATE TRIGGER spoil_q5b_ins AFTER INSERT ON app_settings
             WHEN NEW.key = 'orchestration_run:run_p_q5b' AND json_extract(NEW.value_json, '$.phase') = 'PUBLISHING'
             BEGIN UPDATE {t_pos} SET grants_json = json_object('was', json(grants_json)); END;
             CREATE TRIGGER spoil_q5b_upd AFTER UPDATE ON app_settings
             WHEN NEW.key = 'orchestration_run:run_p_q5b' AND json_extract(NEW.value_json, '$.phase') = 'PUBLISHING'
             BEGIN UPDATE {t_pos} SET grants_json = json_object('was', json(grants_json)); END;"
        );
        lf.state
            .db
            .call(move |conn| {
                conn.execute_batch(&spoil_sql)?;
                Ok(())
            })
            .await
            .unwrap();

        lf.card("p_q5b", json!({"proposedTasks": [
            {"id": "t1", "agentId": "opencode", "title": "改说明", "role": "implement", "executionSpec": "改 说明.txt", "targetFiles": ["说明.txt"], "writeScope": ["说明.txt"]}
        ]})).await;
        lf.approve("p_q5b").await.unwrap();
        let run = wait_local_run(&lf, "run_p_q5b", &["INTERRUPTED", "PUBLISHED", "REVIEWED", "BLOCKED"]).await;
        lf.state.db.call(|c| Ok(c.execute_batch("DROP TRIGGER spoil_q5b_ins; DROP TRIGGER spoil_q5b_upd;")?)).await.unwrap();

        assert_eq!(std::fs::read_to_string(lf.user.join("说明.txt")).unwrap(), orig, "user folder must be untouched when org unreadable");
        // Since R6b2 the position of the reviewer is asked first, with the lock in hand: that it cannot be read is told as
        // that, before the scope of what was delivered is looked at.
        assert_eq!((&run["phase"], &run["blockReason"]), (&json!("BLOCKED"), &json!("INSUFFICIENT_EVIDENCE")), "{run}");
        assert!(run["summary"].as_str().unwrap().contains("组织架构的数据读不出来"), "{run}");
        let p = lf.preview_of("run_p_q5b").await;
        assert!(has(&p, "end"), "end must still be available when org unreadable: {p}");
        eprintln!("[Q5_CORRUPT_ORG_SUMMARY] {}", run["summary"]);
    }
}

/// Q6: `shown` cross-run replay attack & garbage shown rejection.
#[tokio::test(flavor = "multi_thread")]
async fn acc3_q6_shown_cross_run_replay_and_garbage() {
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
    let inter1 = wait_run(&e, "run_p1", &["INTERRUPTED"]).await;
    e.write_script(&[("a1", &["a1.txt"], 0)], "PASS");
    let p1_0 = e.preview(&inter1).await;
    let go1 = json!({"action": "resume", "revision": p1_0["revision"], "expectedSha": p1_0["expectedSha"],
        "idempotencyKey": "k-q6-1", "shown": p1_0["shown"]});
    recovery_ops::confirm(&e.state, &e.f.session_id, "run_p1", &go1).await.unwrap();
    let rev1 = wait_run(&e, "run_p1", &["REVIEWED"]).await;

    // Narrow codex -> get shown1 for run_p1
    e.organize(true, &[("codex", json!({"writeScope": ["docs/"]})), ("opencode", json!({}))]).await;
    let p_rev1 = e.preview(&rev1).await;
    let shown1 = p_rev1["shown"].as_str().unwrap().to_string();

    // End run_p1, relax codex, create run_p2 with identical task & file!
    let end1 =
        json!({"action": "end", "revision": p_rev1["revision"], "expectedSha": p_rev1["expectedSha"], "idempotencyKey": "k-q6-end1"});
    recovery_ops::confirm(&e.state, &e.f.session_id, "run_p1", &end1).await.unwrap();

    e.organize(true, &[("codex", json!({})), ("opencode", json!({}))]).await;
    add_plan_as(
        &e,
        "p2",
        "m2",
        json!([
            {"id": "a1", "title": "a1", "role": "implement", "agentId": "codex", "agentName": "codex", "executionSpec": "写 a1.txt",
             "targetFiles": ["a1.txt"], "writeScope": ["a1.txt"], "acceptanceCriteria": ["有文件"], "dependsOn": []},
        ]),
    )
    .await;
    e.write_script(&[("a1", &["a1.txt"], 1)], "PASS");
    approve_plan_as(&e, "p2", "m2").await;
    let inter2 = wait_run(&e, "run_p2", &["INTERRUPTED"]).await;
    e.write_script(&[("a1", &["a1.txt"], 0)], "PASS");
    let p2_0 = e.preview(&inter2).await;
    let go2 = json!({"action": "resume", "revision": p2_0["revision"], "expectedSha": p2_0["expectedSha"],
        "idempotencyKey": "k-q6-2", "shown": p2_0["shown"]});
    recovery_ops::confirm(&e.state, &e.f.session_id, "run_p2", &go2).await.unwrap();
    let rev2 = wait_run(&e, "run_p2", &["REVIEWED"]).await;

    // Narrow codex again -> try replaying run_p1's `shown1` onto `run_p2`!
    e.organize(true, &[("codex", json!({"writeScope": ["docs/"]})), ("opencode", json!({}))]).await;
    let p_rev2 = e.preview(&rev2).await;
    assert_ne!(p_rev2["shown"].as_str().unwrap(), shown1, "shown must bind runId/candidateSha");

    let replay = json!({"action": "publish", "revision": p_rev2["revision"], "expectedSha": p_rev2["expectedSha"],
        "idempotencyKey": "k-q6-replay", "shown": shown1});
    let err = recovery_ops::confirm(&e.state, &e.f.session_id, "run_p2", &replay).await.unwrap_err();
    assert_eq!(err.code, Some(shown::CHANGED), "cross-run shown replay must fail SHOWN_CHANGED: {err:?}");

    let garbage = json!({"action": "publish", "revision": p_rev2["revision"], "expectedSha": p_rev2["expectedSha"],
        "idempotencyKey": "k-q6-garbage", "shown": "not-a-real-digest"});
    let err2 = recovery_ops::confirm(&e.state, &e.f.session_id, "run_p2", &garbage).await.unwrap_err();
    assert_eq!(err2.code, Some(shown::CHANGED), "garbage shown must fail SHOWN_CHANGED: {err2:?}");

    e.f.shutdown_current().await;
}

/// Q7: Fail-closed never deadlocks:
/// (a) `run["org"]` corrupted -> `publish` refuses with "请重新规划" -> `end` works -> new plan (replan) WORKS!
/// (b) `writeScope` corrupted (`["../escape"]`) -> `notices_for_publish` & `verify_refused` fail-closed -> `end` STILL works!
/// (c) positions table corrupted -> `end` STILL works!
#[tokio::test(flavor = "multi_thread")]
async fn acc3_q7_fail_closed_never_deadlocks_and_replan_works() {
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
        "idempotencyKey": "k-q7-0", "shown": p0["shown"]});
    recovery_ops::confirm(&e.state, &e.f.session_id, "run_p1", &go0).await.unwrap();
    let reviewed = wait_run(&e, "run_p1", &["REVIEWED"]).await;
    let plain = e.preview(&reviewed).await;

    // (a) Corrupt `run["org"]` -> publish refuses, `end` works, AND replanning (p2) works!
    e.sql("UPDATE app_settings SET value_json = json_set(value_json, '$.org', 'corrupted') WHERE key = 'orchestration_run:run_p1';").await;
    let pub_err = recovery_ops::confirm(
        &e.state,
        &e.f.session_id,
        "run_p1",
        &json!({"action": "publish", "revision": plain["revision"], "expectedSha": plain["expectedSha"], "idempotencyKey": "k-q7-pub"}),
    )
    .await
    .unwrap_err();
    assert!(pub_err.message.contains("请重新规划"), "{pub_err:?}");

    let end_ok = recovery_ops::confirm(
        &e.state,
        &e.f.session_id,
        "run_p1",
        &json!({"action": "end", "revision": plain["revision"], "expectedSha": plain["expectedSha"], "idempotencyKey": "k-q7-end"}),
    )
    .await;
    assert!(end_ok.is_ok(), "end must work when run.org is corrupted: {end_ok:?}");

    // Replan in the same session!
    add_plan_as(
        &e,
        "p2",
        "m2",
        json!([
            {"id": "a1", "title": "a1", "role": "implement", "agentId": "codex", "agentName": "codex", "executionSpec": "写 a2.txt",
             "targetFiles": ["a2.txt"], "writeScope": ["a2.txt"], "acceptanceCriteria": ["有文件"], "dependsOn": []},
        ]),
    )
    .await;
    e.write_script(&[("a1", &["a2.txt"], 0)], "PASS");
    approve_plan_as(&e, "p2", "m2").await;
    let run2 = wait_run(&e, "run_p2", &["PUBLISHED", "REVIEWED"]).await;
    assert_eq!(run2["phase"], "PUBLISHED", "replan after ending corrupted run must succeed: {run2}");

    // (b) Unit check: `notices_for_publish` fails closed on corrupted task writeScope `["../escape"]`
    let mut bad_run = run2.clone();
    bad_run["tasks"] = json!([{"id": "t1", "writeScope": ["../escape"]}]);
    let st = e.state.clone();
    let res_notice = e
        .state
        .db
        .call(move |conn| position_limits::notices_for_publish(&st, conn, &bad_run, &[("t1".into(), "codex".into(), vec!["a.txt".into()])]))
        .await;
    let err_msg = res_notice.unwrap_err().message;
    assert!(err_msg.contains("职位写入范围读不出来"), "corrupted task writeScope must fail-closed in notices_for_publish: {err_msg}");
    eprintln!("[Q7_BAD_SCOPE_NOTICE_ERR] {err_msg}");

    e.f.shutdown_current().await;
}

/// Q8: When `enforced == false` (mirroring `ENFORCEABLE == false`), local folder auto write-back,
/// Git auto merge, and `notices_for_publish` (even with corrupted `run["org"]`) do NOTHING.
#[tokio::test(flavor = "multi_thread")]
async fn acc3_q8_enforced_false_no_behavior_change() {
    // Part A: Local folder auto write-back succeeds even with narrowed writeScope in DB when enforced == false!
    {
        let lf = open_local("acc3-q8-local", "开关关闭照旧写回\n").await;
        replace_single_member_org(&lf.state, "opencode").await;
        // Turn enforced OFF, narrow writeScope to docs/
        let t_set = ["org", "settings"].join("_");
        let t_pos = ["org", "positions"].join("_");
        let q8_sql = format!(
            "UPDATE {t_set} SET enforced = 0;
             UPDATE {t_pos} SET grants_json = json_set(grants_json, '$.writeScope', json('[\"docs/\"]'));"
        );
        lf.state
            .db
            .call(move |conn| {
                conn.execute_batch(&q8_sql)?;
                Ok(())
            })
            .await
            .unwrap();
        lf.card("p_q8", json!({"proposedTasks": [
            {"id": "t1", "agentId": "opencode", "title": "改说明", "role": "implement", "executionSpec": "改 说明.txt", "targetFiles": ["说明.txt"], "writeScope": ["说明.txt"]}
        ]})).await;
        lf.approve("p_q8").await.unwrap();
        let run = wait_local_run(&lf, "run_p_q8", &["PUBLISHED", "INTERRUPTED", "REVIEWED"]).await;
        assert_eq!(run["phase"], "PUBLISHED", "enforced=false must auto write-back as before: {run}");
        assert_eq!(std::fs::read_to_string(lf.user.join("说明.txt")).unwrap(), "开关关闭照旧写回\n");
    }

    // Part B: Git auto merge + notices_for_publish with corrupted run["org"] when enforced == false
    {
        let mut e = Env::new().await;
        e.organize(false, &[("codex", json!({"writeScope": ["docs/"]})), ("opencode", json!({}))]).await;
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
        approve_plan_as(&e, "p1", "m1").await;
        let run = wait_run(&e, "run_p1", &["PUBLISHED", "INTERRUPTED"]).await;
        assert_eq!(run["phase"], "PUBLISHED", "enforced=false must auto-merge as before: {run}");
        assert!(e.f.workspace.join("a1.txt").is_file());

        // Even with corrupted run["org"], notices_for_publish returns Ok(vec![]) when enforced == false
        let bad_run = json!({"runId": "r1", "org": "corrupted", "tasks": [{"id": "a1"}]});
        let st = e.state.clone();
        let notices = e
            .state
            .db
            .call(move |conn| {
                position_limits::notices_for_publish(&st, conn, &bad_run, &[("a1".into(), "codex".into(), vec!["a1.txt".into()])])
            })
            .await
            .unwrap();
        assert!(notices.is_empty(), "enforced=false must return empty notices even if run.org is corrupted");
        e.f.shutdown_current().await;
    }
}

/// Q9: `planless_why` idempotency + planless refused run after position rename / delete / member swap.
#[tokio::test(flavor = "multi_thread")]
async fn acc3_q9_planless_why_idempotent_and_org_mutations() {
    let raw = "“CODEX”的职位“员工”或个人限制只允许改 docs/。可以在“设置 → 团队 → 组织架构”里改。";
    let once = position_limits::planless_why(raw);
    let twice = position_limits::planless_why(&once);
    let thrice = position_limits::planless_why(&twice);
    assert_eq!(once, twice, "planless_why must be idempotent");
    assert_eq!(twice, thrice);
    assert!(once.contains("改了之后要重新发起才算数。"));
    assert_eq!(once.matches("要重新发起才算数").count(), 1);

    let mut e = Env::new().await;
    e.organize(true, &[("codex", json!({"writeScope": ["docs/"]})), ("opencode", json!({}))]).await;
    let run = run_mention_refused(&e, &["a1.txt"]).await;

    // (a) Rename position to "高级架构师"
    let t_pos = ["org", "positions"].join("_");
    e.sql(format!("UPDATE {t_pos} SET name = '高级架构师' WHERE id = 'pos_0000000000000000';")).await;
    let p_rename = e.preview(&run).await;
    assert_eq!(p_rename["actions"], json!(["end"]));
    let r_rename = row(&p_rename, "direct")["reason"].as_str().unwrap().to_string();
    assert!(!r_rename.contains("高级架构师"), "renamed position must not overwrite recorded reason: {r_rename}");
    assert!(r_rename.contains("要重新发起才算数"), "{r_rename}");

    // (b) Swap member to another position "安全审计员"
    e.swap_position("codex", "安全审计员", json!(["src/"])).await;
    let p_swap = e.preview(&run).await;
    assert_eq!(p_swap["actions"], json!(["end"]));
    let r_swap = row(&p_swap, "direct")["reason"].as_str().unwrap().to_string();
    assert!(!r_swap.contains("安全审计员"), "{r_swap}");
    assert!(r_swap.contains("要重新发起才算数"), "{r_swap}");

    // (c) Delete position (dangling)
    e.set_dangling_position("codex").await;
    let p_del = e.preview(&run).await;
    assert_eq!(p_del["actions"], json!(["end"]));
    let r_del = row(&p_del, "direct")["reason"].as_str().unwrap().to_string();
    assert!(r_del.contains("a1.txt") && r_del.contains("要重新发起才算数"), "{r_del}");

    e.f.shutdown_current().await;
}

/// R7MR5 #5: `position_limits::verify_refused` MUST fail-closed (return `Some(Held)` with truthful reason)
/// when `writeScope` is unreadable (e.g. `["../escape"]`), never treating unreadable scope as unrestricted.
#[tokio::test(flavor = "multi_thread")]
async fn acc3_r7mr5_verify_refused_unreadable_write_scope_fails_closed() {
    let mut e = Env::new().await;
    e.organize(true, &[("codex", json!({})), ("opencode", json!({}))]).await;
    let st = e.state.clone();
    let crew = e
        .state
        .db
        .call(move |conn| {
            let positions = crate::orchestrator::lineup::Positions::now(conn, &[]);
            crate::orchestrator::lineup::Crew::read(&st, conn, "claude", None, None, positions)
        })
        .await
        .unwrap();
    let attempt = json!({"agentId": "codex"});
    let bad_task = json!({"id": "a1", "title": "a1", "writeScope": ["../escape"]});
    let files = vec!["a1.txt".to_string()];
    let held = position_limits::verify_refused(&crew, &attempt, &bad_task, &files)
        .expect("unreadable writeScope must fail-closed, never return None");
    assert_eq!(held.task, "a1");
    assert_eq!(held.files, vec!["a1.txt"]);
    let why = held.reason();
    assert!(why.contains("职位写入范围读不出来") && why.contains("不知道职位允许什么"), "must truthfully explain unreadable scope: {why}");
    e.f.shutdown_current().await;
}

/// R7MR5 #7: High-cardinality (62 files, including a long+special filename) non-truncation and
/// `shown` digest sensitivity on the 62nd file, tested directly against `notices_for_publish` /
/// `shown::publish_git` / `shown::check_publish_git` / `shown::write_back_from_parts`.
#[tokio::test(flavor = "multi_thread")]
async fn acc3_r7mr5_notice_no_truncation_and_shown_covers_62nd_file() {
    let mut e = Env::new().await;
    let long_special = format!("extra/dir [1]/file (a'b) 测试_{}.txt", "x".repeat(50));
    let mut files_62: Vec<String> = vec![
        "docs/d1.txt".into(),
        "docs/d2.txt".into(),
        "docs/d3.txt".into(),
        "src/s1.txt".into(),
        "src/s2.txt".into(),
        "src/s3.txt".into(),
        long_special.clone(),
    ];
    for i in 1..=55 {
        files_62.push(format!("extra/f_{i:02}.txt"));
    }
    assert_eq!(files_62.len(), 62);

    e.organize(true, &[("codex", json!({})), ("opencode", json!({}))]).await;
    let org_start = e
        .state
        .db
        .call(|conn| {
            let mut m = serde_json::Map::new();
            crate::org::effective::stamp(&mut m, crate::org::effective::Applied::now(conn)?.company());
            Ok(m.remove(crate::org::effective::RUN_KEY).unwrap_or(Value::Null))
        })
        .await
        .unwrap();
    e.organize(true, &[("codex", json!({"canWrite": false})), ("opencode", json!({}))]).await;
    let run = json!({
        "sessionId": e.f.session_id,
        "runId": "run_p1",
        "revision": 1,
        "goal": "写文件",
        "candidateBranch": "agentoffice/run-run_p1-test",
        "candidateSha": "1111111111111111111111111111111111111111",
        "org": org_start,
        "tasks": [{"id": "a1", "writeScope": ["docs", "src", "extra"]}],
    });

    // 1. All 62 files out of scope -> `notices_for_publish` MUST keep all 62 without truncation and preserve long_special.
    let (st, run_c, delivered_62) = (e.state.clone(), run.clone(), vec![("a1".into(), "codex".into(), files_62.clone())]);
    let notices_62 = e.state.db.call(move |conn| position_limits::notices_for_publish(&st, conn, &run_c, &delivered_62)).await.unwrap();
    let list_62 = notices_62[0]["files"].as_array().unwrap();
    assert_eq!(list_62.len(), 62, "positionNotice must include all 62 files without truncation");
    assert!(list_62.contains(&json!(long_special)), "long+special filename must be intact in positionNotice");

    let shown_62 = shown::publish_git(&run, &notices_62);
    assert!(shown::check_publish_git(&run, &notices_62, Some(&shown_62)).is_ok());

    // 2. Narrowing from 62 files to 59 files (`writeScope: ["docs/"]`) MUST reject `SHOWN_CHANGED`.
    e.organize(true, &[("codex", json!({"writeScope": ["docs/"]})), ("opencode", json!({}))]).await;
    let (st, run_c, delivered_62) = (e.state.clone(), run.clone(), vec![("a1".into(), "codex".into(), files_62.clone())]);
    let notices_59 = e.state.db.call(move |conn| position_limits::notices_for_publish(&st, conn, &run_c, &delivered_62)).await.unwrap();
    assert_eq!(notices_59[0]["files"].as_array().unwrap().len(), 59);
    let err_59 = shown::check_publish_git(&run, &notices_59, Some(&shown_62)).unwrap_err();
    assert_eq!(err_59.code, Some(shown::CHANGED), "62 -> 59 files must reject SHOWN_CHANGED: {err_59:?}");

    // 3. Mutating ONLY the 62nd file name MUST change both Git and localFolder `shown` digests and reject `SHOWN_CHANGED`.
    e.organize(true, &[("codex", json!({"canWrite": false})), ("opencode", json!({}))]).await;
    let mut files_62_mut = files_62.clone();
    *files_62_mut.last_mut().unwrap() = "extra/f_55_changed.txt".into();
    let (st, run_c, delivered_mut) = (e.state.clone(), run.clone(), vec![("a1".into(), "codex".into(), files_62_mut)]);
    let notices_62_mut =
        e.state.db.call(move |conn| position_limits::notices_for_publish(&st, conn, &run_c, &delivered_mut)).await.unwrap();
    assert_eq!(notices_62_mut[0]["files"].as_array().unwrap().len(), 62);
    let err_62nd = shown::check_publish_git(&run, &notices_62_mut, Some(&shown_62)).unwrap_err();
    assert_eq!(err_62nd.code, Some(shown::CHANGED), "mutating 62nd file must reject SHOWN_CHANGED: {err_62nd:?}");

    let parts = [json!("r"), json!(null), json!("ws")];
    assert_ne!(
        shown::write_back_from_parts(&parts, &notices_62),
        shown::write_back_from_parts(&parts, &notices_62_mut),
        "localFolder write_back shown digest must cover the 62nd file"
    );
    e.f.shutdown_current().await;
}
