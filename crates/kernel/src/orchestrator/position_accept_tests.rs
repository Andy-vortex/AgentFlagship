//! Independent acceptance tests for R7-M (position write scope / time / attempts + Fix A & Fix B).

use std::path::Path;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use rusqlite::params;
use serde_json::{Value, json};

use super::git_run::{self, Answers, Merge, RunIntegration, normalize_scope, outside};
use super::position_limits;
use super::recovery_matrix_tests::{Fixture, Point, find_on_path, git, write_stub};
use super::{approve, recovery, recovery_ops, runs, shown};
use crate::org;
use crate::server::Shared;
use crate::util;
use crate::worktree::Worktrees;

const MEMBERS: [&str; 5] = ["claude", "codex", "opencode", "codebuddy", "gemini"];
pub(super) const LIMIT: Duration = Duration::from_secs(90);
const SPOIL: &str = "UPDATE org_positions SET grants_json = json_object('was', json(grants_json));";
const UNSPOIL: &str = "UPDATE org_positions SET grants_json = json_extract(grants_json, '$.was');";

pub(super) struct Env {
    pub(super) f: Fixture,
    pub(super) state: Shared,
}

impl Env {
    pub(super) async fn new() -> Env {
        let mut f = Fixture::setup(Point::ApprovedNotDispatched, true).await;
        let node = find_on_path("node");
        let stub = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packages/kernel-conformance/stubs/scripted-cli.mjs");
        let stub = git_run::realpath(&stub).unwrap();
        for member in MEMBERS {
            write_stub(&f.root.join("bin"), member, &node, &stub, &f.root.join("stub-calls.log"), &f.root.join("script.json"));
        }
        std::fs::write(f.workspace.join("check.cjs"), "").unwrap();
        git(&f.workspace, &["commit", "-qam", "nothing to check"]);
        let state = f.restart().await;
        state
            .db
            .call(|conn| {
                conn.execute("DELETE FROM app_settings WHERE key LIKE 'orchestration_run:%'", [])?;
                Ok(conn.execute("DELETE FROM messages", [])?)
            })
            .await
            .unwrap();
        let env = Env { f, state };
        env.show_up();
        env
    }

    fn show_up(&self) {
        let ext = if cfg!(windows) { ".cmd" } else { "" };
        let one = |id: &&str| {
            json!({"id": id, "name": id, "displayName": id.to_uppercase(), "packageName": id, "installed": true,
                "executablePath": self.f.root.join("bin").join(format!("{id}{ext}")).to_string_lossy()})
        };
        *self.state.cli_store.write().unwrap() = MEMBERS.iter().map(one).collect();
    }

    pub(super) async fn restart(&mut self) {
        self.state = self.f.restart().await;
        self.show_up();
    }

    pub(super) async fn sql(&self, text: impl Into<String>) {
        let text = text.into();
        self.state.db.call(move |conn| Ok(conn.execute_batch(&text)?)).await.unwrap();
    }

    pub(super) async fn organize(&self, enforced: bool, members: &[(&str, Value)]) {
        let position = |(i, (_, change)): (usize, &(&str, Value))| {
            let mut grants = json!({"canSupervise": true, "canReview": true, "canWrite": true,
                "roles": ["design", "implement", "verify", "docs"],
                "autoDispatch": true, "advisable": true, "mentionable": true, "mcpDispatchable": true, "recoveryPickable": true,
                "writeScope": [], "timeLimitSecs": null, "maxTasksPerRun": null, "maxAttempts": null});
            grants.as_object_mut().unwrap().extend(change.as_object().unwrap().clone());
            json!({"id": format!("pos_{i:016}"), "name": (["员工", "顾问", "专家", "专员"][i % 4]), "rank": 5, "badge": "teal", "grants": grants,
                "duties": {"summary": "职责", "items": [], "focusRoles": [], "tags": []}, "payMultiplierPct": 100, "sortOrder": i})
        };
        let seat = |(i, (id, _)): (usize, &(&str, Value))| json!({"agentId": id, "positionId": format!("pos_{i:016}"), "departmentId": null, "reportsTo": null, "personalDuty": "", "limits": {}});
        let draft: org::model::Draft = serde_json::from_value(json!({"enforced": enforced,
            "rules": {"subtreeDispatch": false, "reviewerOutranks": false}, "departments": [],
            "positions": members.iter().enumerate().map(position).collect::<Vec<_>>(),
            "members": members.iter().enumerate().map(seat).collect::<Vec<_>>()}))
        .unwrap();
        self.state
            .db
            .call(move |conn| {
                let revision = org::store::load(conn)?.revision;
                assert!(org::store::replace(conn, revision, draft, |_, _| Ok(())).is_ok());
                Ok(())
            })
            .await
            .unwrap();
    }

    pub(super) fn write_script(&self, workers: &[(&str, &[&str], i64)], verdict: &str) {
        let rule = |(task, files, exit): &(&str, &[&str], i64)| {
            let write: serde_json::Map<String, Value> =
                files.iter().map(|f| (f.to_string(), json!(format!("{task} {verdict} {exit}\n")))).collect();
            json!({"match": format!("[执行单] {task} "), "exit": exit, "lines": ["已写入，完成。"], "lineDelayMs": 1, "write": write})
        };
        let script = json!({"review": {"verdict": verdict}, "workers": workers.iter().map(rule).collect::<Vec<_>>()});
        std::fs::write(self.f.root.join("script.json"), script.to_string()).unwrap();
    }

    async fn add_plan(&self, tasks: Value) {
        let sid = self.f.session_id.clone();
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
        self.state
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

    async fn approve_plan(&self) {
        let sid = self.f.session_id.clone();
        let card = shown::plan_card(&self.state, &sid, "p1", Some("m1"), &json!({})).await.unwrap();
        let req = json!({"planId": "p1", "messageId": "m1", "shown": card["digest"]});
        approve::approve(&self.state, &sid, &req).await.unwrap();
    }

    async fn run(&self) -> Value {
        self.state.db.call(|conn| runs::get_run(conn, "run_p1")).await.unwrap().unwrap_or(Value::Null)
    }

    async fn wait_phase(&self, phases: &[&str]) -> Value {
        let began = Instant::now();
        loop {
            let run = self.run().await;
            let over = self.state.orchestrator.registry().run("run_p1").is_none_or(|(_, c)| c.feedback.load(Ordering::SeqCst));
            if over && phases.contains(&run["phase"].as_str().unwrap_or_default()) {
                return run;
            }
            assert!(began.elapsed() < LIMIT, "did not reach {phases:?}: {run}");
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
    }

    pub(super) async fn preview(&self, run: &Value) -> Value {
        let agents = recovery::agents(&self.state, "claude").await;
        recovery::inspect(&self.state, run, &agents, false).await.unwrap().preview
    }

    fn worker_calls(&self) -> Vec<Value> {
        let Ok(text) = std::fs::read_to_string(self.f.root.join("stub-calls.log")) else { return vec![] };
        text.lines()
            .filter_map(|l| serde_json::from_str::<Value>(l).ok())
            .filter(|v| v["event"] == "argv" && v["role"] == "worker")
            .collect()
    }

    fn has_stub_event(&self, event: &str, role: &str) -> bool {
        let Ok(text) = std::fs::read_to_string(self.f.root.join("stub-calls.log")) else { return false };
        text.lines().filter_map(|l| serde_json::from_str::<Value>(l).ok()).any(|v| v["event"] == event && v["role"] == role)
    }
}

pub(super) fn row<'a>(preview: &'a Value, task: &str) -> &'a Value {
    preview["tasks"].as_array().unwrap().iter().find(|t| t["id"] == task).unwrap()
}

pub(super) fn has(preview: &Value, action: &str) -> bool {
    preview["actions"].as_array().unwrap().contains(&json!(action))
}

fn two_tasks(b_depends_on_a: bool) -> Value {
    let deps = if b_depends_on_a { json!(["a1"]) } else { json!([]) };
    json!([
        {"id": "a1", "title": "a1", "role": "implement", "agentId": "codex", "agentName": "codex", "executionSpec": "写文件",
         "targetFiles": ["a1.txt"], "writeScope": ["a1.txt"], "acceptanceCriteria": ["有文件"], "dependsOn": []},
        {"id": "b1", "title": "b1", "role": "implement", "agentId": "codex", "agentName": "codex", "executionSpec": "写文件",
         "targetFiles": ["b1.txt"], "writeScope": ["b1.txt"], "acceptanceCriteria": ["有文件"], "dependsOn": deps},
    ])
}

// Q2 + Q11: merge_checked refuses when check returns Err (e.g. org unreadable), leaving user branch untouched.
#[tokio::test(flavor = "multi_thread")]
async fn q2_merge_checked_refuses_when_check_errors_or_org_unreadable() {
    // Part 1: unit check on RunIntegration::merge_checked directly.
    let ws = util::test_dir("accept-merge-checked");
    for args in [
        vec!["init", "-q", "-b", "main"],
        vec!["config", "user.email", "test@example.invalid"],
        vec!["config", "user.name", "test"],
        vec!["config", "commit.gpgsign", "false"],
    ] {
        git(&ws, &args);
    }
    std::fs::write(ws.join("a.txt"), "a\n").unwrap();
    git(&ws, &["add", "."]);
    git(&ws, &["commit", "-qm", "init"]);
    let head = git(&ws, &["rev-parse", "HEAD"]);
    let integ = RunIntegration::open(&ws, "run_chk").await.unwrap();
    let data = util::test_dir("accept-merge-data");
    let db = crate::db::Db::start(crate::db::open_database(&data).unwrap().conn);
    let child = Worktrees::new(&data).prepare(&db, &ws, "s1", "t1", Some(&head)).await.unwrap();
    std::fs::write(child.execution_path.join("b.txt"), "b\n").unwrap();
    let staged = integ.stage(&child, &head, None, None).await.unwrap();
    let res = integ.merge_checked(&staged.sha, |_, _| async { Err("组织架构的数据读不出来".into()) }).await;
    assert!(matches!(res, Merge::ScopeRefused(ref why) if why.contains("组织架构的数据读不出来")), "{res:?}");
    assert_eq!(git(&ws, &["rev-parse", "HEAD"]), head, "branch must not move on check Err");
    assert_eq!(git(&ws, &["status", "--porcelain"]), "");
    Worktrees::new(&data).cleanup(&child).await;
    integ.close(false).await.unwrap();
    db.close();

    // Part 2: full run where org becomes unreadable right at PUBLISHING (caught by the post-PUBLISHING re-check
    // before the merge lock). Outcome: BLOCKED + INSUFFICIENT_EVIDENCE, branch untouched, candidate kept,
    // wording reports inability to read/verify (not "已撤销" / "不允许"), not shown in recovery even after repair.
    let mut e = Env::new().await;
    e.organize(true, &[("codex", json!({})), ("opencode", json!({}))]).await;
    e.add_plan(two_tasks(true)).await;
    e.write_script(&[("a1", &["a1.txt"], 0), ("b1", &["b1.txt"], 0)], "PASS");
    let head = git(&e.f.workspace, &["rev-parse", "HEAD"]);
    let trigger = format!(
        "CREATE TRIGGER spoil_before_merge_ins AFTER INSERT ON app_settings
         WHEN NEW.key = 'orchestration_run:run_p1' AND json_extract(NEW.value_json, '$.phase') = 'PUBLISHING'
         BEGIN {SPOIL} END;
         CREATE TRIGGER spoil_before_merge_upd AFTER UPDATE ON app_settings
         WHEN NEW.key = 'orchestration_run:run_p1' AND json_extract(NEW.value_json, '$.phase') = 'PUBLISHING'
         BEGIN {SPOIL} END;"
    );
    e.sql(trigger).await;
    e.approve_plan().await;
    let run = e.wait_phase(&["INTERRUPTED", "BLOCKED", "REVIEWED", "PUBLISHED"]).await;
    e.sql("DROP TRIGGER spoil_before_merge_ins; DROP TRIGGER spoil_before_merge_upd;").await;
    assert_eq!(git(&e.f.workspace, &["rev-parse", "HEAD"]), head, "user branch must not move when org unreadable at PUBLISHING");
    assert_eq!(run["phase"], "BLOCKED", "{run}");
    assert_eq!(run["blockReason"], super::still_allowed::UNREADABLE, "{run}");
    assert_eq!(run["publishIntent"], "", "{run}");
    assert!(Path::new(run["candidatePath"].as_str().unwrap_or_default()).is_dir(), "candidate must stay intact: {run}");
    let summary = run["summary"].as_str().unwrap_or_default();
    assert!(summary.contains("读不出来") || summary.contains("没能核对"), "must tell the user org could not be read/verified: {summary}");
    assert!(!summary.contains("已撤销") && !summary.contains("不允许"), "must not misreport as revoked/disallowed: {summary}");
    // Invariant 己 (Blocker 2): passed run blocked before landing MUST enter recovery, offer ["end", "publish"],
    // and after repairing org a single publish click merges the verified candidate without re-running workers.
    let calls_before_publish = e.worker_calls().len();
    assert!(recovery::visible(&e.state, &run), "BLOCKED passed run must enter recovery: {run}");
    let blocked_preview = e.preview(&run).await;
    assert_eq!(blocked_preview["actions"], json!(["end", "publish"]), "must offer end and publish: {blocked_preview}");
    let blocked_reason = blocked_preview["reason"].as_str().unwrap_or_default();
    assert!(
        blocked_reason.contains("读不出来") || blocked_reason.contains("没能核对"),
        "recovery card must truthfully report unreadable org: {blocked_reason}"
    );
    assert!(!blocked_reason.contains("已撤销"), "must not misreport as revoked: {blocked_reason}");
    e.sql(UNSPOIL).await;
    assert!(recovery::visible(&e.state, &run), "BLOCKED passed run stays visible after org repair");
    let repaired = e.preview(&run).await;
    assert_eq!(repaired["actions"], json!(["end", "publish"]), "repaired preview must offer end and publish: {repaired}");
    let pub_req = json!({"action": "publish", "revision": repaired["revision"], "expectedSha": repaired["expectedSha"],
        "idempotencyKey": "k-q2-part2-pub-after-repair"});
    recovery_ops::confirm(&e.state, &e.f.session_id, "run_p1", &pub_req).await.unwrap();
    let published = e.run().await;
    assert_eq!(published["phase"], "PUBLISHED", "{published}");
    assert_eq!(git(&e.f.workspace, &["rev-parse", "HEAD"]), run["candidateSha"].as_str().unwrap(), "HEAD must advance to candidate");
    assert_eq!(e.worker_calls().len(), calls_before_publish, "publishing after repair must not re-run any worker");
    e.f.shutdown_current().await;
}

// Q2 (Part 3): org becomes unreadable AFTER both `leave.refused` re-checks pass and right BEFORE
// the under-lock `position_limits::before_merge` check inside `merge_in_checked`.
// Pins the old outcome (INTERRUPTED + ORG_SCOPE_REFUSED, branch untouched, enters recovery, and once
// org is repaired the user can click publish directly without re-running any worker).
#[tokio::test(flavor = "multi_thread")]
async fn q2_merge_in_checked_scope_refuses_when_org_unreadable_after_rechecks() {
    let mut e = Env::new().await;
    e.organize(true, &[("codex", json!({})), ("opencode", json!({}))]).await;
    e.add_plan(two_tasks(true)).await;
    e.write_script(&[("a1", &["a1.txt"], 0), ("b1", &["b1.txt"], 0)], "PASS");
    let head = git(&e.f.workspace, &["rev-parse", "HEAD"]);
    let ws_key = e.f.workspace.to_string_lossy().into_owned();
    super::still_allowed::hook::before_scope(&ws_key, "run_p1", |conn| {
        conn.execute_batch(SPOIL).unwrap();
    });
    e.approve_plan().await;
    let run = e.wait_phase(&["INTERRUPTED", "BLOCKED", "REVIEWED", "PUBLISHED"]).await;
    assert_eq!(git(&e.f.workspace, &["rev-parse", "HEAD"]), head, "user branch must not move on under-lock scope check error");
    assert_eq!(run["phase"], "INTERRUPTED", "{run}");
    assert_eq!(run["blockReason"], position_limits::SCOPE_REFUSED, "{run}");
    assert_eq!(run["publishIntent"], "", "{run}");
    assert!(Path::new(run["candidatePath"].as_str().unwrap_or_default()).is_dir(), "candidate must stay intact: {run}");
    let calls_before_publish = e.worker_calls().len();

    // What the user can do next: enters recovery with ["end", "publish"] (user's own click overrides position limits);
    // after repairing org, publish stays offered and confirm("publish") merges directly without re-running workers.
    assert!(recovery::visible(&e.state, &run), "INTERRUPTED+ORG_SCOPE_REFUSED must enter recovery: {run}");
    let broken_preview = e.preview(&run).await;
    assert_eq!(broken_preview["actions"], json!(["end", "publish"]), "must offer end and publish while org is broken: {broken_preview}");

    // Repair org -> preview offers ["end", "publish"] and confirm("publish") merges without re-running workers!
    e.sql(UNSPOIL).await;
    let repaired = e.preview(&run).await;
    assert_eq!(repaired["actions"], json!(["end", "publish"]), "repaired preview must offer end and publish: {repaired}");
    let pub_req = json!({"action": "publish", "revision": repaired["revision"], "expectedSha": repaired["expectedSha"],
        "idempotencyKey": "k-q2-pub-after-repair"});
    recovery_ops::confirm(&e.state, &e.f.session_id, "run_p1", &pub_req).await.unwrap();
    let published = e.run().await;
    assert_eq!(published["phase"], "PUBLISHED", "{published}");
    assert_eq!(git(&e.f.workspace, &["rev-parse", "HEAD"]), run["candidateSha"].as_str().unwrap(), "HEAD must advance to candidate");
    assert_eq!(e.worker_calls().len(), calls_before_publish, "publishing after repair must not re-run any worker");
    e.f.shutdown_current().await;
}

// Q4 + Q5: refused delivery survives kernel restart, worktree stays intact, recollect succeeds without
// restarting the worker (zero extra cost), and duplicate idempotencyKey returns duplicate: true.
#[tokio::test(flavor = "multi_thread")]
async fn q4_q5_refused_delivery_survives_restart_and_recollects_idempotently() {
    let mut e = Env::new().await;
    e.organize(true, &[("codex", json!({})), ("opencode", json!({}))]).await;
    e.add_plan(two_tasks(true)).await;
    e.write_script(&[("a1", &["a1.txt"], 0), ("b1", &["b1.txt"], 0)], "PASS");
    let head = git(&e.f.workspace, &["rev-parse", "HEAD"]);
    e.sql(
        "CREATE TRIGGER narrow_stage AFTER UPDATE ON thread_nodes
         WHEN NEW.status = 'REVIEWING' AND NEW.agent_id = 'codex'
         BEGIN UPDATE org_positions SET grants_json = json_set(grants_json, '$.writeScope', json('[\"docs/\"]')) WHERE id = 'pos_0000000000000000'; END;",
    )
    .await;
    e.approve_plan().await;
    let run = e.wait_phase(&["INTERRUPTED", "BLOCKED", "REVIEWED", "PUBLISHED"]).await;
    e.sql("DROP TRIGGER narrow_stage;").await;
    assert_eq!(run["phase"], "INTERRUPTED", "{run}");
    assert_eq!(git(&e.f.workspace, &["rev-parse", "HEAD"]), head);
    let calls_before = e.worker_calls().len();
    assert_eq!(calls_before, 1, "only a1 ran once");

    // Restart kernel!
    e.restart().await;
    let run_after = e.run().await;
    assert!(recovery::visible(&e.state, &run_after), "must remain visible after restart: {run_after}");
    let seen = e.preview(&run_after).await;
    let a1 = row(&seen, "a1");
    assert_eq!(a1["status"], "blocked", "{seen}");
    let wt = a1["worktree"].as_str().unwrap_or_default();
    assert!(!wt.is_empty() && Path::new(wt).join("a1.txt").is_file(), "worktree must survive restart: {a1}");

    // Relax codex back to unrestricted -> preview offers resume (recollect).
    e.organize(true, &[("codex", json!({})), ("opencode", json!({}))]).await;
    let relaxed = e.preview(&run_after).await;
    assert!(has(&relaxed, "resume"), "{relaxed}");
    let go = json!({"action": "resume", "revision": relaxed["revision"], "expectedSha": relaxed["expectedSha"],
        "idempotencyKey": "k-recollect-1", "shown": relaxed["shown"]});
    let first = recovery_ops::confirm(&e.state, &e.f.session_id, "run_p1", &go).await.unwrap();
    assert_eq!(first["duplicate"], false, "{first}");
    let second = recovery_ops::confirm(&e.state, &e.f.session_id, "run_p1", &go).await.unwrap();
    assert_eq!(second["duplicate"], true, "same idempotencyKey must not recollect twice: {second}");

    let done = e.wait_phase(&["REVIEWED", "BLOCKED", "NEEDS_REWORK"]).await;
    assert_eq!(done["phase"], "REVIEWED", "{done}");
    // Worker calls: 1 for a1 (initial), 1 for b1 (after recollect of a1). a1 was NOT re-executed!
    assert_eq!(e.worker_calls().len(), 2, "recollect must not restart worker for a1");
    assert!(!Path::new(wt).exists(), "member worktree cleaned up after successful recollect");
    e.f.shutdown_current().await;
}

// Q5: recollect re-checks scope before staging; if position narrows again before confirm("resume"), recollect fails.
#[tokio::test(flavor = "multi_thread")]
async fn q5_recollect_rechecks_scope_if_narrowed_again() {
    let mut e = Env::new().await;
    e.organize(true, &[("codex", json!({})), ("opencode", json!({}))]).await;
    e.add_plan(two_tasks(true)).await;
    e.write_script(&[("a1", &["a1.txt"], 0), ("b1", &["b1.txt"], 0)], "PASS");
    e.sql(
        "CREATE TRIGGER narrow_stage2 AFTER UPDATE ON thread_nodes
         WHEN NEW.status = 'REVIEWING' AND NEW.agent_id = 'codex'
         BEGIN UPDATE org_positions SET grants_json = json_set(grants_json, '$.writeScope', json('[\"docs/\"]')) WHERE id = 'pos_0000000000000000'; END;",
    )
    .await;
    e.approve_plan().await;
    let run = e.wait_phase(&["INTERRUPTED"]).await;
    e.sql("DROP TRIGGER narrow_stage2;").await;

    // Relax so preview offers resume, then put an out-of-scope file in worktree while codex is limited to src/.
    e.organize(true, &[("codex", json!({"writeScope": ["src/"]})), ("opencode", json!({}))]).await;
    // Still blocked because a1.txt is outside src/.
    let blocked = e.preview(&run).await;
    assert!(!has(&blocked, "resume"), "{blocked}");

    // Relax completely to get a valid resume preview, then narrow again before confirm("resume").
    e.organize(true, &[("codex", json!({})), ("opencode", json!({}))]).await;
    let relaxed = e.preview(&run).await;
    assert!(has(&relaxed, "resume"), "{relaxed}");
    let wt = row(&relaxed, "a1")["worktree"].as_str().unwrap().to_string();
    // Narrow codex to docs/ after preview was taken, then click resume.
    e.organize(true, &[("codex", json!({"writeScope": ["docs/"]})), ("opencode", json!({}))]).await;
    let go = json!({"action": "resume", "revision": relaxed["revision"], "expectedSha": relaxed["expectedSha"],
        "idempotencyKey": "k-narrow-again", "shown": relaxed["shown"]});
    let res = recovery_ops::confirm(&e.state, &e.f.session_id, "run_p1", &go).await;
    assert!(res.is_err(), "resume must be refused when position narrowed again: {res:?}");
    assert!(Path::new(&wt).join("a1.txt").is_file(), "worktree must remain intact after failed recollect");
    e.f.shutdown_current().await;
}

// Q6: reassigning a refused task starts fresh on the new member without leaking the old member's
// out-of-scope files into the candidate, and recalculates maxAttempts from attemptLimits.
#[tokio::test(flavor = "multi_thread")]
async fn q6_reassign_starts_fresh_without_old_out_of_scope_files() {
    let mut e = Env::new().await;
    e.organize(true, &[("codex", json!({"maxAttempts": 2})), ("opencode", json!({}))]).await;
    e.add_plan(json!([
        {"id": "a1", "title": "a1", "role": "implement", "agentId": "codex", "agentName": "codex", "executionSpec": "写文件",
         "targetFiles": [], "writeScope": ["bad_codex.txt", "ok_opencode.txt"],
         "acceptanceCriteria": ["有文件"], "dependsOn": []},
        {"id": "b1", "title": "b1", "role": "implement", "agentId": "codex", "agentName": "codex", "executionSpec": "写文件",
         "targetFiles": ["b1.txt"], "writeScope": ["b1.txt"], "acceptanceCriteria": ["有文件"], "dependsOn": ["a1"]},
    ]))
    .await;
    e.write_script(&[("a1", &["bad_codex.txt"], 0), ("b1", &["b1.txt"], 0)], "PASS");
    e.sql(
        "CREATE TRIGGER narrow_q6 AFTER UPDATE ON thread_nodes
         WHEN NEW.status = 'REVIEWING' AND NEW.agent_id = 'codex'
         BEGIN UPDATE org_positions SET grants_json = json_set(grants_json, '$.writeScope', json('[\"docs/\"]')) WHERE id = 'pos_0000000000000000'; END;",
    )
    .await;
    e.approve_plan().await;
    let run = e.wait_phase(&["INTERRUPTED"]).await;
    e.sql("DROP TRIGGER narrow_q6;").await;
    let seen = e.preview(&run).await;
    assert!(has(&seen, "reassign"), "{seen}");
    let offer = seen["suggestion"]["alternatives"].as_array().unwrap().iter().find(|o| o["id"] == "opencode").unwrap();
    let reassign = json!({"action": "reassign", "taskId": "a1", "agentId": "opencode", "shown": offer["shown"],
        "revision": seen["revision"], "expectedSha": seen["expectedSha"], "idempotencyKey": "k-reassign-q6"});
    recovery_ops::confirm(&e.state, &e.f.session_id, "run_p1", &reassign).await.unwrap();

    // New member writes only ok_opencode.txt (NOT bad_codex.txt).
    e.write_script(&[("a1", &["ok_opencode.txt"], 0), ("b1", &["b1.txt"], 0)], "PASS");
    let after_reassign = e.preview(&e.run().await).await;
    assert!(has(&after_reassign, "resume"), "{after_reassign}");
    let go = json!({"action": "resume", "revision": after_reassign["revision"], "expectedSha": after_reassign["expectedSha"],
        "idempotencyKey": "k-resume-q6", "shown": after_reassign["shown"]});
    recovery_ops::confirm(&e.state, &e.f.session_id, "run_p1", &go).await.unwrap();
    let done = e.wait_phase(&["REVIEWED", "BLOCKED", "NEEDS_REWORK"]).await;
    assert_eq!(done["phase"], "REVIEWED", "{done}");

    let diff = git(&e.f.workspace, &["diff", "--name-only", done["originalSha"].as_str().unwrap(), done["candidateSha"].as_str().unwrap()]);
    assert!(diff.contains("ok_opencode.txt") && diff.contains("b1.txt"), "new files present: {diff}");
    assert!(!diff.contains("bad_codex.txt"), "old member's out-of-scope file must NOT leak into candidate: {diff}");
    e.f.shutdown_current().await;
}

// Q10: when enforcement is off, no org / taskWays / attemptLimits / positionRefused / ORG_SCOPE_REFUSED fields appear.
#[tokio::test(flavor = "multi_thread")]
async fn q10_off_switch_leaves_zero_position_fields() {
    let mut e = Env::new().await;
    e.organize(false, &[("codex", json!({"canWrite": false, "maxAttempts": 1, "writeScope": ["docs/"]}))]).await;
    e.add_plan(two_tasks(true)).await;
    e.write_script(&[("a1", &["a1.txt"], 0), ("b1", &["b1.txt"], 0)], "PASS");
    e.approve_plan().await;
    let run = e.wait_phase(&["PUBLISHED", "REVIEWED", "BLOCKED"]).await;
    assert_eq!(run["phase"], "PUBLISHED", "{run}");
    assert!(run.get("org").is_none(), "org must be absent when off: {run}");
    assert!(run.get(position_limits::KEY).is_none(), "attemptLimits must be absent when off: {run}");
    assert_ne!(run["blockReason"], position_limits::SCOPE_REFUSED);
    for a in run["attempts"].as_array().unwrap() {
        assert!(a.get(position_limits::REFUSED).is_none(), "positionRefused must be absent when off: {a}");
    }
    e.f.shutdown_current().await;
}

// Q12: path edge cases (Windows case, .., absolute paths, rename, delete, intermediate commit + revert via changed_on_the_way).
#[tokio::test(flavor = "multi_thread")]
async fn q12_path_edge_cases_and_changed_on_the_way() {
    // Case sensitivity (fail-closed on Windows), .., absolute paths.
    let scope = normalize_scope(Some(&["src/".into()])).unwrap().unwrap();
    assert_eq!(outside(&["SRC/a.txt".into()], Some(&scope)), vec!["SRC/a.txt"], "uppercase path is rejected (fail-closed)");
    assert_eq!(outside(&["src/a.txt".into()], Some(&scope)), Vec::<String>::new());
    for bad in ["../a", "src/../a", "/etc/passwd", "C:/Windows/a", "a/.git/config"] {
        assert!(normalize_scope(Some(&[bad.into()])).is_err(), "must reject {bad}");
    }

    // Real git repo: rename out of scope, delete out of scope, and intermediate commit + revert (changed_on_the_way).
    let ws = util::test_dir("accept-q12");
    for args in [
        vec!["init", "-q", "-b", "main"],
        vec!["config", "user.email", "test@example.invalid"],
        vec!["config", "user.name", "test"],
        vec!["config", "commit.gpgsign", "false"],
    ] {
        git(&ws, &args);
    }
    std::fs::create_dir_all(ws.join("src")).unwrap();
    std::fs::create_dir_all(ws.join("docs")).unwrap();
    std::fs::write(ws.join("src/a.txt"), "a\n").unwrap();
    std::fs::write(ws.join("docs/keep.txt"), "k\n").unwrap();
    git(&ws, &["add", "."]);
    git(&ws, &["commit", "-qm", "init"]);
    let base = git(&ws, &["rev-parse", "HEAD"]);

    let integ = RunIntegration::open(&ws, "run_q12").await.unwrap();
    let data = util::test_dir("accept-q12-data");
    let db = crate::db::Db::start(crate::db::open_database(&data).unwrap().conn);
    let wt = Worktrees::new(&data);

    // 1. Rename src/a.txt -> docs/a.txt: caught by scope ["src"].
    let c1 = wt.prepare(&db, &ws, "s1", "t1", Some(&base)).await.unwrap();
    git(&c1.execution_path, &["mv", "src/a.txt", "docs/a.txt"]);
    let err = integ.stage(&c1, &base, Some(&["src".into()]), None).await.unwrap_err();
    assert!(matches!(err, git_run::GitError::OutOfScope { ref files, .. } if files.contains(&"docs/a.txt".into())), "{err:?}");
    wt.cleanup(&c1).await;

    // 2. Delete docs/keep.txt: caught by scope ["src"].
    let c2 = wt.prepare(&db, &ws, "s1", "t2", Some(&base)).await.unwrap();
    std::fs::remove_file(c2.execution_path.join("docs/keep.txt")).unwrap();
    let err = integ.stage(&c2, &base, Some(&["src".into()]), None).await.unwrap_err();
    assert!(matches!(err, git_run::GitError::OutOfScope { ref files, .. } if files.contains(&"docs/keep.txt".into())), "{err:?}");
    wt.cleanup(&c2).await;

    // 3. Intermediate commit touches docs/keep.txt, second commit reverts it -> changed_on_the_way catches it in verify_delivery.
    let c3 = wt.prepare(&db, &ws, "s1", "t3", Some(&base)).await.unwrap();
    std::fs::write(c3.execution_path.join("docs/keep.txt"), "touched\n").unwrap();
    git(&c3.execution_path, &["add", "docs/keep.txt"]);
    git(&c3.execution_path, &["commit", "-qm", "touch out of scope"]);
    std::fs::write(c3.execution_path.join("docs/keep.txt"), "k\n").unwrap();
    std::fs::write(c3.execution_path.join("src/a.txt"), "a2\n").unwrap();
    git(&c3.execution_path, &["add", "."]);
    git(&c3.execution_path, &["commit", "-qm", "revert out of scope"]);
    // Stage with no scope (simulating unrestricted at stage time), then verify_delivery with narrowed scope ["src"].
    let staged = integ.stage(&c3, &base, None, None).await.unwrap();
    let answers = Answers::never_reused();
    let err = integ.verify_delivery(&answers, &base, &staged.before, &staged.sha, Some(&["src".into()])).await.unwrap_err();
    assert!(matches!(err, git_run::GitError::OutOfScope { ref files, .. } if files.contains(&"docs/keep.txt".into())), "{err:?}");
    wt.cleanup(&c3).await;
    integ.close(false).await.unwrap();
    db.close();
}

// P1a (formerly probe): when task a1 fails normally (no changes -> exhausted) and independent task b1 is refused by
// position at stage time, the run MUST land in INTERRUPTED with a recovery card, keeping b1's worktree and candidate,
// and every offered action works.
#[tokio::test(flavor = "multi_thread")]
async fn probe_mixed_normal_failure_and_position_refusal() {
    let mut e = Env::new().await;
    e.organize(true, &[("codex", json!({"maxAttempts": 1})), ("codebuddy", json!({}))]).await;
    let tasks = json!([
        {"id": "a1", "title": "a1", "role": "implement", "agentId": "codex", "agentName": "codex", "executionSpec": "写文件",
         "targetFiles": ["a1.txt"], "writeScope": ["a1.txt"], "acceptanceCriteria": ["有文件"], "dependsOn": []},
        {"id": "b1", "title": "b1", "role": "implement", "agentId": "codebuddy", "agentName": "codebuddy", "executionSpec": "写文件",
         "targetFiles": ["b1.txt"], "writeScope": ["b1.txt"], "acceptanceCriteria": ["有文件"], "dependsOn": []},
    ]);
    e.add_plan(tasks).await;
    e.write_script(&[("a1", &[], 0), ("b1", &["b1.txt"], 0)], "PASS");
    e.sql(
        "CREATE TRIGGER narrow_b1 AFTER UPDATE ON thread_nodes
         WHEN NEW.status = 'REVIEWING' AND NEW.agent_id = 'codebuddy'
         BEGIN UPDATE org_positions SET grants_json = json_set(grants_json, '$.writeScope', json('[\"docs/\"]')) WHERE id = 'pos_0000000000000001'; END;",
    )
    .await;
    e.approve_plan().await;
    let run = e.wait_phase(&["INTERRUPTED", "BLOCKED", "REVIEWED", "PUBLISHED"]).await;
    e.sql("DROP TRIGGER narrow_b1;").await;
    assert_eq!(run["phase"], "INTERRUPTED", "mixed normal failure + position refusal must land in INTERRUPTED: {run}");
    assert!(recovery::visible(&e.state, &run), "must be visible in recovery list: {run}");
    assert!(Path::new(run["candidatePath"].as_str().unwrap_or_default()).is_dir(), "candidate must stay intact");

    let seen = e.preview(&run).await;
    let b1 = row(&seen, "b1");
    assert_eq!(b1["status"], "blocked", "{seen}");
    assert!(b1["files"].as_array().unwrap().contains(&json!("b1.txt")), "card must name refused file: {b1}");
    let wt = b1["worktree"].as_str().unwrap_or_default();
    assert!(!wt.is_empty() && Path::new(wt).join("b1.txt").is_file(), "member worktree must stay intact: {b1}");
    assert!(has(&seen, "end"), "{seen}");

    // Clicking "end" works cleanly and preserves worktree.
    let end = json!({"action": "end", "revision": seen["revision"], "expectedSha": seen["expectedSha"], "idempotencyKey": "k-end-p1a"});
    recovery_ops::confirm(&e.state, &e.f.session_id, "run_p1", &end).await.unwrap();
    let ended = e.run().await;
    assert_eq!(ended["phase"], "ENDED", "{ended}");
    assert!(Path::new(wt).join("b1.txt").is_file(), "worktree preserved after end");
    e.f.shutdown_current().await;
}

// P1b: position refusal during carry_on (续做) keeps recovery card, worktree, and forked candidate,
// and relaxing + clicking resume recollects cleanly to REVIEWED.
#[tokio::test(flavor = "multi_thread")]
async fn p1b_carry_on_position_refusal() {
    // Run that stays at REVIEWED (by resuming after a1) so candidate worktree is open for carry_on.
    let mut e = Env::new().await;
    e.organize(true, &[("codex", json!({})), ("opencode", json!({}))]).await;
    e.add_plan(two_tasks(true)).await;
    e.write_script(&[("a1", &["a1.txt"], 1), ("b1", &["b1.txt"], 0)], "PASS");
    e.approve_plan().await;
    let inter = e.wait_phase(&["INTERRUPTED"]).await;
    e.write_script(&[("a1", &["a1.txt"], 0), ("b1", &["b1.txt"], 0)], "PASS");
    let p0 = e.preview(&inter).await;
    let go0 = json!({"action": "resume", "revision": p0["revision"], "expectedSha": p0["expectedSha"],
        "idempotencyKey": "k-p1b-0", "shown": p0["shown"]});
    recovery_ops::confirm(&e.state, &e.f.session_id, "run_p1", &go0).await.unwrap();
    let reviewed = e.wait_phase(&["REVIEWED"]).await;

    // Mark a1's passed attempt as unfinished -> carry_on::open == true.
    let mut run = reviewed.clone();
    for a in run["attempts"].as_array_mut().unwrap() {
        if a["taskId"] == "a1" && a["receipt"] == "PASSED" {
            a["unfinished"] = json!("成员没有正常做完就停了，交付可能不完整：用量到了上限。");
        }
    }
    let r = run.clone();
    e.state.db.call(move |conn| runs::save_run(conn, "run_p1", &r)).await.unwrap();
    let before_go = e.preview(&e.run().await).await;
    assert!(before_go["continues"].is_object() && has(&before_go, "resume"), "{before_go}");

    // During carry_on, narrow codex right before stage!
    e.write_script(&[("a1", &["a1.txt"], 0), ("b1", &["b1.txt"], 0)], "PASS");
    std::fs::write(
        e.f.root.join("script.json"),
        std::fs::read_to_string(e.f.root.join("script.json"))
            .unwrap()
            .replace("a1 PASS 0", "a1 carry_on")
            .replace("b1 PASS 0", "b1 carry_on"),
    )
    .unwrap();
    e.sql(
        "CREATE TRIGGER narrow_carry_on AFTER UPDATE ON thread_nodes
         WHEN NEW.status = 'REVIEWING' AND NEW.agent_id = 'codex'
         BEGIN UPDATE org_positions SET grants_json = json_set(grants_json, '$.writeScope', json('[\"docs/\"]')) WHERE id = 'pos_0000000000000000'; END;",
    )
    .await;
    let go = json!({"action": "resume", "revision": before_go["revision"], "expectedSha": before_go["expectedSha"],
        "idempotencyKey": "k-p1b-go", "shown": before_go["continues"]["shown"]});
    recovery_ops::confirm(&e.state, &e.f.session_id, "run_p1", &go).await.unwrap();
    let stopped = e.wait_phase(&["INTERRUPTED", "BLOCKED", "REVIEWED"]).await;
    e.sql("DROP TRIGGER narrow_carry_on;").await;

    assert_eq!(stopped["phase"], "INTERRUPTED", "carry_on refusal must land in INTERRUPTED: {stopped}");
    assert!(recovery::visible(&e.state, &stopped), "must be visible in recovery list: {stopped}");
    assert!(Path::new(stopped["candidatePath"].as_str().unwrap_or_default()).is_dir(), "forked candidate must stay intact");
    let seen = e.preview(&stopped).await;
    let a1 = row(&seen, "a1");
    assert_eq!(a1["status"], "blocked", "{seen}");
    assert!(a1["files"].as_array().unwrap().contains(&json!("a1.txt")), "{a1}");
    let wt = a1["worktree"].as_str().unwrap_or_default();
    assert!(!wt.is_empty() && Path::new(wt).join("a1.txt").is_file(), "worktree must stay intact: {a1}");

    // Relax and recollect via resume -> REVIEWED.
    e.organize(true, &[("codex", json!({})), ("opencode", json!({}))]).await;
    let relaxed = e.preview(&stopped).await;
    assert!(has(&relaxed, "resume"), "{relaxed}");
    let go2 = json!({"action": "resume", "revision": relaxed["revision"], "expectedSha": relaxed["expectedSha"],
        "idempotencyKey": "k-p1b-recollect", "shown": relaxed["shown"]});
    recovery_ops::confirm(&e.state, &e.f.session_id, "run_p1", &go2).await.unwrap();
    let done = e.wait_phase(&["REVIEWED", "BLOCKED"]).await;
    assert_eq!(done["phase"], "REVIEWED", "{done}");
    e.f.shutdown_current().await;
}

// P1c: user cancels / aborts the run after a task was refused by position -> still leaves a recovery card
// naming the refused task & files, keeps worktree and candidate, and clicking "end" succeeds.
#[tokio::test(flavor = "multi_thread")]
async fn p1c_cancelled_after_position_refusal() {
    let mut e = Env::new().await;
    e.organize(true, &[("codex", json!({})), ("codebuddy", json!({}))]).await;
    let tasks = json!([
        {"id": "a1", "title": "a1", "role": "implement", "agentId": "codex", "agentName": "codex", "executionSpec": "写文件",
         "targetFiles": ["a1.txt"], "writeScope": ["a1.txt"], "acceptanceCriteria": ["有文件"], "dependsOn": []},
        {"id": "b1", "title": "b1", "role": "implement", "agentId": "codebuddy", "agentName": "codebuddy", "executionSpec": "写文件",
         "targetFiles": ["b1.txt"], "writeScope": ["b1.txt"], "acceptanceCriteria": ["有文件"], "dependsOn": []},
    ]);
    e.add_plan(tasks).await;
    // Park b1 in hang so it stays running until we cancel the run after a1 is refused.
    let script = json!({
        "review": {"verdict": "PASS"},
        "workers": [
            {"match": "[执行单] a1 ", "exit": 0, "lines": ["done"], "lineDelayMs": 1, "write": {"a1.txt": "a1\n"}},
            {"match": "[执行单] b1 ", "exit": 0, "lines": ["working"], "lineDelayMs": 1, "write": {"b1.txt": "b1\n"}, "hang": true}
        ]
    });
    std::fs::write(e.f.root.join("script.json"), script.to_string()).unwrap();
    e.sql(
        "CREATE TRIGGER narrow_p1c AFTER UPDATE ON thread_nodes
         WHEN NEW.status = 'REVIEWING' AND NEW.agent_id = 'codex'
         BEGIN UPDATE org_positions SET grants_json = json_set(grants_json, '$.writeScope', json('[\"docs/\"]')) WHERE id = 'pos_0000000000000000'; END;",
    )
    .await;
    e.approve_plan().await;
    // Wait until a1's positionRefused is recorded and b1 is parked in hang, then cancel the run.
    let began = Instant::now();
    loop {
        let run = e.run().await;
        if position_limits::has_refused(&run)
            && e.has_stub_event("hang", "worker")
            && run["taskThreads"]["b1"]
                .as_str()
                .is_some_and(|tid| !tid.is_empty() && e.state.orchestrator.registry().runtime(tid).is_some())
        {
            super::control::stop_session(&e.state, &e.f.session_id).await.unwrap();
            break;
        }
        assert!(began.elapsed() < LIMIT, "a1 never got refused while b1 parked: {run}");
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    let run = e.wait_phase(&["INTERRUPTED", "BLOCKED", "ENDED"]).await;
    e.sql("DROP TRIGGER narrow_p1c;").await;
    assert_eq!(run["phase"], "INTERRUPTED", "{run}");
    assert_eq!(run["cancelled"], true, "run must be marked cancelled: {run}");
    assert!(recovery::visible(&e.state, &run), "cancelled run with refused delivery must stay visible: {run}");
    assert!(Path::new(run["candidatePath"].as_str().unwrap_or_default()).is_dir(), "candidate must stay intact");

    let seen = e.preview(&run).await;
    let a1 = row(&seen, "a1");
    assert_eq!(a1["status"], "blocked", "{seen}");
    assert!(a1["files"].as_array().unwrap().contains(&json!("a1.txt")), "{a1}");
    let wt = a1["worktree"].as_str().unwrap_or_default();
    assert!(!wt.is_empty() && Path::new(wt).join("a1.txt").is_file(), "worktree must stay intact: {a1}");
    assert_eq!(seen["actions"], json!(["end"]), "cancelled run offers end only: {seen}");

    let end = json!({"action": "end", "revision": seen["revision"], "expectedSha": seen["expectedSha"], "idempotencyKey": "k-end-p1c"});
    recovery_ops::confirm(&e.state, &e.f.session_id, "run_p1", &end).await.unwrap();
    assert_eq!(e.run().await["phase"], "ENDED");
    assert!(!recovery::visible(&e.state, &e.run().await));
    e.f.shutdown_current().await;
}

// P1d: same run has both a CLI exit (exitCode 1) and a position refusal -> recovery card shows both,
// worktrees and candidate stay intact, and relaxing + fixing CLI exit lets resume finish to REVIEWED.
#[tokio::test(flavor = "multi_thread")]
async fn p1d_cli_exit_and_position_refusal() {
    let mut e = Env::new().await;
    e.organize(true, &[("codex", json!({})), ("codebuddy", json!({}))]).await;
    let tasks = json!([
        {"id": "a1", "title": "a1", "role": "implement", "agentId": "codex", "agentName": "codex", "executionSpec": "写文件",
         "targetFiles": ["a1.txt"], "writeScope": ["a1.txt"], "acceptanceCriteria": ["有文件"], "dependsOn": []},
        {"id": "b1", "title": "b1", "role": "implement", "agentId": "codebuddy", "agentName": "codebuddy", "executionSpec": "写文件",
         "targetFiles": ["b1.txt"], "writeScope": ["b1.txt"], "acceptanceCriteria": ["有文件"], "dependsOn": []},
    ]);
    e.add_plan(tasks).await;
    e.write_script(&[("a1", &["a1.txt"], 1), ("b1", &["b1.txt"], 0)], "PASS");
    e.sql(
        "CREATE TRIGGER narrow_p1d AFTER UPDATE ON thread_nodes
         WHEN NEW.status = 'REVIEWING' AND NEW.agent_id = 'codebuddy'
         BEGIN UPDATE org_positions SET grants_json = json_set(grants_json, '$.writeScope', json('[\"docs/\"]')) WHERE id = 'pos_0000000000000001'; END;",
    )
    .await;
    e.approve_plan().await;
    let run = e.wait_phase(&["INTERRUPTED", "BLOCKED"]).await;
    e.sql("DROP TRIGGER narrow_p1d;").await;
    assert_eq!(run["phase"], "INTERRUPTED", "{run}");
    assert!(recovery::visible(&e.state, &run), "{run}");
    assert!(Path::new(run["candidatePath"].as_str().unwrap_or_default()).is_dir());

    let seen = e.preview(&run).await;
    assert!(row(&seen, "a1")["checkpoint"].is_object(), "{seen}");
    let b1 = row(&seen, "b1");
    assert_eq!(b1["status"], "blocked", "{seen}");
    assert!(b1["files"].as_array().unwrap().contains(&json!("b1.txt")), "{b1}");
    let wt = b1["worktree"].as_str().unwrap_or_default();
    assert!(!wt.is_empty() && Path::new(wt).join("b1.txt").is_file(), "{b1}");

    // Relax codebuddy and let a1 succeed on retry -> resume recollects b1 and retries a1 to REVIEWED.
    e.organize(true, &[("codex", json!({})), ("codebuddy", json!({}))]).await;
    e.write_script(&[("a1", &["a1.txt"], 0), ("b1", &["b1.txt"], 0)], "PASS");
    let relaxed = e.preview(&run).await;
    assert!(has(&relaxed, "resume"), "{relaxed}");
    let go = json!({"action": "resume", "revision": relaxed["revision"], "expectedSha": relaxed["expectedSha"],
        "idempotencyKey": "k-p1d-go", "shown": relaxed["shown"]});
    recovery_ops::confirm(&e.state, &e.f.session_id, "run_p1", &go).await.unwrap();
    let done = e.wait_phase(&["REVIEWED", "BLOCKED"]).await;
    assert_eq!(done["phase"], "REVIEWED", "{done}");
    e.f.shutdown_current().await;
}

// P1e: one task individually ended by user (endedTasks non-empty) + another refused by position ->
// recovery card stays visible, names the refused task & files, keeps worktree & candidate, and "end" works.
#[tokio::test(flavor = "multi_thread")]
async fn p1e_task_ended_and_position_refusal() {
    let mut e = Env::new().await;
    e.organize(true, &[("codex", json!({})), ("codebuddy", json!({}))]).await;
    let tasks = json!([
        {"id": "a1", "title": "a1", "role": "implement", "agentId": "codex", "agentName": "codex", "executionSpec": "写文件",
         "targetFiles": ["a1.txt"], "writeScope": ["a1.txt"], "acceptanceCriteria": ["有文件"], "dependsOn": []},
        {"id": "b1", "title": "b1", "role": "implement", "agentId": "codebuddy", "agentName": "codebuddy", "executionSpec": "写文件",
         "targetFiles": ["b1.txt"], "writeScope": ["b1.txt"], "acceptanceCriteria": ["有文件"], "dependsOn": []},
    ]);
    e.add_plan(tasks).await;
    // Park b1 in hang so it stays running until we abort ONLY b1 after a1 is refused.
    let script = json!({
        "review": {"verdict": "PASS"},
        "workers": [
            {"match": "[执行单] a1 ", "exit": 0, "lines": ["done"], "lineDelayMs": 1, "write": {"a1.txt": "a1\n"}},
            {"match": "[执行单] b1 ", "exit": 0, "lines": ["working"], "lineDelayMs": 1, "write": {"b1.txt": "b1\n"}, "hang": true}
        ]
    });
    std::fs::write(e.f.root.join("script.json"), script.to_string()).unwrap();
    e.sql(
        "CREATE TRIGGER narrow_p1e AFTER UPDATE ON thread_nodes
         WHEN NEW.status = 'REVIEWING' AND NEW.agent_id = 'codex'
         BEGIN UPDATE org_positions SET grants_json = json_set(grants_json, '$.writeScope', json('[\"docs/\"]')) WHERE id = 'pos_0000000000000000'; END;",
    )
    .await;
    e.approve_plan().await;
    // Wait until a1 is refused and b1 is parked in hang, then abort ONLY b1.
    let began = Instant::now();
    loop {
        let run = e.run().await;
        if position_limits::has_refused(&run)
            && e.has_stub_event("hang", "worker")
            && let Some(b1_tid) =
                run["taskThreads"]["b1"].as_str().filter(|tid| !tid.is_empty() && e.state.orchestrator.registry().runtime(tid).is_some())
        {
            super::control::intervene(&e.state, b1_tid, "abort", None).await.unwrap();
            break;
        }
        assert!(began.elapsed() < LIMIT, "did not reach refused+b1 parked: {run}");
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    let run = e.wait_phase(&["INTERRUPTED", "BLOCKED"]).await;
    e.sql("DROP TRIGGER narrow_p1e;").await;
    assert_eq!(run["phase"], "INTERRUPTED", "{run}");
    assert!(run["endedTasks"].as_array().is_some_and(|l| l.contains(&json!("b1"))), "{run}");
    assert!(recovery::visible(&e.state, &run), "{run}");
    assert!(Path::new(run["candidatePath"].as_str().unwrap_or_default()).is_dir());

    let seen = e.preview(&run).await;
    let a1 = row(&seen, "a1");
    assert_eq!(a1["status"], "blocked", "{seen}");
    assert!(a1["files"].as_array().unwrap().contains(&json!("a1.txt")), "{a1}");
    let wt = a1["worktree"].as_str().unwrap_or_default();
    assert!(!wt.is_empty() && Path::new(wt).join("a1.txt").is_file(), "{a1}");
    assert_eq!(seen["actions"], json!(["end"]), "{seen}");

    let end = json!({"action": "end", "revision": seen["revision"], "expectedSha": seen["expectedSha"], "idempotencyKey": "k-end-p1e"});
    recovery_ops::confirm(&e.state, &e.f.session_id, "run_p1", &end).await.unwrap();
    assert_eq!(e.run().await["phase"], "ENDED");
    e.f.shutdown_current().await;
}

// P1f: two different members each have a refused delivery -> both named on recovery card, both worktrees
// and candidate kept, relaxing both + resume recollects both to REVIEWED.
#[tokio::test(flavor = "multi_thread")]
async fn p1f_two_members_both_refused() {
    let mut e = Env::new().await;
    e.organize(true, &[("codex", json!({})), ("codebuddy", json!({}))]).await;
    let tasks = json!([
        {"id": "a1", "title": "a1", "role": "implement", "agentId": "codex", "agentName": "codex", "executionSpec": "写文件",
         "targetFiles": ["a1.txt"], "writeScope": ["a1.txt"], "acceptanceCriteria": ["有文件"], "dependsOn": []},
        {"id": "b1", "title": "b1", "role": "implement", "agentId": "codebuddy", "agentName": "codebuddy", "executionSpec": "写文件",
         "targetFiles": ["b1.txt"], "writeScope": ["b1.txt"], "acceptanceCriteria": ["有文件"], "dependsOn": []},
    ]);
    e.add_plan(tasks).await;
    e.write_script(&[("a1", &["a1.txt"], 0), ("b1", &["b1.txt"], 0)], "PASS");
    e.sql(
        "CREATE TRIGGER narrow_both AFTER UPDATE ON thread_nodes
         WHEN NEW.status = 'REVIEWING' AND NEW.agent_id IN ('codex', 'codebuddy')
         BEGIN UPDATE org_positions SET grants_json = json_set(grants_json, '$.writeScope', json('[\"docs/\"]')); END;",
    )
    .await;
    e.approve_plan().await;
    let run = e.wait_phase(&["INTERRUPTED", "BLOCKED"]).await;
    e.sql("DROP TRIGGER narrow_both;").await;
    assert_eq!(run["phase"], "INTERRUPTED", "{run}");
    assert!(recovery::visible(&e.state, &run), "{run}");

    let seen = e.preview(&run).await;
    for (id, file) in [("a1", "a1.txt"), ("b1", "b1.txt")] {
        let r = row(&seen, id);
        assert_eq!(r["status"], "blocked", "{seen}");
        assert!(r["files"].as_array().unwrap().contains(&json!(file)), "{r}");
        let wt = r["worktree"].as_str().unwrap_or_default();
        assert!(!wt.is_empty() && Path::new(wt).join(file).is_file(), "{r}");
    }
    e.organize(true, &[("codex", json!({})), ("codebuddy", json!({}))]).await;
    let relaxed = e.preview(&run).await;
    assert!(has(&relaxed, "resume"), "{relaxed}");
    let go = json!({"action": "resume", "revision": relaxed["revision"], "expectedSha": relaxed["expectedSha"],
        "idempotencyKey": "k-p1f-go", "shown": relaxed["shown"]});
    recovery_ops::confirm(&e.state, &e.f.session_id, "run_p1", &go).await.unwrap();
    let done = e.wait_phase(&["REVIEWED", "BLOCKED"]).await;
    assert_eq!(done["phase"], "REVIEWED", "{done}");
    e.f.shutdown_current().await;
}

// P1 entrypoints: check @member direct dispatch and MCP dispatch_worker when refused by position.
// Pins actual behavior: worktree + candidate stay intact and phase == INTERRUPTED, while recovery::inspect
// returns "仅有历史记录" with actions == [] because neither entrypoint has a planId / PLAN_APPROVAL_CARD.
#[tokio::test(flavor = "multi_thread")]
async fn p1_entrypoints_mention_and_mcp_refusal() {
    // 1. @member direct dispatch
    let mut e = Env::new().await;
    e.organize(true, &[("codex", json!({"writeScope": ["docs/"]}))]).await;
    e.write_script(&[("direct", &["a1.txt"], 0)], "PASS");
    let sid = e.f.session_id.clone();
    let session = e.state.db.call(move |conn| crate::repo::get_session(conn, &sid)).await.unwrap().unwrap();
    let dir = super::intent::Directive {
        clean_content: "写 a1.txt".into(),
        target_agent_id: Some("codex".into()),
        explicit_skill_name: None,
        disable_prerequisites: true,
        confirm_plan: false,
        plan_only: false,
        thinking_mode: "auto".into(),
    };
    let assess = super::complexity::Assessment { mode: "auto".into(), level: super::complexity::Level::Low, reasons: vec![], score: 1 };
    super::mention::dispatch(&e.state, &session, &dir, &assess, vec![], "m0").await.unwrap();
    let began = Instant::now();
    let run = loop {
        let runs = e.state.db.call(|conn| crate::repo::list_managed_runs(conn, None)).await.unwrap();
        if let Some(r) = runs.into_iter().next()
            && r["settled"] == true
            && !["PREPARING", "RUNNING", "REVIEWING"].contains(&r["phase"].as_str().unwrap_or_default())
        {
            break r;
        }
        assert!(began.elapsed() < LIMIT, "mention run did not finish");
        tokio::time::sleep(Duration::from_millis(30)).await;
    };
    assert_eq!(run["phase"], "INTERRUPTED", "{run}");
    assert!(position_limits::has_refused(&run), "{run}");
    assert!(Path::new(run["candidatePath"].as_str().unwrap_or_default()).is_dir(), "candidate kept");
    let wt = run["attempts"][0]["path"].as_str().unwrap_or_default();
    assert!(!wt.is_empty() && Path::new(wt).join("a1.txt").is_file(), "worktree kept");
    let seen = e.preview(&run).await;
    assert_eq!(seen["actions"], json!(["end"]), "mention run refused by position must offer end only: {seen}");
    let end = json!({"action": "end", "revision": seen["revision"], "expectedSha": seen["expectedSha"], "idempotencyKey": "k-end-mention"});
    recovery_ops::confirm(&e.state, &e.f.session_id, run["runId"].as_str().unwrap(), &end).await.unwrap();
    let rid = run["runId"].as_str().unwrap().to_string();
    let ended = e.state.db.call(move |conn| runs::get_run(conn, &rid)).await.unwrap().unwrap();
    assert_eq!(ended["phase"], "ENDED", "{ended}");
    assert!(!recovery::visible(&e.state, &ended), "ended mention card must disappear: {ended}");
    e.f.shutdown_current().await;

    // 2. MCP dispatch_worker
    let mut e = Env::new().await;
    e.organize(true, &[("codex", json!({"writeScope": ["docs/"]}))]).await;
    e.write_script(&[("task_1", &["a1.txt"], 0)], "PASS");
    let sid = e.f.session_id.clone();
    e.state
        .db
        .call(move |conn| Ok(conn.execute("UPDATE sessions SET require_plan_approval = 0 WHERE id = ?", params![sid])?))
        .await
        .unwrap();
    let args = json!({"agent_id": "codex", "task_title": "写文件", "execution_spec": "写 a1.txt", "target_files": ["a1.txt"]});
    crate::mcp::tools::dispatch_worker(&e.state, &args, &e.f.session_id).await.unwrap();
    let began = Instant::now();
    let run = loop {
        let runs = e.state.db.call(|conn| crate::repo::list_managed_runs(conn, None)).await.unwrap();
        if let Some(r) = runs.into_iter().next()
            && r["settled"] == true
            && !["PREPARING", "RUNNING", "REVIEWING"].contains(&r["phase"].as_str().unwrap_or_default())
        {
            break r;
        }
        assert!(began.elapsed() < LIMIT, "mcp run did not finish");
        tokio::time::sleep(Duration::from_millis(30)).await;
    };
    assert_eq!(run["phase"], "INTERRUPTED", "{run}");
    assert!(position_limits::has_refused(&run), "{run}");
    assert!(Path::new(run["candidatePath"].as_str().unwrap_or_default()).is_dir(), "candidate kept");
    let wt = run["attempts"][0]["path"].as_str().unwrap_or_default();
    assert!(!wt.is_empty() && Path::new(wt).join("a1.txt").is_file(), "worktree kept");
    let seen = e.preview(&run).await;
    assert_eq!(seen["actions"], json!(["end"]), "mcp run refused by position must offer end only: {seen}");
    let end = json!({"action": "end", "revision": seen["revision"], "expectedSha": seen["expectedSha"], "idempotencyKey": "k-end-mcp"});
    recovery_ops::confirm(&e.state, &e.f.session_id, run["runId"].as_str().unwrap(), &end).await.unwrap();
    let rid = run["runId"].as_str().unwrap().to_string();
    let ended = e.state.db.call(move |conn| runs::get_run(conn, &rid)).await.unwrap().unwrap();
    assert_eq!(ended["phase"], "ENDED", "{ended}");
    assert!(!recovery::visible(&e.state, &ended), "ended mcp card must disappear: {ended}");
    e.f.shutdown_current().await;
}

// P2: start vs now truthfulness (start forbade -> never promises relax/recollect, relaxing now still refuses,
// reassign works), suggestion["refused"] lists position-blocked members, and unstaged==false never says "重收".
#[tokio::test(flavor = "multi_thread")]
async fn p2_start_vs_now_way_out_truthfulness_and_refused_list() {
    let mut e = Env::new().await;
    // Start: codex limited to docs/; opencode unrestricted; codebuddy limited to docs/; gemini recoveryPickable=false.
    e.organize(
        true,
        &[
            ("codex", json!({"writeScope": ["docs/"]})),
            ("opencode", json!({})),
            ("codebuddy", json!({"writeScope": ["docs/"]})),
            ("gemini", json!({"recoveryPickable": false})),
        ],
    )
    .await;
    // Task a1 has NO writeScope (graphVersion 0) so plan approval passes, then codex writes a1.txt (outside start's docs/).
    e.add_plan(json!([
        {"id": "a1", "title": "a1", "role": "implement", "agentId": "codex", "agentName": "codex", "executionSpec": "写文件",
         "targetFiles": [], "acceptanceCriteria": ["有文件"], "dependsOn": []},
    ]))
    .await;
    e.sql("UPDATE messages SET plan_payload_json = json_set(plan_payload_json, '$.graphVersion', 0) WHERE id = 'm1';").await;
    e.write_script(&[("a1", &["a1.txt"], 0)], "PASS");
    e.approve_plan().await;
    let run = e.wait_phase(&["INTERRUPTED", "BLOCKED"]).await;
    assert_eq!(run["phase"], "INTERRUPTED", "{run}");

    // 1. Finish summary must NOT promise "放宽" or "重收" because start forbade a1.txt!
    let summary = run["summary"].as_str().unwrap_or_default();
    assert!(!summary.contains("放宽"), "start-forbade summary must not promise 放宽: {summary}");
    assert!(!summary.contains("重收"), "start-forbade summary must not promise 重收: {summary}");

    // 2. Recovery card way_out must NOT promise "放宽" or "重收", and MUST list codebuddy + gemini in suggestion["refused"]!
    let seen = e.preview(&run).await;
    let sg = &seen["suggestion"];
    let reason = sg["reason"].as_str().unwrap_or_default();
    assert!(!reason.contains("放宽"), "start-forbade way_out must not promise 放宽: {reason}");
    assert!(!reason.contains("重收"), "start-forbade way_out must not promise 重收: {reason}");
    assert!(has(&seen, "reassign"), "{seen}");
    let refused_ids: Vec<&str> = sg["refused"].as_array().unwrap().iter().filter_map(|r| r["id"].as_str()).collect();
    assert!(refused_ids.contains(&"codebuddy") && refused_ids.contains(&"gemini"), "must list blocked members: {sg}");

    // 3. Fact check: relaxing codex in `now` STILL refuses a1.txt because `start ∩ now` keeps start's docs/!
    e.organize(true, &[("codex", json!({})), ("opencode", json!({}))]).await;
    let after_relax = e.preview(&run).await;
    assert_eq!(row(&after_relax, "a1")["status"], "blocked", "relaxing now cannot override start: {after_relax}");
    assert!(!has(&after_relax, "resume"), "resume must not be offered when start forbade it: {after_relax}");

    // 4. Reassigning to opencode (who was unrestricted at start) DOES work!
    let offer = after_relax["suggestion"]["alternatives"].as_array().unwrap().iter().find(|o| o["id"] == "opencode").unwrap();
    let reassign = json!({"action": "reassign", "taskId": "a1", "agentId": "opencode", "shown": offer["shown"],
        "revision": after_relax["revision"], "expectedSha": after_relax["expectedSha"], "idempotencyKey": "k-p2-reassign"});
    recovery_ops::confirm(&e.state, &e.f.session_id, "run_p1", &reassign).await.unwrap();
    let ready = e.preview(&e.run().await).await;
    assert!(has(&ready, "resume"), "{ready}");
    let go = json!({"action": "resume", "revision": ready["revision"], "expectedSha": ready["expectedSha"],
        "idempotencyKey": "k-p2-go", "shown": ready["shown"]});
    recovery_ops::confirm(&e.state, &e.f.session_id, "run_p1", &go).await.unwrap();
    let done = e.wait_phase(&["REVIEWED", "BLOCKED"]).await;
    assert_eq!(done["phase"], "REVIEWED", "{done}");
    e.f.shutdown_current().await;
}

// P2: remaining tries shown on reassign offer equals the exact number of attempts the new member can actually start.
#[tokio::test(flavor = "multi_thread")]
async fn p2_reassign_remaining_matches_actual_tries() {
    let mut e = Env::new().await;
    e.organize(true, &[("codex", json!({"maxAttempts": 1})), ("opencode", json!({"maxAttempts": 3}))]).await;
    e.add_plan(json!([
        {"id": "a1", "title": "a1", "role": "implement", "agentId": "codex", "agentName": "codex", "executionSpec": "写文件",
         "targetFiles": ["a1.txt"], "writeScope": ["a1.txt"], "acceptanceCriteria": ["有文件"], "dependsOn": []},
    ]))
    .await;
    e.write_script(&[("a1", &["a1.txt"], 1)], "PASS");
    e.approve_plan().await;
    let run = e.wait_phase(&["INTERRUPTED"]).await;
    let seen = e.preview(&run).await;
    let offer = seen["suggestion"]["alternatives"].as_array().unwrap().iter().find(|o| o["id"] == "opencode").unwrap();
    let promised = offer["remaining"].as_i64().unwrap();
    assert_eq!(promised, 2, "1 exit used -> 2 left (min(3-1, 3-1)): {offer}");

    let reassign = json!({"action": "reassign", "taskId": "a1", "agentId": "opencode", "shown": offer["shown"],
        "revision": seen["revision"], "expectedSha": seen["expectedSha"], "idempotencyKey": "k-p2-rem-0"});
    recovery_ops::confirm(&e.state, &e.f.session_id, "run_p1", &reassign).await.unwrap();

    // Actually start `promised` times (2 times), each exiting with code 1.
    for i in 1..=promised {
        let p = e.preview(&e.run().await).await;
        assert!(has(&p, "resume"), "try {i}/{promised} must be startable: {p}");
        let go = json!({"action": "resume", "revision": p["revision"], "expectedSha": p["expectedSha"],
            "idempotencyKey": format!("k-p2-rem-{i}"), "shown": p["shown"]});
        recovery_ops::confirm(&e.state, &e.f.session_id, "run_p1", &go).await.unwrap();
        let after = e.wait_phase(&["INTERRUPTED"]).await;
        assert_eq!(after["attempts"].as_array().unwrap().len() as i64, 1 + i);
    }
    // Attempt N+1 cannot start!
    let spent = e.preview(&e.run().await).await;
    assert!(!has(&spent, "resume"), "attempt N+1 must not be startable: {spent}");
    assert_eq!(row(&spent, "a1")["remaining"], 0, "{spent}");
    e.f.shutdown_current().await;
}

// P3: user-clicked publish binds positionNotice (full file list + reason) into shown digest on both Git and localFolder,
// rejects SHOWN_MISSING / SHOWN_CHANGED when notice appears or changes, and stays byte-identical when absent.
#[tokio::test(flavor = "multi_thread")]
async fn p3_publish_position_notice_and_shown() {
    let mut e = Env::new().await;
    e.organize(true, &[("codex", json!({})), ("opencode", json!({}))]).await;
    e.add_plan(json!([
        {"id": "a1", "title": "a1", "role": "implement", "agentId": "codex", "agentName": "codex", "executionSpec": "写文件",
         "targetFiles": ["a1.txt", "docs/d1.txt"], "writeScope": ["a1.txt", "docs"], "acceptanceCriteria": ["有文件"], "dependsOn": []},
    ]))
    .await;
    // Trigger CLI exit first, then resume so the run lands in REVIEWED (waiting for user's manual publish).
    e.write_script(&[("a1", &["a1.txt", "docs/d1.txt"], 1)], "PASS");
    e.approve_plan().await;
    let inter = e.wait_phase(&["INTERRUPTED"]).await;
    e.write_script(&[("a1", &["a1.txt", "docs/d1.txt"], 0)], "PASS");
    let p0 = e.preview(&inter).await;
    let go0 = json!({"action": "resume", "revision": p0["revision"], "expectedSha": p0["expectedSha"],
        "idempotencyKey": "k-p3-0", "shown": p0["shown"]});
    recovery_ops::confirm(&e.state, &e.f.session_id, "run_p1", &go0).await.unwrap();
    let reviewed = e.wait_phase(&["REVIEWED"]).await;
    let head = git(&e.f.workspace, &["rev-parse", "HEAD"]);

    // 1. Before narrowing: no positionNotice, no shown on Git publish card.
    let plain = e.preview(&reviewed).await;
    assert!(plain.get("positionNotice").is_none() && plain.get("shown").is_none(), "{plain}");

    // 2. Narrow codex to docs/ (a1.txt is now out of scope), then click publish WITHOUT shown -> REFUSED, HEAD untouched!
    e.organize(true, &[("codex", json!({"writeScope": ["docs/"]})), ("opencode", json!({}))]).await;
    let stale_pub = json!({"action": "publish", "revision": plain["revision"], "expectedSha": plain["expectedSha"],
        "idempotencyKey": "k-p3-stale-1"});
    let err = recovery_ops::confirm(&e.state, &e.f.session_id, "run_p1", &stale_pub).await.unwrap_err();
    assert_eq!(err.code, Some(shown::MISSING), "{err:?}");
    assert_eq!(git(&e.f.workspace, &["rev-parse", "HEAD"]), head, "HEAD must not move on SHOWN_MISSING");

    // 3. Re-inspect: positionNotice lists ["a1.txt"] and shown is present.
    let noticed1 = e.preview(&reviewed).await;
    assert_eq!(noticed1["positionNotice"][0]["files"], json!(["a1.txt"]), "{noticed1}");
    assert!(noticed1["shown"].is_string(), "{noticed1}");

    // 4. Narrow further to canWrite: false -> file list changes to ["a1.txt", "docs/d1.txt"].
    // Clicking publish with OLD shown -> REFUSED (SHOWN_CHANGED), HEAD untouched!
    e.organize(true, &[("codex", json!({"canWrite": false})), ("opencode", json!({}))]).await;
    let changed_pub = json!({"action": "publish", "revision": noticed1["revision"], "expectedSha": noticed1["expectedSha"],
        "idempotencyKey": "k-p3-stale-2", "shown": noticed1["shown"]});
    let err2 = recovery_ops::confirm(&e.state, &e.f.session_id, "run_p1", &changed_pub).await.unwrap_err();
    assert_eq!(err2.code, Some(shown::CHANGED), "{err2:?}");
    assert_eq!(git(&e.f.workspace, &["rev-parse", "HEAD"]), head, "HEAD must not move on SHOWN_CHANGED");

    // 5. Re-inspect with full file list and click publish with fresh shown -> SUCCEEDS!
    let noticed2 = e.preview(&reviewed).await;
    let files2 = noticed2["positionNotice"][0]["files"].as_array().unwrap();
    assert!(files2.contains(&json!("a1.txt")) && files2.contains(&json!("docs/d1.txt")), "{noticed2}");
    let ok_pub = json!({"action": "publish", "revision": noticed2["revision"], "expectedSha": noticed2["expectedSha"],
        "idempotencyKey": "k-p3-ok", "shown": noticed2["shown"]});
    recovery_ops::confirm(&e.state, &e.f.session_id, "run_p1", &ok_pub).await.unwrap();
    assert_ne!(git(&e.f.workspace, &["rev-parse", "HEAD"]), head, "HEAD must advance after confirmed publish");
    assert_eq!(e.run().await["phase"], "PUBLISHED");

    // 6. Local folder write_back digest without notice is byte-for-byte pinned to the pre-change 3-part digest.
    let fixed_run = json!({"sessionId": "s-const", "runId": "run_const", "goal": "g",
        "candidateBranch": "b", "candidateSha": "c", "workspaceKey": "/nonexistent-const-ws"});
    let (plain_digest, with_notice_digest, check_changed, check_ok) = e
        .state
        .db
        .call(move |conn| {
            let d0 = shown::write_back(conn, &fixed_run)?;
            let parts = shown::write_back_parts(conn, &fixed_run)?;
            assert_eq!(d0, shown::write_back_from_parts(&parts, &[]));
            let notice = vec![json!({"taskId": "a1", "files": ["a1.txt"], "reason": "r"})];
            let d1 = shown::write_back_from_parts(&parts, &notice);
            let err = shown::check_write_back_with_notice(conn, &fixed_run, &notice, Some(&d0)).unwrap_err();
            let ok = shown::check_write_back_with_notice(conn, &fixed_run, &notice, Some(&d1)).is_ok();
            Ok((d0, d1, err.code, ok))
        })
        .await
        .unwrap();
    // Pinned pre-change constant for fixed_run (3-part sha256 digest without positionNotice).
    assert_eq!(plain_digest, "caf34392adf63842f76b96924d7ff50a-74234e98afe7498fb5daf1f36ac2d78a-7676e7458ae47c60c1588200f6e256eb");
    assert_ne!(plain_digest, with_notice_digest);
    assert_eq!(check_changed, Some(shown::CHANGED));
    assert!(check_ok);
    e.f.shutdown_current().await;
}

// P4: recollect verifies content fingerprints (blobs) recorded at refusal time.
// Tampering with an in-scope file in the worktree after refusal -> recollect refuses without changing candidate;
// keeping original content -> recollect succeeds.
#[tokio::test(flavor = "multi_thread")]
async fn p4_recollect_verifies_blobs() {
    let mut e = Env::new().await;
    e.organize(true, &[("codex", json!({})), ("opencode", json!({}))]).await;
    e.add_plan(json!([
        {"id": "a1", "title": "a1", "role": "implement", "agentId": "codex", "agentName": "codex", "executionSpec": "写文件",
         "targetFiles": ["src/ok.txt", "a1.txt"], "writeScope": ["src", "a1.txt"], "acceptanceCriteria": ["有文件"], "dependsOn": []},
    ]))
    .await;
    e.write_script(&[("a1", &["src/ok.txt", "a1.txt"], 0)], "PASS");
    e.sql(
        "CREATE TRIGGER narrow_p4 AFTER UPDATE ON thread_nodes
         WHEN NEW.status = 'REVIEWING' AND NEW.agent_id = 'codex'
         BEGIN UPDATE org_positions SET grants_json = json_set(grants_json, '$.writeScope', json('[\"src/\"]')) WHERE id = 'pos_0000000000000000'; END;",
    )
    .await;
    e.approve_plan().await;
    let run = e.wait_phase(&["INTERRUPTED"]).await;
    e.sql("DROP TRIGGER narrow_p4;").await;
    let cand_sha_before = run["candidateSha"].as_str().unwrap().to_string();

    // Relax codex, then tamper with the IN-SCOPE file src/ok.txt in codex's worktree.
    e.organize(true, &[("codex", json!({})), ("opencode", json!({}))]).await;
    let relaxed = e.preview(&run).await;
    assert!(has(&relaxed, "resume"), "{relaxed}");
    let wt = row(&relaxed, "a1")["worktree"].as_str().unwrap().to_string();
    let orig = std::fs::read_to_string(Path::new(&wt).join("src/ok.txt")).unwrap();
    std::fs::write(Path::new(&wt).join("src/ok.txt"), "tampered after refusal\n").unwrap();

    let go1 = json!({"action": "resume", "revision": relaxed["revision"], "expectedSha": relaxed["expectedSha"],
        "idempotencyKey": "k-p4-tampered", "shown": relaxed["shown"]});
    let err = recovery_ops::confirm(&e.state, &e.f.session_id, "run_p1", &go1).await.unwrap_err();
    assert!(err.message.contains("成果目录在被拦下之后变过"), "{err:?}");
    assert_eq!(e.run().await["candidateSha"], cand_sha_before, "candidate must not change when blobs mismatch");
    assert!(Path::new(&wt).is_dir(), "worktree must remain intact");

    // Restore original content -> recollect succeeds!
    std::fs::write(Path::new(&wt).join("src/ok.txt"), orig).unwrap();
    let relaxed2 = e.preview(&e.run().await).await;
    let go2 = json!({"action": "resume", "revision": relaxed2["revision"], "expectedSha": relaxed2["expectedSha"],
        "idempotencyKey": "k-p4-restored", "shown": relaxed2["shown"]});
    recovery_ops::confirm(&e.state, &e.f.session_id, "run_p1", &go2).await.unwrap();
    let done = e.wait_phase(&["REVIEWED", "BLOCKED"]).await;
    assert_eq!(done["phase"], "REVIEWED", "{done}");
    e.f.shutdown_current().await;
}

// P5-1: before_merge must check EVERY task, not just the last one (multi-member: a1=codex narrowed, b1=opencode ok).
#[tokio::test(flavor = "multi_thread")]
async fn p5_before_merge_multi_member_first_task_narrowed() {
    let mut e = Env::new().await;
    // codex has maxTasksPerRun=1 so a1 runs on codex and b1 MUST run on opencode.
    e.organize(true, &[("codex", json!({"maxTasksPerRun": 1})), ("opencode", json!({}))]).await;
    e.add_plan(json!([
        {"id": "a1", "title": "a1", "role": "implement", "agentId": "codex", "agentName": "codex", "executionSpec": "写文件",
         "targetFiles": ["a1.txt"], "writeScope": ["a1.txt"], "acceptanceCriteria": ["有文件"], "dependsOn": []},
        {"id": "b1", "title": "b1", "role": "implement", "agentId": "opencode", "agentName": "opencode", "executionSpec": "写文件",
         "targetFiles": ["b1.txt"], "writeScope": ["b1.txt"], "acceptanceCriteria": ["有文件"], "dependsOn": ["a1"]},
    ]))
    .await;
    e.write_script(&[("a1", &["a1.txt"], 0), ("b1", &["b1.txt"], 0)], "PASS");
    let head = git(&e.f.workspace, &["rev-parse", "HEAD"]);
    // Narrow ONLY codex (first task a1) at PUBLISHING; opencode (last task b1) stays unrestricted!
    e.sql(
        "CREATE TRIGGER narrow_first_ins AFTER INSERT ON app_settings
         WHEN NEW.key = 'orchestration_run:run_p1' AND json_extract(NEW.value_json, '$.phase') = 'PUBLISHING'
         BEGIN UPDATE org_positions SET grants_json = json_set(grants_json, '$.writeScope', json('[\"docs/\"]')) WHERE id = 'pos_0000000000000000'; END;
         CREATE TRIGGER narrow_first_upd AFTER UPDATE ON app_settings
         WHEN NEW.key = 'orchestration_run:run_p1' AND json_extract(NEW.value_json, '$.phase') = 'PUBLISHING'
         BEGIN UPDATE org_positions SET grants_json = json_set(grants_json, '$.writeScope', json('[\"docs/\"]')) WHERE id = 'pos_0000000000000000'; END;",
    )
    .await;
    e.approve_plan().await;
    let run = e.wait_phase(&["INTERRUPTED", "PUBLISHED", "BLOCKED"]).await;
    e.sql("DROP TRIGGER narrow_first_ins; DROP TRIGGER narrow_first_upd;").await;
    let a1_who = run["attempts"].as_array().unwrap().iter().find(|a| a["taskId"] == "a1").unwrap()["agentId"].as_str().unwrap();
    let b1_who = run["attempts"].as_array().unwrap().iter().find(|a| a["taskId"] == "b1").unwrap()["agentId"].as_str().unwrap();
    assert_eq!(a1_who, "codex", "a1 must have been executed by codex: {run}");
    assert_ne!(b1_who, "codex", "b1 must have been executed by another member (not codex): {run}");
    assert_eq!(git(&e.f.workspace, &["rev-parse", "HEAD"]), head, "HEAD must not move when first task narrowed");
    assert_eq!(run["phase"], "INTERRUPTED", "{run}");
    assert_eq!(run["blockReason"], position_limits::SCOPE_REFUSED, "{run}");
    e.f.shutdown_current().await;
}

// P5-2: recollect itself must check write scope even when called directly (bypassing inspect / verify_refused).
#[tokio::test(flavor = "multi_thread")]
async fn p5_recollect_direct_checks_scope() {
    let mut e = Env::new().await;
    e.organize(true, &[("codex", json!({})), ("opencode", json!({}))]).await;
    e.add_plan(two_tasks(true)).await;
    e.write_script(&[("a1", &["a1.txt"], 0), ("b1", &["b1.txt"], 0)], "PASS");
    e.sql(
        "CREATE TRIGGER narrow_p5_2 AFTER UPDATE ON thread_nodes
         WHEN NEW.status = 'REVIEWING' AND NEW.agent_id = 'codex'
         BEGIN UPDATE org_positions SET grants_json = json_set(grants_json, '$.writeScope', json('[\"docs/\"]')) WHERE id = 'pos_0000000000000000'; END;",
    )
    .await;
    e.approve_plan().await;
    let run = e.wait_phase(&["INTERRUPTED"]).await;
    e.sql("DROP TRIGGER narrow_p5_2;").await;

    let base = git_run::Base {
        repository: run["repository"].as_str().unwrap().into(),
        original_sha: run["originalSha"].as_str().unwrap().into(),
        original_branch: run["originalBranch"].as_str().unwrap().into(),
        workspace: run["workspace"].as_str().unwrap().into(),
    };
    let integ = RunIntegration::reconnect(
        &base,
        Path::new(run["candidatePath"].as_str().unwrap()),
        run["candidateBranch"].as_str().unwrap(),
        run["candidateSha"].as_str().unwrap(),
    )
    .await
    .unwrap();
    let task = &run["tasks"][0];
    let attempt = run["attempts"].as_array().unwrap().iter().find(|a| a["taskId"] == "a1").unwrap();
    // Call recollect directly while codex is STILL narrowed to docs/ -> MUST refuse!
    let err = position_limits::recollect(&e.state, &run, &integ, task, attempt).await.unwrap_err();
    assert!(err.contains("写入范围") || err.contains("a1.txt"), "recollect must enforce scope directly: {err}");
    e.f.shutdown_current().await;
}

// P5-3: verify_refused must keep refused recovery card blocked (fail-closed) when org becomes unreadable,
// pointing user to Settings -> Team -> Organization.
#[tokio::test(flavor = "multi_thread")]
async fn p5_verify_refused_unreadable_org_stays_blocked() {
    let mut e = Env::new().await;
    e.organize(true, &[("codex", json!({})), ("opencode", json!({}))]).await;
    e.add_plan(two_tasks(true)).await;
    e.write_script(&[("a1", &["a1.txt"], 0), ("b1", &["b1.txt"], 0)], "PASS");
    e.sql(
        "CREATE TRIGGER narrow_p5_3 AFTER UPDATE ON thread_nodes
         WHEN NEW.status = 'REVIEWING' AND NEW.agent_id = 'codex'
         BEGIN UPDATE org_positions SET grants_json = json_set(grants_json, '$.writeScope', json('[\"docs/\"]')) WHERE id = 'pos_0000000000000000'; END;",
    )
    .await;
    e.approve_plan().await;
    let run = e.wait_phase(&["INTERRUPTED"]).await;
    e.sql("DROP TRIGGER narrow_p5_3;").await;

    // Corrupt org_positions -> verify_refused must still block and point to settings page.
    e.sql(SPOIL).await;
    let seen = e.preview(&run).await;
    let a1 = row(&seen, "a1");
    assert_eq!(a1["status"], "blocked", "unreadable org must NOT be treated as relaxed: {seen}");
    assert!(!has(&seen, "resume"), "resume must not be offered when org is unreadable: {seen}");
    let reason = a1["reason"].as_str().unwrap_or_default();
    assert!(reason.contains("设置 → 团队 → 组织架构"), "must point to settings page: {reason}");
    e.f.shutdown_current().await;
}

impl Env {
    pub(crate) async fn add_narrow_on_reviewing(&self, trigger: &str, agent_filter: Option<&str>, pos_id: Option<&str>) {
        let when = match agent_filter {
            Some(a) => format!("WHEN NEW.status = 'REVIEWING' AND NEW.agent_id = '{a}'"),
            None => "WHEN NEW.status = 'REVIEWING'".to_string(),
        };
        let where_clause = match pos_id {
            Some(p) => format!(" WHERE id = '{p}'"),
            None => String::new(),
        };
        self.sql(&format!(
            "CREATE TRIGGER {trigger} AFTER UPDATE ON thread_nodes {when}
             BEGIN UPDATE org_positions SET grants_json = json_set(grants_json, '$.writeScope', json('[\"docs/\"]')){where_clause}; END;"
        ))
        .await;
    }

    pub(crate) async fn add_narrow_on_claim(&self, trigger: &str) {
        self.sql(&format!(
            "CREATE TRIGGER {trigger} AFTER INSERT ON app_settings
             WHEN NEW.key LIKE 'recovery_claim:%'
             BEGIN UPDATE org_positions SET grants_json = json_set(grants_json, '$.writeScope', json('[\"docs/\"]')) WHERE id = 'pos_0000000000000000'; END;"
        ))
        .await;
    }

    pub(crate) async fn set_dangling_position(&self, agent_id: &str) {
        self.sql(&format!(
            "PRAGMA foreign_keys = OFF; UPDATE org_members SET position_id = 'pos_deleted_ghost' WHERE agent_id = '{agent_id}'; PRAGMA foreign_keys = ON;"
        ))
        .await;
    }

    pub(crate) async fn swap_position(&self, agent_id: &str, pos_name: &str, scope: Value) {
        let draft: org::model::Draft = serde_json::from_value(json!({
            "enforced": true,
            "rules": {"subtreeDispatch": false, "reviewerOutranks": false},
            "departments": [],
            "positions": [{
                "id": "pos_9999999999999999", "name": pos_name, "rank": 5, "badge": "teal",
                "grants": {"canSupervise": true, "canReview": true, "canWrite": true,
                    "roles": ["design", "implement", "verify", "docs"],
                    "autoDispatch": true, "advisable": true, "mentionable": true, "mcpDispatchable": true, "recoveryPickable": true,
                    "writeScope": scope, "timeLimitSecs": null, "maxTasksPerRun": null, "maxAttempts": null},
                "duties": {"summary": "职责", "items": [], "focusRoles": [], "tags": []}, "payMultiplierPct": 100, "sortOrder": 0
            }],
            "members": [{"agentId": agent_id, "positionId": "pos_9999999999999999", "departmentId": null, "reportsTo": null, "personalDuty": "", "limits": {}}]
        }))
        .unwrap();
        self.state
            .db
            .call(move |conn| {
                let rev = org::store::load(conn)?.revision;
                assert!(org::store::replace(conn, rev, draft, |_, _| Ok(())).is_ok());
                Ok(())
            })
            .await
            .unwrap();
    }
}

pub(crate) async fn replace_single_member_org(state: &crate::server::Shared, agent_id: &str) {
    let draft: org::model::Draft = serde_json::from_value(json!({
        "enforced": true,
        "rules": {"subtreeDispatch": false, "reviewerOutranks": false},
        "departments": [],
        "positions": [{
            "id": "pos_0000000000000000", "name": "员工", "rank": 5, "badge": "teal",
            "grants": {"canSupervise": true, "canReview": true, "canWrite": true,
                "roles": ["design", "implement", "verify", "docs"],
                "autoDispatch": true, "advisable": true, "mentionable": true, "mcpDispatchable": true, "recoveryPickable": true,
                "writeScope": [], "timeLimitSecs": null, "maxTasksPerRun": null, "maxAttempts": null},
            "duties": {"summary": "职责", "items": [], "focusRoles": [], "tags": []}, "payMultiplierPct": 100, "sortOrder": 0
        }],
        "members": [{"agentId": agent_id, "positionId": "pos_0000000000000000", "departmentId": null, "reportsTo": null, "personalDuty": "", "limits": {}}]
    }))
    .unwrap();
    state
        .db
        .call(move |conn| {
            let rev = org::store::load(conn)?.revision;
            assert!(org::store::replace(conn, rev, draft, |_, _| Ok(())).is_ok());
            Ok(())
        })
        .await
        .unwrap();
}

pub(crate) async fn add_narrow_on_publishing_triggers(state: &crate::server::Shared, run_key: &str) {
    let sql = format!(
        "CREATE TRIGGER narrow_q1_local_ins AFTER INSERT ON app_settings
         WHEN NEW.key = '{run_key}' AND json_extract(NEW.value_json, '$.phase') = 'PUBLISHING'
         BEGIN UPDATE org_positions SET grants_json = json_set(grants_json, '$.writeScope', json('[\"docs/\"]')) WHERE id = 'pos_0000000000000000'; END;
         CREATE TRIGGER narrow_q1_local_upd AFTER UPDATE ON app_settings
         WHEN NEW.key = '{run_key}' AND json_extract(NEW.value_json, '$.phase') = 'PUBLISHING'
         BEGIN UPDATE org_positions SET grants_json = json_set(grants_json, '$.writeScope', json('[\"docs/\"]')) WHERE id = 'pos_0000000000000000'; END;"
    );
    state.db.call(move |conn| Ok(conn.execute_batch(&sql)?)).await.unwrap();
}
