//! Guard tests for K16: `@member` direct mention and MCP `dispatch_worker` when positions narrow,
//! a member is removed, a position is lost, or the organization becomes unreadable between the
//! initial `given::check` and the actual dispatch.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tokio::sync::mpsc;

use super::super::complexity::{Assessment, Level};
use super::super::local_run_tests::git_repo;
use super::super::recovery_matrix_tests::{find_on_path, write_stub};
use super::super::{exit_confirm, intent, plugins};
use super::{dispatch, test_hook, test_org};
use crate::mcp::tools;
use crate::repo;
use crate::server::Shared;
use crate::util::TestDir;

struct Env {
    _data: TestDir,
    repo: TestDir,
    _bin: TestDir,
    stub_log: PathBuf,
    state: Shared,
    session_id: String,
    events: mpsc::UnboundedReceiver<Value>,
}

impl Env {
    async fn new(label: &str) -> Env {
        let (data, state) = exit_confirm::test_state(&format!("{label}-data"));
        let repo = git_repo(&format!("{label}-repo")).await;
        let bin = crate::util::test_dir(&format!("{label}-bin"));
        let stub_log = bin.join("stub-calls.log");
        let script_json = bin.join("script.json");
        std::fs::write(
            &script_json,
            json!({
                "steps": [{ "action": "write", "file": "说明.txt", "content": "已改\n", "summary": "改好了" }]
            })
            .to_string(),
        )
        .unwrap();
        let node = find_on_path("node");
        let stub = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packages/kernel-conformance/stubs/scripted-cli.mjs");
        let stub = super::super::git_run::realpath(&stub).unwrap();
        let mut clis = Vec::new();
        for id in ["claude", "gemini", "qwen"] {
            let exe = write_stub(&bin, id, &node, &stub, &stub_log, &script_json);
            clis.push(json!({
                "id": id,
                "name": id,
                "displayName": id,
                "installed": true,
                "executablePath": exe.to_string_lossy()
            }));
        }
        *state.cli_store.write().unwrap() = clis;
        let folder = repo.to_string_lossy().into_owned();
        let ws = folder.clone();
        let session_id: String = state
            .db
            .call(move |conn| {
                let created = repo::create_session(
                    conn,
                    repo::NewSession {
                        title: Some("K16测试".into()),
                        workspace_path: Some(ws.clone()),
                        supervisor_agent_id: Some("claude".into()),
                        require_plan_approval: None,
                    },
                    &ws,
                    "claude",
                )?;
                let sid = created["id"].as_str().unwrap().to_string();
                repo::write_setting(conn, "cli_model_overrides", &json!({ "gemini": "test-free", "qwen": "test-free" }))?;
                let catalog = plugins::catalog(conn, &sid, &[])?.unwrap();
                if let Some(item) = catalog["items"].as_array().unwrap().iter().find(|i| i["id"] == "mcp:dispatch_worker") {
                    let grant = json!({ "id": item["id"], "enabled": true, "confirmed": true, "revision": item["revision"] });
                    plugins::change(conn, &sid, &grant, &[])?;
                }
                // Triggers to record exact chronological DB writes for session status, skill usage, runs, and threads.
                conn.execute_batch(
                    "CREATE TABLE executing_touches (at_status TEXT);
                     CREATE TRIGGER track_executing AFTER UPDATE ON sessions WHEN NEW.plan_status = 'EXECUTING' AND OLD.plan_status != 'EXECUTING'
                     BEGIN INSERT INTO executing_touches VALUES (NEW.plan_status); END;
                     CREATE TABLE audit_log (seq INTEGER PRIMARY KEY AUTOINCREMENT, entry TEXT NOT NULL);
                     CREATE TRIGGER audit_session AFTER UPDATE ON sessions
                     WHEN NEW.plan_status != OLD.plan_status OR NEW.progress != OLD.progress
                     BEGIN INSERT INTO audit_log(entry) VALUES ('DB:SESSION:' || NEW.plan_status || ':' || printf('%.1f', NEW.progress)); END;
                     CREATE TRIGGER audit_skill_ins AFTER INSERT ON app_settings
                     WHEN NEW.key LIKE 'plugins:v1:%'
                     BEGIN INSERT INTO audit_log(entry) VALUES ('DB:SKILL_USE'); END;
                     CREATE TRIGGER audit_skill_upd AFTER UPDATE ON app_settings
                     WHEN NEW.key LIKE 'plugins:v1:%'
                     BEGIN INSERT INTO audit_log(entry) VALUES ('DB:SKILL_USE'); END;
                     CREATE TRIGGER audit_run_ins AFTER INSERT ON app_settings
                     WHEN NEW.key LIKE 'orchestration_run:%'
                     BEGIN INSERT INTO audit_log(entry) VALUES ('DB:RUN:' || json_extract(NEW.value_json, '$.phase')); END;
                     CREATE TRIGGER audit_run_upd AFTER UPDATE ON app_settings
                     WHEN NEW.key LIKE 'orchestration_run:%'
                     BEGIN INSERT INTO audit_log(entry) VALUES ('DB:RUN:' || json_extract(NEW.value_json, '$.phase')); END;
                     CREATE TRIGGER audit_thread_ins AFTER INSERT ON thread_nodes
                     BEGIN INSERT INTO audit_log(entry) VALUES ('DB:THREAD:' || NEW.status); END;",
                )?;
                Ok(sid)
            })
            .await
            .unwrap();
        // Add a granted prerequisite worker skill under `.agenthub/skills` so we verify skill_use::record_use.
        let skills_dir = repo.join(".agenthub").join("skills");
        std::fs::create_dir_all(&skills_dir).unwrap();
        std::fs::write(
            skills_dir.join("k16-prereq.md"),
            "---\nname: k16-prereq\ndescription: K16 prereq skill\nisPrerequisite: true\nprerequisiteScope: worker\n---\n遵守规范。\n",
        )
        .unwrap();
        let sid = session_id.clone();
        let ws = folder.clone();
        let state_clone = state.clone();
        let discovered = tokio::task::spawn_blocking(move || state_clone.skills.list(Some(std::path::Path::new(&ws)))).await.unwrap();
        let prereq_skill = discovered.iter().find(|s| s.name == "k16-prereq").expect("prereq skill must be discovered");
        let prereq_key = plugins::skill_key(prereq_skill);
        state
            .db
            .call(move |conn| {
                let catalog = plugins::catalog(conn, &sid, &discovered)?.unwrap();
                let mut granted = false;
                for item in catalog["items"].as_array().unwrap() {
                    if item["id"].as_str() == Some(prereq_key.as_str()) {
                        let grant = json!({ "id": item["id"], "enabled": true, "confirmed": true, "revision": item["revision"] });
                        plugins::change(conn, &sid, &grant, &discovered)?;
                        granted = true;
                    }
                }
                assert!(granted, "prereq skill must be granted");
                Ok(())
            })
            .await
            .unwrap();
        let events = state.hub.tap_for_test();
        Env { _data: data, repo, _bin: bin, stub_log, state, session_id, events }
    }

    async fn unasked(&self) {
        let sid = self.session_id.clone();
        self.state
            .db
            .call(move |conn| Ok(conn.execute("UPDATE sessions SET require_plan_approval = 0 WHERE id = ?1", [sid])?))
            .await
            .unwrap();
    }

    async fn session(&self) -> Value {
        let sid = self.session_id.clone();
        self.state.db.call(move |conn| repo::get_session(conn, &sid)).await.unwrap().unwrap()
    }

    async fn clear_audit(&self) {
        self.state.db.call(|conn| Ok(conn.execute("DELETE FROM audit_log", [])?)).await.unwrap();
    }

    async fn audit_log(&self) -> Vec<String> {
        self.state
            .db
            .call(|conn| {
                let mut stmt = conn.prepare("SELECT entry FROM audit_log ORDER BY seq ASC")?;
                let rows = stmt.query_map([], |r| r.get::<_, String>(0))?.filter_map(Result::ok).collect();
                Ok(rows)
            })
            .await
            .unwrap()
    }

    async fn executing_touches(&self) -> i64 {
        self.state.db.call(|conn| Ok(conn.query_row("SELECT count(*) FROM executing_touches", [], |r| r.get(0))?)).await.unwrap()
    }

    async fn messages(&self) -> Vec<Value> {
        let sid = self.session_id.clone();
        self.state.db.call(move |conn| repo::list_messages(conn, &sid)).await.unwrap()
    }

    async fn threads(&self) -> Vec<Value> {
        let sid = self.session_id.clone();
        self.state.db.call(move |conn| repo::list_threads(conn, &sid)).await.unwrap()
    }

    async fn runs(&self) -> Vec<Value> {
        self.state
            .db
            .call(|conn| {
                let mut stmt = conn.prepare("SELECT value_json FROM app_settings WHERE key LIKE 'orchestration_run:%'")?;
                let rows = stmt
                    .query_map([], |r| r.get::<_, String>(0))?
                    .filter_map(Result::ok)
                    .filter_map(|s| serde_json::from_str::<Value>(&s).ok())
                    .collect();
                Ok(rows)
            })
            .await
            .unwrap()
    }

    async fn skill_uses(&self) -> f64 {
        let ws = self.repo.to_string_lossy().into_owned();
        self.state.db.call(move |conn| Ok(plugins::usage(conn, &ws)?["calls"].as_f64().unwrap_or(0.0))).await.unwrap()
    }

    async fn branches(&self) -> Vec<String> {
        let out = crate::worktree::git(&self.repo, &["branch", "--list", "--format=%(refname:short)"]).await;
        assert!(out.ok, "{out:?}");
        out.stdout.lines().map(str::trim).filter(|l| !l.is_empty()).map(str::to_string).collect()
    }

    fn stub_calls(&self) -> Vec<Value> {
        let Ok(raw) = std::fs::read_to_string(&self.stub_log) else { return vec![] };
        raw.lines().filter_map(|l| serde_json::from_str(l).ok()).collect()
    }

    fn drain_events_for(&mut self, member: &str) -> Vec<String> {
        let mut out = Vec::new();
        while let Ok(ev) = self.events.try_recv() {
            let kind = ev["type"].as_str().unwrap_or("?").to_string();
            let detail = match kind.as_str() {
                "SESSION_UPDATED" => format!(
                    "SESSION_UPDATED({}:{:.1})",
                    ev["session"]["planStatus"].as_str().unwrap_or("?"),
                    ev["session"]["progress"].as_f64().unwrap_or(-1.0)
                ),
                "MESSAGE_ADDED" => format!(
                    "MESSAGE_ADDED({}:{})",
                    ev["message"]["type"].as_str().unwrap_or("?"),
                    ev["message"]["senderName"].as_str().unwrap_or("?")
                ),
                "THREAD_UPDATED" => format!("THREAD_UPDATED({})", ev["thread"]["status"].as_str().unwrap_or("?")),
                "AGENTS_UPDATED" => {
                    let level = ev["agents"]
                        .as_array()
                        .and_then(|arr| arr.iter().find(|a| a["id"] == member))
                        .and_then(|a| a["quota"]["thinkingLevel"].as_str())
                        .unwrap_or("none");
                    format!("AGENTS_UPDATED({member}:{level})")
                }
                _ => kind,
            };
            out.push(detail);
        }
        out
    }

    fn drain_events(&mut self) -> Vec<String> {
        self.drain_events_for("")
    }

    async fn mention(&self, target: &str) -> Result<(), String> {
        let request = intent::Request {
            content: "改 说明.txt",
            skill_name: None,
            target_agent_id: Some(target),
            thinking_mode: None,
            disable_prerequisites: false,
            attachment_count: 0,
        };
        let directive = intent::parse(&request, &self.state.agents(None).await.unwrap());
        let assessment = Assessment { mode: "auto".into(), level: Level::High, score: 0, reasons: vec![] };
        dispatch(&self.state, &self.session().await, &directive, &assessment, vec![], "m_user").await
    }

    async fn mcp_dispatch(&self, target: &str) -> Result<Value, crate::error::ApiError> {
        self.unasked().await;
        let call = json!({
            "agent_id": target,
            "task_title": "改说明",
            "execution_spec": "改 说明.txt",
            "target_files": ["说明.txt"]
        });
        tools::dispatch_worker(&self.state, &call, &self.session_id).await
    }

    async fn assert_nothing_left(&self, member: &str, level_before: &Option<String>, expected_exec_touches: i64, label: &str) {
        assert!(self.stub_calls().is_empty(), "{label}: worker process must not start");
        assert_eq!(self.executing_touches().await, expected_exec_touches, "{label}: session EXECUTING touch count");
        let sess = self.session().await;
        assert_eq!((sess["planStatus"].as_str(), sess["progress"].as_f64()), (Some("IDLE"), Some(0.0)), "{label}: session state");
        let level_after = self.state.quotas.quota(member).and_then(|q| q["thinkingLevel"].as_str().map(str::to_string));
        assert_eq!(&level_after, level_before, "{label}: thinking level must match expected");
        assert_eq!(self.skill_uses().await, 0.0, "{label}: skill usage must not be recorded");
        assert!(self.runs().await.is_empty(), "{label}: no run record may be left");
        assert!(self.threads().await.is_empty(), "{label}: no thread record may be left");
        assert!(self.state.orchestrator.registry().all().is_empty(), "{label}: no active run in registry");
        assert_eq!(self.branches().await, vec!["main".to_string()], "{label}: no candidate branch may be left");
    }

    async fn end(self) {
        self.state.orchestrator.shut_down();
    }
}

fn plain_rules() -> Value {
    json!({"subtreeDispatch": false, "reviewerOutranks": false})
}

fn draft_json(enforced: bool, members: &[(&str, Value)], rules: Value) -> Value {
    let position = |i: usize, change: &Value| {
        let mut grants = json!({
            "canSupervise": true, "canReview": true, "canWrite": true,
            "roles": ["design", "implement", "verify", "docs"],
            "autoDispatch": true, "advisable": true, "mentionable": true,
            "mcpDispatchable": true, "recoveryPickable": true,
            "writeScope": [], "timeLimitSecs": null, "maxTasksPerRun": null, "maxAttempts": null
        });
        if let Some(obj) = change.as_object() {
            grants.as_object_mut().unwrap().extend(obj.clone());
        }
        let names = ["员工", "主管", "顾问"];
        json!({
            "id": format!("pos_{i:016}"),
            "name": names.get(i).copied().unwrap_or("成员"),
            "rank": 5,
            "badge": "teal",
            "grants": grants,
            "duties": {"summary": "职责", "items": [], "focusRoles": [], "tags": []},
            "payMultiplierPct": 100,
            "sortOrder": i
        })
    };
    let positions: Vec<Value> = members.iter().enumerate().map(|(i, (_, c))| position(i, c)).collect();
    let seats: Vec<Value> = members
        .iter()
        .enumerate()
        .map(|(i, (id, _))| {
            json!({
                "agentId": id,
                "positionId": format!("pos_{i:016}"),
                "departmentId": null,
                "reportsTo": null,
                "personalDuty": "",
                "limits": {}
            })
        })
        .collect();
    json!({
        "enforced": enforced,
        "rules": rules,
        "positions": positions,
        "departments": [],
        "members": seats
    })
}

#[tokio::test(flavor = "multi_thread")]
async fn mention_allowed_recording_matches_baseline_order() {
    // Baseline 1c86586d `mention.rs::start` write & event sequence (identical whether enforcement is off or on-and-allowed):
    //   1. set_thinking_level("gemini", "high") + agents_updated -> Event AGENTS_UPDATED(gemini:high)
    //   2. store::set_status(..., "EXECUTING", Some(10.0))       -> DB:SESSION:EXECUTING:10.0, Event SESSION_UPDATED(EXECUTING:10.0)
    //   3. skill_use::record_use (prereq worker skill)           -> DB:SKILL_USE
    //   4. dispatch::dispatch:
    //        persist_logged("PREPARING")                         -> DB:RUN:PREPARING
    //        create_thread("PENDING") + save_run("PREPARING")    -> DB:THREAD:PENDING, DB:RUN:PREPARING, Event THREAD_UPDATED(PENDING)
    //        store::set_status(..., "EXECUTING", Some(0.0))      -> DB:SESSION:EXECUTING:0.0, Event SESSION_UPDATED(EXECUTING:0.0)
    //        persist_logged("PREPARING")                         -> DB:RUN:PREPARING
    //        open_at + persist_logged("RUNNING")                 -> DB:RUN:RUNNING
    let expected_db = [
        "DB:SESSION:EXECUTING:10.0",
        "DB:SKILL_USE",
        "DB:RUN:PREPARING",
        "DB:THREAD:PENDING",
        "DB:RUN:PREPARING",
        "DB:SESSION:EXECUTING:0.0",
        "DB:RUN:PREPARING",
        "DB:RUN:RUNNING",
    ];
    let expected_events =
        ["AGENTS_UPDATED(gemini:high)", "SESSION_UPDATED(EXECUTING:10.0)", "THREAD_UPDATED(PENDING)", "SESSION_UPDATED(EXECUTING:0.0)"];
    for enforced in [false, true] {
        let mut env = Env::new(&format!("k16r-rec-mention-{enforced}")).await;
        test_org::save(&env.state, draft_json(enforced, &[("gemini", json!({}))], plain_rules())).await;
        env.clear_audit().await;
        let _ = env.drain_events_for("gemini");
        env.mention("gemini").await.unwrap();
        let db_log = env.audit_log().await;
        assert!(db_log.len() >= expected_db.len(), "enforced={enforced}: DB audit too short: {db_log:?}");
        assert_eq!(
            &db_log[..expected_db.len()],
            &expected_db[..],
            "enforced={enforced}: DB write sequence diverged from baseline 1c86586d"
        );
        let events = env.drain_events_for("gemini");
        assert!(events.len() >= expected_events.len(), "enforced={enforced}: event stream too short: {events:?}");
        assert_eq!(
            &events[..expected_events.len()],
            &expected_events[..],
            "enforced={enforced}: event sequence diverged from baseline 1c86586d"
        );
        assert_eq!(env.state.quotas.quota("gemini").and_then(|q| q["thinkingLevel"].as_str().map(str::to_string)), Some("high".into()));
        assert!(env.skill_uses().await >= 1.0);
        assert_eq!(env.runs().await.len(), 1);
        assert_eq!(env.threads().await.len(), 1);
        env.end().await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn mcp_allowed_recording_matches_baseline_order() {
    // Baseline 1c86586d `mcp/tools.rs::dispatch_worker` write & event sequence:
    //   dispatch::dispatch:
    //     persist_logged("PREPARING")                         -> DB:RUN:PREPARING
    //     create_thread("PENDING") + save_run("PREPARING")    -> DB:THREAD:PENDING, DB:RUN:PREPARING, Event THREAD_UPDATED(PENDING)
    //     store::set_status(..., "EXECUTING", Some(0.0))      -> DB:SESSION:EXECUTING:0.0, Event SESSION_UPDATED(EXECUTING:0.0)
    //     persist_logged("PREPARING")                         -> DB:RUN:PREPARING
    //     open_at + persist_logged("RUNNING")                 -> DB:RUN:RUNNING
    let expected_db =
        ["DB:RUN:PREPARING", "DB:THREAD:PENDING", "DB:RUN:PREPARING", "DB:SESSION:EXECUTING:0.0", "DB:RUN:PREPARING", "DB:RUN:RUNNING"];
    let expected_events = ["THREAD_UPDATED(PENDING)", "SESSION_UPDATED(EXECUTING:0.0)"];
    for enforced in [false, true] {
        let mut env = Env::new(&format!("k16r-rec-mcp-{enforced}")).await;
        test_org::save(&env.state, draft_json(enforced, &[("qwen", json!({}))], plain_rules())).await;
        env.clear_audit().await;
        let _ = env.drain_events_for("qwen");
        let answer = env.mcp_dispatch("qwen").await.unwrap();
        let body = answer["content"][0]["text"].as_str().unwrap();
        let parsed: Value = serde_json::from_str(body).unwrap();
        assert_eq!(parsed["ok"], true, "enforced={enforced}: {parsed}");
        assert!(parsed["threadId"].as_str().is_some_and(|s| s.starts_with("thr_")), "{parsed}");
        let db_log = env.audit_log().await;
        assert!(db_log.len() >= expected_db.len(), "enforced={enforced}: DB audit too short: {db_log:?}");
        assert_eq!(
            &db_log[..expected_db.len()],
            &expected_db[..],
            "enforced={enforced}: DB write sequence diverged from baseline 1c86586d"
        );
        let events = env.drain_events_for("qwen");
        assert!(events.len() >= expected_events.len(), "enforced={enforced}: event stream too short: {events:?}");
        assert_eq!(
            &events[..expected_events.len()],
            &expected_events[..],
            "enforced={enforced}: event sequence diverged from baseline 1c86586d"
        );
        assert_eq!(env.runs().await.len(), 1);
        assert_eq!(env.threads().await.len(), 1);
        env.end().await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn mention_late_narrowed_matches_early_refusal_and_leaves_nothing() {
    // Baseline: refused at the initial given::check.
    let mut early = Env::new("k16-mention-early").await;
    test_org::save(&early.state, draft_json(true, &[("gemini", json!({"mentionable": false}))], plain_rules())).await;
    early.state.quotas.set_thinking_level("gemini", "low", None);
    let early_level = Some("low".to_string());
    let early_err = early.mention("gemini").await.unwrap_err();
    early.assert_nothing_left("gemini", &early_level, 0, "mention-early").await;
    let early_msgs = early.messages().await;
    assert_eq!(early_msgs.len(), 1);
    let early_events = early.drain_events_for("gemini");
    assert_eq!(early_events, vec!["MESSAGE_ADDED(SYSTEM_EVENT:组织架构)"]);
    early.end().await;

    // Late narrowing: initial given::check passes, then position narrows before record_use & dispatch.
    let mut late = Env::new("k16-mention-late").await;
    test_org::save(&late.state, draft_json(true, &[("gemini", json!({}))], plain_rules())).await;
    late.state.quotas.set_thinking_level("gemini", "low", None);
    let late_level = Some("low".to_string());
    test_hook::arm(&late.session_id, |st| async move {
        test_org::save(&st, draft_json(true, &[("gemini", json!({"mentionable": false}))], plain_rules())).await;
    });
    let late_err = late.mention("gemini").await.unwrap_err();
    assert_eq!(late_err, early_err, "late refusal wording must match early refusal");
    assert!(late_err.contains("“gemini”的职位“员工”不接受用 @ 直接派活"), "{late_err}");
    // Under 甲+乙: session briefly flashed EXECUTING(10) -> IDLE(0), thinking level restored low -> high -> low,
    // and zero skill usage / run / thread / branch / process left behind.
    late.assert_nothing_left("gemini", &late_level, 1, "mention-late").await;
    let late_msgs = late.messages().await;
    assert_eq!(late_msgs.len(), 1, "only one SYSTEM_EVENT message should be written");
    assert_eq!(
        (&late_msgs[0]["type"], &late_msgs[0]["senderName"], &late_msgs[0]["content"]),
        (&early_msgs[0]["type"], &early_msgs[0]["senderName"], &early_msgs[0]["content"])
    );
    assert_eq!(
        late.drain_events_for("gemini"),
        vec![
            "AGENTS_UPDATED(gemini:high)",
            "SESSION_UPDATED(EXECUTING:10.0)",
            "MESSAGE_ADDED(SYSTEM_EVENT:组织架构)",
            "AGENTS_UPDATED(gemini:low)",
            "SESSION_UPDATED(IDLE:0.0)",
        ],
        "late refusal must emit matching SYSTEM_EVENT, restore thinking level and return session to IDLE"
    );
    late.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn mcp_late_narrowed_matches_early_refusal_and_leaves_nothing() {
    // Baseline: refused at the initial given::check.
    let mut early = Env::new("k16-mcp-early").await;
    test_org::save(&early.state, draft_json(true, &[("qwen", json!({"mcpDispatchable": false}))], plain_rules())).await;
    let early_level = early.state.quotas.quota("qwen").and_then(|q| q["thinkingLevel"].as_str().map(str::to_string));
    let early_err = early.mcp_dispatch("qwen").await.unwrap_err();
    early.assert_nothing_left("qwen", &early_level, 0, "mcp-early").await;
    let early_events = early.drain_events();
    early.end().await;

    // Late narrowing: initial given::check passes, then position narrows before dispatch begins.
    let mut late = Env::new("k16-mcp-late").await;
    test_org::save(&late.state, draft_json(true, &[("qwen", json!({}))], plain_rules())).await;
    let late_level = late.state.quotas.quota("qwen").and_then(|q| q["thinkingLevel"].as_str().map(str::to_string));
    test_hook::arm(&format!("mcp:{}", late.session_id), |st| async move {
        test_org::save(&st, draft_json(true, &[("qwen", json!({"mcpDispatchable": false}))], plain_rules())).await;
    });
    let late_err = late.mcp_dispatch("qwen").await.unwrap_err();
    assert_eq!(late_err.code, Some("ORG_ASSIGNMENT_REFUSED"));
    assert_eq!(late_err.code, early_err.code);
    assert_eq!(late_err.message, early_err.message);
    assert!(late_err.message.contains("不接受主控通过工具直接派活") && late_err.message.ends_with("（ORG_ASSIGNMENT_REFUSED）"));
    late.assert_nothing_left("qwen", &late_level, 0, "mcp-late").await;
    assert!(late.messages().await.is_empty());
    assert_eq!(late.drain_events(), early_events);
    late.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn early_refusal_stays_refused_even_if_widened_afterwards() {
    // @member: refused at initial check; widening afterwards does not retroactively dispatch.
    let env = Env::new("k16-widen-mention").await;
    test_org::save(&env.state, draft_json(true, &[("gemini", json!({"mentionable": false}))], plain_rules())).await;
    let level_before = env.state.quotas.quota("gemini").and_then(|q| q["thinkingLevel"].as_str().map(str::to_string));
    let err = env.mention("gemini").await.unwrap_err();
    assert!(err.contains("不接受用 @ 直接派活"), "{err}");
    // Widen immediately after refusal.
    test_org::save(&env.state, draft_json(true, &[("gemini", json!({}))], plain_rules())).await;
    env.assert_nothing_left("gemini", &level_before, 0, "widen-mention").await;
    let msgs = env.messages().await;
    assert_eq!(msgs.len(), 1);
    assert_eq!(msgs[0]["content"], err);
    env.end().await;

    // MCP dispatch_worker: refused at initial check; widening afterwards does not retroactively dispatch.
    let env = Env::new("k16-widen-mcp").await;
    test_org::save(&env.state, draft_json(true, &[("qwen", json!({"mcpDispatchable": false}))], plain_rules())).await;
    let level_before = env.state.quotas.quota("qwen").and_then(|q| q["thinkingLevel"].as_str().map(str::to_string));
    let err = env.mcp_dispatch("qwen").await.unwrap_err();
    assert_eq!(err.code, Some("ORG_ASSIGNMENT_REFUSED"));
    assert!(err.message.contains("不接受主控通过工具直接派活"), "{}", err.message);
    test_org::save(&env.state, draft_json(true, &[("qwen", json!({}))], plain_rules())).await;
    env.assert_nothing_left("qwen", &level_before, 0, "widen-mcp").await;
    env.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn late_position_lost_org_unreadable_and_member_removed_leave_nothing() {
    for case in ["pos_lost", "org_unreadable", "member_removed"] {
        // @member path
        let mut env = Env::new(&format!("k16-mention-{case}")).await;
        test_org::save(&env.state, draft_json(true, &[("gemini", json!({}))], plain_rules())).await;
        // Pre-set thinking level to "low" so we verify restoration on late refusal.
        env.state.quotas.set_thinking_level("gemini", "low", None);
        let level_before = Some("low".to_string());
        test_hook::arm(&env.session_id, move |st| async move {
            match case {
                "pos_lost" => test_org::lose_position(&st, "gemini").await,
                "org_unreadable" => test_org::break_org(&st).await,
                "member_removed" => st.cli_store.write().unwrap().retain(|c| c["id"] != "gemini"),
                _ => unreachable!(),
            }
        });
        let err = env.mention("gemini").await.unwrap_err();
        match case {
            "pos_lost" => assert!(err.contains("“gemini”的职位在组织架构里找不到了"), "{err}"),
            "org_unreadable" => assert!(err.contains("组织架构的数据读不出来"), "{err}"),
            "member_removed" => assert_eq!(err, "没有派工：成员“gemini”已不在当前团队中。"),
            _ => unreachable!(),
        }
        env.assert_nothing_left("gemini", &level_before, 1, &format!("mention-{case}")).await;
        let msgs = env.messages().await;
        assert_eq!(msgs.len(), 1, "mention-{case}: refusal must be recorded in session");
        assert_eq!(
            (&msgs[0]["type"], &msgs[0]["senderName"], &msgs[0]["content"]),
            (&json!("SYSTEM_EVENT"), &json!("组织架构"), &json!(err))
        );
        let events = env.drain_events_for("gemini");
        assert_eq!(events.last().map(String::as_str), Some("SESSION_UPDATED(IDLE:0.0)"), "mention-{case}: session must return to IDLE");
        assert!(
            events.iter().any(|e| e == "MESSAGE_ADDED(SYSTEM_EVENT:组织架构)"),
            "mention-{case}: SYSTEM_EVENT must be emitted: {events:?}"
        );
        env.end().await;

        // MCP dispatch_worker path
        let mut env = Env::new(&format!("k16-mcp-{case}")).await;
        test_org::save(&env.state, draft_json(true, &[("qwen", json!({}))], plain_rules())).await;
        let level_before = env.state.quotas.quota("qwen").and_then(|q| q["thinkingLevel"].as_str().map(str::to_string));
        test_hook::arm(&format!("mcp:{}", env.session_id), move |st| async move {
            match case {
                "pos_lost" => test_org::lose_position(&st, "qwen").await,
                "org_unreadable" => test_org::break_org(&st).await,
                "member_removed" => st.cli_store.write().unwrap().retain(|c| c["id"] != "qwen"),
                _ => unreachable!(),
            }
        });
        let err = env.mcp_dispatch("qwen").await.unwrap_err();
        match case {
            "pos_lost" => {
                assert_eq!(err.code, Some("ORG_POSITION_LOST"));
                assert!(err.message.contains("“qwen”的职位在组织架构里找不到了") && err.message.ends_with("（ORG_POSITION_LOST）"));
            }
            "org_unreadable" => {
                assert_eq!(err.code, Some("ORG_UNREADABLE"));
                assert!(err.message.contains("组织架构的数据读不出来") && err.message.ends_with("（ORG_UNREADABLE）"));
            }
            "member_removed" => {
                assert_eq!(err.code, Some("MEMBER_UNAVAILABLE"));
                assert_eq!(err.message, "没有派工：成员“qwen”已不在当前团队中。（MEMBER_UNAVAILABLE）");
            }
            _ => unreachable!(),
        }
        env.assert_nothing_left("qwen", &level_before, 0, &format!("mcp-{case}")).await;
        assert!(env.messages().await.is_empty());
        assert!(env.drain_events().is_empty());
        env.end().await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn when_enforcement_is_off_both_direct_paths_dispatch_normally() {
    assert!(!test_org::enforceable(), "ENFORCEABLE must remain false");
    let strict_grants = json!({
        "canSupervise": false, "canReview": false, "canWrite": false,
        "roles": [], "autoDispatch": false, "advisable": false,
        "mentionable": false, "mcpDispatchable": false, "recoveryPickable": false,
        "writeScope": ["only-other/"]
    });
    let strict_rules = json!({"subtreeDispatch": true, "reviewerOutranks": true});

    // @member dispatches normally when enforced = false even with strictest positions.
    let env = Env::new("k16-off-mention").await;
    test_org::save(
        &env.state,
        draft_json(false, &[("gemini", strict_grants.clone()), ("claude", strict_grants.clone())], strict_rules.clone()),
    )
    .await;
    env.mention("gemini").await.unwrap();
    assert!(env.executing_touches().await > 0, "session must enter EXECUTING");
    assert_eq!(env.state.quotas.quota("gemini").and_then(|q| q["thinkingLevel"].as_str().map(str::to_string)), Some("high".into()));
    assert!(env.skill_uses().await >= 1.0, "prereq skill usage must be recorded on successful dispatch");
    assert_eq!(env.runs().await.len(), 1);
    assert_eq!(env.threads().await.len(), 1);
    // Wait briefly for stub or shutdown cleanly.
    let start = Instant::now();
    while env.stub_calls().is_empty() && start.elapsed() < Duration::from_secs(10) {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(!env.stub_calls().is_empty(), "worker CLI should be started when enforcement is off");
    env.end().await;

    // MCP dispatch_worker dispatches normally when enforced = false even with strictest positions.
    let env = Env::new("k16-off-mcp").await;
    test_org::save(&env.state, draft_json(false, &[("qwen", strict_grants.clone()), ("claude", strict_grants)], strict_rules)).await;
    let answer = env.mcp_dispatch("qwen").await.unwrap();
    let body = answer["content"][0]["text"].as_str().unwrap();
    let parsed: Value = serde_json::from_str(body).unwrap();
    assert_eq!(parsed["ok"], true, "{parsed}");
    assert!(parsed["threadId"].as_str().is_some_and(|s| s.starts_with("thr_")), "{parsed}");
    assert!(env.executing_touches().await > 0, "session must enter EXECUTING");
    assert_eq!(env.runs().await.len(), 1);
    assert_eq!(env.threads().await.len(), 1);
    env.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn tx_window_refusal_on_both_direct_paths_leaves_nothing() {
    for case in ["narrowed", "pos_lost", "org_unreadable", "member_removed"] {
        // @member path: test both initial thinkingLevel = None (unset) and Some("low").
        for initial_level in [None, Some("low")] {
            let label = format!("k16b-tx-mention-{case}-{}", initial_level.unwrap_or("unset"));
            // Early refusal baseline for verbatim comparison.
            let early = Env::new(&format!("{label}-early")).await;
            match case {
                "narrowed" => {
                    test_org::save(&early.state, draft_json(true, &[("gemini", json!({"mentionable": false}))], plain_rules())).await;
                }
                "pos_lost" => {
                    test_org::save(&early.state, draft_json(true, &[("gemini", json!({}))], plain_rules())).await;
                    test_org::lose_position(&early.state, "gemini").await;
                }
                "org_unreadable" => {
                    test_org::save(&early.state, draft_json(true, &[("gemini", json!({}))], plain_rules())).await;
                    test_org::break_org(&early.state).await;
                }
                "member_removed" => {
                    test_org::save(&early.state, draft_json(true, &[("gemini", json!({}))], plain_rules())).await;
                    early.state.cli_store.write().unwrap().retain(|c| c["id"] != "gemini");
                }
                _ => unreachable!(),
            }
            let early_err = early.mention("gemini").await.unwrap_err();
            let early_msgs = early.messages().await;
            assert_eq!(early_msgs.len(), 1, "{label}: early refusal must record one SYSTEM_EVENT");
            early.end().await;

            // Transactional late refusal: passes both check_given calls and skill_use::record_use,
            // then org mutates immediately before dispatch's first PREPARING transaction.
            let mut late = Env::new(&label).await;
            test_org::save(&late.state, draft_json(true, &[("gemini", json!({}))], plain_rules())).await;
            if let Some(lvl) = initial_level {
                late.state.quotas.set_thinking_level("gemini", lvl, None);
            }
            let expected_level = initial_level.map(str::to_string);
            test_hook::arm(&format!("dispatch_before_first_write:{}", late.session_id), move |st| async move {
                match case {
                    "narrowed" => {
                        test_org::save(&st, draft_json(true, &[("gemini", json!({"mentionable": false}))], plain_rules())).await;
                    }
                    "pos_lost" => test_org::lose_position(&st, "gemini").await,
                    "org_unreadable" => test_org::break_org(&st).await,
                    "member_removed" => st.cli_store.write().unwrap().retain(|c| c["id"] != "gemini"),
                    _ => unreachable!(),
                }
            });
            let _ = late.drain_events_for("gemini");
            let late_err = late.mention("gemini").await.unwrap_err();
            assert_eq!(late_err, early_err, "{label}: transactional refusal wording must match early refusal");
            late.assert_nothing_left("gemini", &expected_level, 1, &label).await;
            let late_msgs = late.messages().await;
            assert_eq!(late_msgs.len(), 1, "{label}: only one SYSTEM_EVENT message should be written");
            assert_eq!(
                (&late_msgs[0]["type"], &late_msgs[0]["senderName"], &late_msgs[0]["content"]),
                (&early_msgs[0]["type"], &early_msgs[0]["senderName"], &early_msgs[0]["content"]),
                "{label}: SYSTEM_EVENT must match early refusal verbatim"
            );
            let restored_tag = if case == "member_removed" {
                "AGENTS_UPDATED(gemini:none)".to_string()
            } else {
                format!("AGENTS_UPDATED(gemini:{})", initial_level.unwrap_or("none"))
            };
            assert_eq!(
                late.drain_events_for("gemini"),
                vec![
                    "AGENTS_UPDATED(gemini:high)".to_string(),
                    "SESSION_UPDATED(EXECUTING:10.0)".to_string(),
                    "MESSAGE_ADDED(SYSTEM_EVENT:组织架构)".to_string(),
                    restored_tag,
                    "SESSION_UPDATED(IDLE:0.0)".to_string(),
                ],
                "{label}: event sequence must restore thinking level and session status"
            );
            late.end().await;
        }

        // MCP dispatch_worker path: passes both check_given calls, then mutates right before first PREPARING tx.
        let label = format!("k16b-tx-mcp-{case}");
        let early = Env::new(&format!("{label}-early")).await;
        match case {
            "narrowed" => {
                test_org::save(&early.state, draft_json(true, &[("qwen", json!({"mcpDispatchable": false}))], plain_rules())).await;
            }
            "pos_lost" => {
                test_org::save(&early.state, draft_json(true, &[("qwen", json!({}))], plain_rules())).await;
                test_org::lose_position(&early.state, "qwen").await;
            }
            "org_unreadable" => {
                test_org::save(&early.state, draft_json(true, &[("qwen", json!({}))], plain_rules())).await;
                test_org::break_org(&early.state).await;
            }
            "member_removed" => {
                test_org::save(&early.state, draft_json(true, &[("qwen", json!({}))], plain_rules())).await;
                early.state.cli_store.write().unwrap().retain(|c| c["id"] != "qwen");
            }
            _ => unreachable!(),
        }
        let early_err = early.mcp_dispatch("qwen").await.unwrap_err();
        early.end().await;

        let mut late = Env::new(&label).await;
        test_org::save(&late.state, draft_json(true, &[("qwen", json!({}))], plain_rules())).await;
        let level_before = late.state.quotas.quota("qwen").and_then(|q| q["thinkingLevel"].as_str().map(str::to_string));
        test_hook::arm(&format!("dispatch_before_first_write:{}", late.session_id), move |st| async move {
            match case {
                "narrowed" => {
                    test_org::save(&st, draft_json(true, &[("qwen", json!({"mcpDispatchable": false}))], plain_rules())).await;
                }
                "pos_lost" => test_org::lose_position(&st, "qwen").await,
                "org_unreadable" => test_org::break_org(&st).await,
                "member_removed" => st.cli_store.write().unwrap().retain(|c| c["id"] != "qwen"),
                _ => unreachable!(),
            }
        });
        let late_err = late.mcp_dispatch("qwen").await.unwrap_err();
        assert_eq!(late_err.code, early_err.code, "{label}: error code must match early refusal");
        assert_eq!(late_err.message, early_err.message, "{label}: error wording must match early refusal");
        late.assert_nothing_left("qwen", &level_before, 0, &label).await;
        assert!(late.messages().await.is_empty());
        assert!(late.drain_events().is_empty());
        late.end().await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn mention_late_refusal_restores_unset_thinking_level_on_second_check() {
    let mut late = Env::new("k16b-unset-second-check").await;
    test_org::save(&late.state, draft_json(true, &[("gemini", json!({}))], plain_rules())).await;
    assert!(
        late.state.quotas.quota("gemini").and_then(|q| q["thinkingLevel"].as_str().map(str::to_string)).is_none(),
        "precondition: thinking level must start unset"
    );
    test_hook::arm(&late.session_id, |st| async move {
        test_org::save(&st, draft_json(true, &[("gemini", json!({"mentionable": false}))], plain_rules())).await;
    });
    let _ = late.drain_events_for("gemini");
    let err = late.mention("gemini").await.unwrap_err();
    assert!(err.contains("不接受用 @ 直接派活"), "{err}");
    late.assert_nothing_left("gemini", &None, 1, "unset-second-check").await;
    assert_eq!(
        late.drain_events_for("gemini"),
        vec![
            "AGENTS_UPDATED(gemini:high)",
            "SESSION_UPDATED(EXECUTING:10.0)",
            "MESSAGE_ADDED(SYSTEM_EVENT:组织架构)",
            "AGENTS_UPDATED(gemini:none)",
            "SESSION_UPDATED(IDLE:0.0)",
        ]
    );
    late.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn tx_check_uses_transaction_connection_and_excludes_external_writer() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::mpsc as std_mpsc;

    // For both @member and MCP paths, hold an external SQLite IMMEDIATE write transaction (simulating
    // `--mcp-stdio` or another writer) that narrows the position without committing yet. When dispatch's
    // connection hits SQLITE_BUSY for its write lock, the busy_handler tells the external writer to COMMIT
    // and waits for it. If dispatch ran given::check on a connection outside the write transaction, WAL
    // would read the pre-commit snapshot (allowed) and then save_run after commit (leak!). Only checking
    // on `&tx` inside `BEGIN IMMEDIATE` sees the committed narrowing and refuses.
    for is_mcp in [false, true] {
        let member = if is_mcp { "qwen" } else { "gemini" };
        let label = if is_mcp { "k16b-ext-writer-mcp" } else { "k16b-ext-writer-mention" };
        let env = Env::new(label).await;
        test_org::save(&env.state, draft_json(true, &[(member, json!({}))], plain_rules())).await;
        let db_path = env._data.join("history.db");

        let (ready_tx, ready_rx) = std_mpsc::channel::<()>();
        let (commit_tx, commit_rx) = std_mpsc::channel::<()>();
        let (done_tx, done_rx) = std_mpsc::channel::<()>();
        let commit_tx_cleanup = commit_tx.clone();
        let writer_handle = Arc::new(std::sync::Mutex::new(None::<std::thread::JoinHandle<()>>));
        let writer_slot = writer_handle.clone();
        let member_owned = member.to_string();

        test_hook::arm(&format!("dispatch_before_first_write:{}", env.session_id), move |st| async move {
            let narrowed_grants = if is_mcp {
                json!({
                    "canSupervise": true, "canReview": true, "canWrite": true,
                    "roles": ["design", "implement", "verify", "docs"],
                    "autoDispatch": true, "advisable": true, "mentionable": true,
                    "mcpDispatchable": false, "recoveryPickable": true,
                    "writeScope": [], "timeLimitSecs": null, "maxTasksPerRun": null, "maxAttempts": null
                })
            } else {
                json!({
                    "canSupervise": true, "canReview": true, "canWrite": true,
                    "roles": ["design", "implement", "verify", "docs"],
                    "autoDispatch": true, "advisable": true, "mentionable": false,
                    "mcpDispatchable": true, "recoveryPickable": true,
                    "writeScope": [], "timeLimitSecs": null, "maxTasksPerRun": null, "maxAttempts": null
                })
            };
            let grants_str = narrowed_grants.to_string();
            let handle = std::thread::spawn(move || {
                let conn = rusqlite::Connection::open(&db_path).expect("open external sqlite connection");
                conn.execute_batch("BEGIN IMMEDIATE;").expect("external BEGIN IMMEDIATE");
                conn.execute(
                    "UPDATE org_positions SET grants_json = ?1 WHERE id = (SELECT position_id FROM org_members WHERE agent_id = ?2)",
                    rusqlite::params![grants_str, member_owned],
                )
                .expect("narrow org_positions in external tx");
                let _ = ready_tx.send(());
                let _ = commit_rx.recv();
                conn.execute_batch("COMMIT;").expect("external COMMIT");
                let _ = done_tx.send(());
            });
            *writer_slot.lock().unwrap() = Some(handle);
            ready_rx.recv().expect("external writer must hold write lock before dispatch tx");

            let triggered = Arc::new(AtomicBool::new(false));
            let done_rx = Arc::new(std::sync::Mutex::new(done_rx));
            type BusyFn = Box<dyn FnMut(i32) -> bool + Send>;
            static BUSY_HOOK: std::sync::Mutex<Option<BusyFn>> = std::sync::Mutex::new(None);
            fn on_busy(retries: i32) -> bool {
                match BUSY_HOOK.lock().unwrap().as_mut() {
                    Some(f) => f(retries),
                    None => false,
                }
            }
            *BUSY_HOOK.lock().unwrap() = Some(Box::new(move |retries| {
                if !triggered.swap(true, Ordering::SeqCst) {
                    let _ = commit_tx.send(());
                    let _ = done_rx.lock().unwrap().recv();
                    return true;
                }
                retries < 200
            }));
            st.db
                .call(move |conn| {
                    conn.busy_handler(Some(on_busy))?;
                    Ok(())
                })
                .await
                .unwrap();
        });

        if is_mcp {
            let err = env.mcp_dispatch(member).await.unwrap_err();
            assert_eq!(err.code, Some("ORG_ASSIGNMENT_REFUSED"), "{label}: {err:?}");
            env.assert_nothing_left(member, &None, 0, label).await;
        } else {
            let err = env.mention(member).await.unwrap_err();
            assert!(err.contains("不接受用 @ 直接派活"), "{label}: {err}");
            env.assert_nothing_left(member, &None, 1, label).await;
        }

        let _ = commit_tx_cleanup.send(());
        if let Some(handle) = writer_handle.lock().unwrap().take() {
            handle.join().expect("external writer thread join");
        }
        env.end().await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn approved_plan_dispatch_does_not_run_direct_tx_given_check() {
    let env = Env::new("k16b-approved-plan-untouched").await;
    // Narrow gemini so direct given::check would refuse if erroneously invoked for an approved plan.
    test_org::save(&env.state, draft_json(true, &[("gemini", json!({"mentionable": false, "mcpDispatchable": false}))], plain_rules()))
        .await;
    let run_id = format!("run_plan_{}", crate::util::uuid_prefix(8));
    let sid = env.session_id.clone();
    let ws = env.repo.to_string_lossy().into_owned();
    let rid = run_id.clone();
    let head = crate::worktree::git(&env.repo, &["rev-parse", "HEAD"]).await.stdout.trim().to_string();
    let common = crate::worktree::git(&env.repo, &["rev-parse", "--git-common-dir"]).await.stdout.trim().to_string();
    let repo_common = super::super::git_run::realpath(&env.repo.join(&common)).unwrap().to_string_lossy().into_owned();
    let task = json!({
        "id": "t1",
        "agentId": "gemini",
        "title": "已批准方案任务",
        "executionSpec": "改 说明.txt",
        "targetFiles": ["说明.txt"]
    });
    // Pre-write an approved run record (snapshot.is_null() == false) as `approve::record_approval` does.
    env.state
        .db
        .call(move |conn| {
            super::super::runs::save_run(
                conn,
                &rid,
                &json!({
                    "sessionId": sid,
                    "workspace": ws,
                    "workspaceKey": ws,
                    "repository": repo_common,
                    "originalBranch": "refs/heads/main",
                    "originalSha": head,
                    "phase": "PREPARING",
                    "planId": "plan_test",
                    "supervisorId": "claude",
                    "tasks": [task],
                    "routes": { "t1": ["gemini"] },
                    "threadIds": [],
                    "calls": [],
                    "attempts": []
                }),
            )?;
            Ok(())
        })
        .await
        .unwrap();

    let mut locked = serde_json::Map::new();
    locked.insert("t1".into(), json!("gemini"));
    let opts = super::super::dispatch::DispatchOptions {
        run_id: run_id.clone(),
        locked,
        allow_auto_publish: true,
        way: None,
        ..Default::default()
    };
    let tasks = [json!({
        "id": "t1",
        "agentId": "gemini",
        "title": "已批准方案任务",
        "executionSpec": "改 说明.txt",
        "targetFiles": ["说明.txt"]
    })];
    super::super::dispatch::dispatch(&env.state, &env.session_id, &tasks, "已批准方案任务", opts)
        .await
        .expect("approved plan dispatch must not be blocked by direct tx given::check");
    assert_eq!(env.runs().await.len(), 1);
    assert_eq!(env.threads().await.len(), 1);
    env.end().await;
}

mod acck16b_tests;
