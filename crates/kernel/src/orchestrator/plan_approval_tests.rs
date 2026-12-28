//! Plan approval atomicity and dispatch advice tests (MT2 Group 2).
//!
//! Split out of `recovery_matrix_tests.rs` to keep both files within the module size budget.
//! Runs against a real SQLite database and `AppState`, like the recovery matrix.

use std::sync::atomic::Ordering;
use std::sync::{Arc, RwLock};
use std::time::Duration;

use rusqlite::params;
use serde_json::{Value, json};

use crate::access::Access;
use crate::db::{self, Db};
use crate::orchestrator::{Orchestrator, approve, runs, teams, worker_tap};
use crate::pty::PtyManager;
use crate::secret::SecretBox;
use crate::server::{AppState, Hub, Shared};
use crate::{code_index, install, quota, relays, repo, skills};

use super::recovery_matrix_tests::{SEQ, TempRoot, git};

struct ApprovalFixture {
    _guard: TempRoot,
    state: Shared,
    session_id: String,
    workspace: String,
}

impl ApprovalFixture {
    async fn new() -> Self {
        let n = SEQ.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!("af-approve-{}-{n}", std::process::id()));
        std::fs::create_dir(&root).expect("a temp folder of its own");
        let home = root.join("home");
        let data_dir = home.join(".agenthub");
        let workspace = root.join("ws");
        std::fs::create_dir_all(&data_dir).unwrap();
        std::fs::create_dir_all(&workspace).unwrap();
        // Only a project a run can start on takes an approval.
        git(&workspace, &["init", "-q", "-b", "main"]);
        let who = ["-c", "user.name=T", "-c", "user.email=t@example.invalid", "-c", "commit.gpgsign=false"];
        git(&workspace, &[&who[..], &["commit", "-q", "--allow-empty", "-m", "first"]].concat());
        let guard = TempRoot(root);

        let opened = db::open_database(&data_dir).unwrap();
        let database = Db::start(opened.conn);
        let ws_str = workspace.to_string_lossy().into_owned();
        let ws_for_session = ws_str.clone();
        let session = database
            .call(move |conn| {
                repo::create_session(
                    conn,
                    repo::NewSession { title: None, workspace_path: None, supervisor_agent_id: None, require_plan_approval: Some(true) },
                    &ws_for_session,
                    "claude",
                )
            })
            .await
            .unwrap();
        let session_id = session["id"].as_str().unwrap().to_string();

        let hub = Arc::new(Hub::default());
        let pty = PtyManager::new(worker_tap::wrap(crate::server::pty_events(hub.clone())));
        let cli_store = vec![
            json!({"id": "claude", "name": "claude", "displayName": "Claude", "installed": true, "executablePath": "/fixture/claude"}),
            json!({"id": "codex", "name": "codex", "displayName": "Codex", "installed": true, "executablePath": "/fixture/codex"}),
            json!({"id": "gemini", "name": "gemini", "displayName": "Gemini", "installed": true, "executablePath": "/fixture/gemini"}),
        ];
        let state = Arc::new(AppState {
            access: Access::new(0, false),
            db: database,
            secrets: Arc::new(SecretBox::new(data_dir.join("secret.key"))),
            hub,
            pty,
            installs: install::Installs::default(),
            home,
            data_dir,
            workspace: ws_str.clone(),
            ui: None,
            cli_store: RwLock::new(cli_store),
            first_installed_cli: "claude".into(),
            orchestrator: Orchestrator::default(),
            quotas: quota::Tracker::load(&guard.0.join("home").join(".agenthub")),
            skills: skills::Library::open(&guard.0.join("home").join(".agenthub")),
            relays: relays::Cache::default(),
            code_index: code_index::Indexer::default(),
        });
        Self { _guard: guard, state, session_id, workspace: ws_str }
    }

    async fn insert_plan_card(&self, msg_id: &str, plan_payload: Value) -> String {
        self.insert_plan_card_as(msg_id, "claude", plan_payload).await
    }

    async fn insert_plan_card_as(&self, msg_id: &str, sender: &str, plan_payload: Value) -> String {
        let sid = self.session_id.clone();
        let mid = msg_id.to_string();
        let who = sender.to_string();
        let pp = plan_payload.to_string();
        self.state
            .db
            .call(move |conn| {
                conn.execute(
                    "INSERT INTO messages (id, session_id, sender_id, sender_name, type, content, attachments_json, plan_payload_json, timestamp)
                     VALUES (?1, ?2, ?4, '主控', 'PLAN_APPROVAL_CARD', '方案', '[]', ?3, 10)",
                    params![mid, sid, pp, who],
                )?;
                Ok(())
            })
            .await
            .unwrap();
        msg_id.to_string()
    }

    async fn card(&self, msg_id: &str) -> Value {
        let mid = msg_id.to_string();
        self.state.db.call(move |conn| repo::get_message(conn, &mid)).await.unwrap().unwrap()
    }

    async fn shutdown(self) {
        self.state.orchestrator.shut_down();
        let lifecycles = crate::orchestrator::control::shut_down(&self.state).await;
        self.state.pty.stop_all(Duration::from_secs(3)).await;
        crate::orchestrator::control::settle(&self.state, lifecycles).await;
        let closing = self.state.clone();
        let _ = tokio::task::spawn_blocking(move || closing.db.close()).await;
    }
}

// TS: atomic-plan.test.ts — 拒绝过期版本，运行记录写入失败时回滚审批并允许重试
#[tokio::test(flavor = "multi_thread")]
async fn approval_rejects_stale_revision_rolls_back_on_run_storage_failure_and_allows_retry() {
    let f = ApprovalFixture::new().await;
    let task = json!({
        "id": "implementation",
        "agentId": "codex",
        "title": "实现设置页",
        "executionSpec": "仅在 settings.ts 中实现设置表单",
        "targetFiles": ["settings.ts"]
    });
    let msg_id = f
        .insert_plan_card(
            "msg_atomic",
            json!({
                "planId": "plan_atomic",
                "status": "PENDING",
                "revisionCount": 0,
                "originalGoal": "原目标",
                "planMarkdown": "方案",
                "proposedTasks": [task]
            }),
        )
        .await;

    let stale_err = approve::as_shown(&f.state, &f.session_id, &json!({"planId": "plan_atomic", "revisionCount": 1})).await.unwrap_err();
    assert!(stale_err.contains("版本"), "unexpected stale error: {stale_err}");

    f.state
        .db
        .call(|conn| {
            conn.execute_batch(
                "CREATE TEMP TRIGGER fail_run BEFORE INSERT ON app_settings
                 WHEN NEW.key GLOB 'orchestration_run:*'
                 BEGIN SELECT RAISE(ABORT, 'storage failed'); END;",
            )?;
            Ok(())
        })
        .await
        .unwrap();

    let err = approve::as_shown(&f.state, &f.session_id, &json!({"planId": "plan_atomic", "revisionCount": 0})).await.unwrap_err();
    assert!(!err.is_empty(), "expected non-empty error when run storage fails");
    assert_eq!(f.card(&msg_id).await["planPayload"]["status"], "PENDING");
    assert!(f.state.db.call(|conn| runs::get_run(conn, "run_plan_atomic")).await.unwrap().is_none());

    f.state
        .db
        .call(|conn| {
            conn.execute_batch("DROP TRIGGER fail_run;")?;
            Ok(())
        })
        .await
        .unwrap();

    approve::as_shown(&f.state, &f.session_id, &json!({"planId": "plan_atomic", "revisionCount": 0})).await.unwrap();
    assert_eq!(f.card(&msg_id).await["planPayload"]["status"], "APPROVED");
    assert!(f.state.db.call(|conn| runs::get_run(conn, "run_plan_atomic")).await.unwrap().is_some());
    f.shutdown().await;
}

// TS: planning-approval.test.ts — 审批使用与计划绑定的 run ID，只有显式改派的成员才锁定
#[tokio::test(flavor = "multi_thread")]
async fn approval_binds_run_id_locks_only_reassigned_member_and_keeps_disable_prerequisites() {
    let f = ApprovalFixture::new().await;
    let first = json!({
        "id": "implementation",
        "agentId": "codex",
        "title": "实现设置页",
        "executionSpec": "仅在 settings.ts 中实现设置表单",
        "targetFiles": ["settings.ts"]
    });
    let second = json!({
        "id": "second",
        "agentId": "codex",
        "title": "实现第二个表单",
        "executionSpec": "仅在 settings.ts 中实现第二个表单",
        "targetFiles": ["settings.ts"]
    });
    let mut second_reassigned = second.clone();
    second_reassigned["agentId"] = json!("claude");

    let msg_id = f
        .insert_plan_card(
            "msg_lock",
            json!({
                "planId": "plan_lock",
                "status": "PENDING",
                "revisionCount": 0,
                "planMarkdown": "## 设置页",
                "disablePrerequisites": true,
                "proposedTasks": [first, second]
            }),
        )
        .await;

    approve::as_shown(&f.state, &f.session_id, &json!({"planId": "plan_lock", "editedTasks": [first, second_reassigned]})).await.unwrap();
    approve::as_shown(&f.state, &f.session_id, &json!({"planId": "plan_lock"})).await.unwrap();

    assert_eq!(f.card(&msg_id).await["planPayload"]["runId"], "run_plan_lock");
    let run = f.state.db.call(|conn| runs::get_run(conn, "run_plan_lock")).await.unwrap().unwrap();
    assert_eq!(run["disablePrerequisites"], true);
    assert_eq!(run["lockedAgentIds"], json!({"second": "claude"}));
    f.shutdown().await;
}

// TS: planning-approval.test.ts — 规划仅修复一次，保留跨阶段依赖、全部任务和诊断
#[tokio::test(flavor = "multi_thread")]
async fn approval_copies_stage_one_planning_attempts_into_run_calls() {
    let f = ApprovalFixture::new().await;
    let task = json!({
        "id": "t0",
        "agentId": "codex",
        "title": "实现设置页",
        "role": "implement",
        "dependsOn": [],
        "executionSpec": "实现 src/0.ts",
        "targetFiles": ["src/0.ts"],
        "writeScope": ["src/0.ts"]
    });
    f.insert_plan_card(
        "msg_calls",
        json!({
            "planId": "plan_calls",
            "status": "PENDING",
            "revisionCount": 0,
            "planMarkdown": "## 分阶段",
            "proposedTasks": [task],
            "planningInfo": {
                "stage": 1,
                "source": "cli",
                "repaired": true,
                "attempts": [
                    {"usage": {"kind": "plan", "status": "failed", "provider": "cli", "model": "claude"}},
                    {"usage": {"kind": "plan", "status": "completed", "provider": "cli", "model": "claude"}}
                ]
            }
        }),
    )
    .await;

    approve::as_shown(&f.state, &f.session_id, &json!({"planId": "plan_calls"})).await.unwrap();
    let run = f.state.db.call(|conn| runs::get_run(conn, "run_plan_calls")).await.unwrap().unwrap();
    let calls = run["calls"].as_array().unwrap();
    // The approval is answered when a member was started, whose own call comes after these.
    assert_eq!(calls.iter().filter(|c| c["kind"] == "plan").count(), 2, "calls={calls:?}");
    assert!(calls[2..].iter().all(|c| c["role"] == "worker"), "calls={calls:?}");
    assert_eq!(calls[0]["status"], "failed");
    assert_eq!(calls[1]["status"], "completed");
    f.shutdown().await;
}

async fn run_dispatch_advice_approval(action: &str) {
    let f = ApprovalFixture::new().await;
    let task = json!({
        "id": "api",
        "agentId": "codex",
        "targetFiles": ["a"],
        "title": "api",
        "role": "implement",
        "executionSpec": "write a",
        "writeScope": ["a"]
    });
    let prior_base = json!({
        "workspace": &f.workspace,
        "workspaceKey": &f.workspace,
        "sessionId": &f.session_id,
        "threadIds": ["one"],
        "goal": "test",
        "phase": "BLOCKED",
        "settled": true,
        "tasks": [task],
        "taskThreads": {"api": "one"},
        "attempts": [{
            "taskId": "api",
            "threadId": "one",
            "agentId": "codex",
            "id": "a",
            "input": "x",
            "dependencies": {},
            "path": "x",
            "branch": "x",
            "startedAt": 1,
            "exitedAt": 2,
            "exitCode": 0,
            "receipt": "PASSED",
            "after": "a".repeat(40)
        }]
    });
    for i in 0..5 {
        let r = prior_base.clone();
        let rid = format!("prior-{i}");
        f.state.db.call(move |conn| runs::save_run(conn, &rid, &r)).await.unwrap();
    }
    let msg_id = f
        .insert_plan_card(
            "msg_advice",
            json!({
                "planId": "p",
                "status": "PENDING",
                "revisionCount": 0,
                "planMarkdown": "demo",
                "proposedTasks": [task]
            }),
        )
        .await;

    let preview = teams::preview(&f.state, &f.session_id, "p").await.unwrap();
    assert_eq!(preview["hints"][0]["suggested"], "codex", "preview={preview}");

    let member = match action {
        "accept" => Some("codex"),
        "change" => Some("gemini"),
        "decline" => None,
        _ => unreachable!(),
    };
    let mut choice = json!({"taskId": "api", "action": action});
    if let Some(m) = member {
        choice["member"] = json!(m);
    }
    let mut request = json!({
        "planId": "p",
        "messageId": &msg_id,
        "revisionCount": 0,
        "dispatchSelection": {
            "stamp": preview["stamp"],
            "choices": [choice]
        }
    });

    let mut mixed = request.clone();
    mixed["editedTasks"] = json!([task]);
    let mixed_err = approve::as_shown(&f.state, &f.session_id, &mixed).await.unwrap_err();
    assert!(mixed_err.contains("单独确认"), "unexpected mixed error: {mixed_err}");

    let mut stale_rev = request.clone();
    stale_rev["revisionCount"] = json!(1);
    let rev_err = approve::as_shown(&f.state, &f.session_id, &stale_rev).await.unwrap_err();
    assert!(rev_err.contains("版本"), "unexpected revision error: {rev_err}");

    let extra = prior_base.clone();
    f.state.db.call(move |conn| runs::save_run(conn, "new", &extra)).await.unwrap();
    let changed_err = approve::as_shown(&f.state, &f.session_id, &request).await.unwrap_err();
    assert!(changed_err.contains("变化"), "unexpected changed error: {changed_err}");
    assert!(f.state.db.call(|conn| runs::get_run(conn, "run_p")).await.unwrap().is_none());

    let refreshed = teams::preview(&f.state, &f.session_id, "p").await.unwrap();
    request["dispatchSelection"]["stamp"] = refreshed["stamp"].clone();
    approve::as_shown(&f.state, &f.session_id, &request).await.unwrap();
    approve::as_shown(&f.state, &f.session_id, &request).await.unwrap();

    let sid = f.session_id.clone();
    let run_p_count = f
        .state
        .db
        .call(move |conn| repo::list_managed_runs(conn, Some(&sid)))
        .await
        .unwrap()
        .into_iter()
        .filter(|r| r["runId"] == "run_p")
        .count();
    assert_eq!(run_p_count, 1);

    let snapshot = f.state.db.call(|conn| runs::get_run(conn, "run_p")).await.unwrap().unwrap();
    match member {
        Some(m) => assert_eq!(snapshot["lockedAgentIds"]["api"], m),
        None => assert!(snapshot["lockedAgentIds"].get("api").is_none(), "locked={}", snapshot["lockedAgentIds"]),
    }
    assert_eq!(snapshot["dispatchDecisions"][0]["first"], 6);
    assert_eq!(snapshot["dispatchDecisions"], f.card(&msg_id).await["planPayload"]["dispatchDecisions"]);
    f.shutdown().await;
}

// TS: dispatch-advice.test.ts — 推荐 · SQLite 审批原子保存、去重和实际归属：accept
#[tokio::test(flavor = "multi_thread")]
async fn dispatch_advice_approval_accept() {
    run_dispatch_advice_approval("accept").await;
}

// TS: dispatch-advice.test.ts — 推荐 · SQLite 审批原子保存、去重和实际归属：decline
#[tokio::test(flavor = "multi_thread")]
async fn dispatch_advice_approval_decline() {
    run_dispatch_advice_approval("decline").await;
}

// TS: dispatch-advice.test.ts — 推荐 · SQLite 审批原子保存、去重和实际归属：change
#[tokio::test(flavor = "multi_thread")]
async fn dispatch_advice_approval_change() {
    run_dispatch_advice_approval("change").await;
}

async fn add_api_supervisor(f: &ApprovalFixture, api_key: &str, is_verified: Option<bool>) -> String {
    let secrets = f.state.secrets.clone();
    let key = api_key.to_string();
    let agent = f
        .state
        .db
        .call(move |conn| {
            repo::upsert_provider(
                conn,
                &secrets,
                repo::ProviderInput {
                    id: Some("prov_tq1".into()),
                    name: "tq1".into(),
                    kind: "openai-compatible".into(),
                    base_url: "http://127.0.0.1:9".into(),
                    api_key: key,
                    models: Some(vec!["stub-model".into()]),
                    selected_model: Some("stub-model".into()),
                    is_verified,
                },
            )?;
            repo::upsert_custom_agent(
                conn,
                repo::CustomAgentInput {
                    id: None,
                    name: "tq1-sup".into(),
                    display_name: "TQ1 主控".into(),
                    provider_id: "prov_tq1".into(),
                    model_id: "stub-model".into(),
                    system_prompt: None,
                    role_tag: None,
                },
            )
        })
        .await
        .unwrap();
    agent["id"].as_str().unwrap().to_string()
}

async fn ready(f: &ApprovalFixture, supervisor: &str, cli_review: bool) -> bool {
    if supervisor != "claude" {
        let sid = f.session_id.clone();
        let sup = supervisor.to_string();
        f.state
            .db
            .call(move |conn| {
                repo::update_session(
                    conn,
                    &sid,
                    repo::SessionPatch { title: None, workspace_path: None, supervisor_agent_id: Some(sup), require_plan_approval: None },
                )
            })
            .await
            .unwrap();
    }
    let policy = json!({"cliReviewByWorkspace": { &f.workspace: cli_review }});
    f.state.db.call(move |conn| super::store::save_policy(conn, &policy)).await.unwrap();
    let task = json!({
        "id": "api",
        "agentId": "codex",
        "targetFiles": ["a"],
        "title": "api",
        "role": "implement",
        "executionSpec": "write a",
        "writeScope": ["a"]
    });
    f.insert_plan_card_as(
        &format!("msg_tq1_{supervisor}_{cli_review}"),
        supervisor,
        json!({
            "planId": "p",
            "status": "PENDING",
            "revisionCount": 0,
            "planMarkdown": "demo",
            "proposedTasks": [task]
        }),
    )
    .await;
    teams::context(&f.state, &f.session_id, "p").await.unwrap().review_ready
}

// TS: orchestrator.ts teamContext reviewReady — API 主控有可用 Key 和模型时无需 CLI 授权即可复核
#[tokio::test(flavor = "multi_thread")]
async fn team_review_is_ready_for_an_api_supervisor_with_a_key_and_a_model() {
    let f = ApprovalFixture::new().await;
    let sup = add_api_supervisor(&f, "sk-tq1-test-key-0001", None).await;
    assert!(ready(&f, &sup, false).await);
    f.shutdown().await;
}

// TS: orchestrator.ts teamContext reviewReady — API 主控无可用 Key 时即使项目已授权 CLI 复核仍不可用
#[tokio::test(flavor = "multi_thread")]
async fn team_review_is_not_ready_for_an_api_supervisor_without_a_usable_key() {
    let f = ApprovalFixture::new().await;
    let sup = add_api_supervisor(&f, "", Some(true)).await;
    assert!(!ready(&f, &sup, true).await);
    f.shutdown().await;
}

// TS: orchestrator.ts teamContext reviewReady — Claude CLI 主控的复核可用性随项目 CLI 复核授权开关变化
#[tokio::test(flavor = "multi_thread")]
async fn team_review_for_the_claude_cli_follows_the_project_grant() {
    let f = ApprovalFixture::new().await;
    assert!(ready(&f, "claude", true).await);
    f.shutdown().await;

    let f = ApprovalFixture::new().await;
    assert!(!ready(&f, "claude", false).await);
    f.shutdown().await;
}

// TS: orchestrator.ts teamContext reviewReady — 非 Claude 的 CLI 主控即使项目授权 CLI 复核也不可用
#[tokio::test(flavor = "multi_thread")]
async fn team_review_is_not_ready_for_another_cli_supervisor() {
    let f = ApprovalFixture::new().await;
    assert!(!ready(&f, "codex", true).await);
    f.shutdown().await;
}

// TS: orchestrator.ts teamContext reviewReady — 团队模板 review_ready 与批量复核 pick_reviewer 保持完全一致
#[tokio::test(flavor = "multi_thread")]
async fn team_review_ready_matches_the_batch_review_pick() {
    async fn check(api: Option<(&str, Option<bool>)>, cli_sup: &str, cli_review: bool) {
        let f = ApprovalFixture::new().await;
        let sup = match api {
            Some((key, verified)) => add_api_supervisor(&f, key, verified).await,
            None => cli_sup.to_string(),
        };
        let is_ready = ready(&f, &sup, cli_review).await;
        let agents = f.state.agents(Some(sup.clone())).await.unwrap();
        let owner = super::planner::find_agent(&agents, &sup).filter(|a| a["id"] == sup.as_str()).cloned();
        let picked = super::batch_review::pick_reviewer(&f.state, owner.as_ref(), cli_review).await.is_some();
        assert_eq!(is_ready, picked, "sup={sup}, cli_review={cli_review}");
        f.shutdown().await;
    }

    check(Some(("sk-tq1-test-key-0001", None)), "", false).await;
    check(Some(("", Some(true))), "", true).await;
    check(None, "claude", true).await;
    check(None, "claude", false).await;
    check(None, "codex", true).await;
}
