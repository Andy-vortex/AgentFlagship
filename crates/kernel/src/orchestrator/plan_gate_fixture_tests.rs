//! A session with three CLI members nobody can start and one member of a stub provider, for the tests of
//! `plan_gate`: what is said to it, the requests of its routes, and everything it answers in a form that
//! does not change from run to run.

use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use regex::Regex;
use serde_json::{Value, json};
use tokio::sync::mpsc::UnboundedReceiver;
use tokio::task::JoinHandle;

use super::plans::UserRequest;
use super::store::{self, MessagePatch};
use super::text::estimate_tokens;
use super::{chat, exit_confirm};
use crate::net::stub::{self, Reply};
use crate::org;
use crate::repo;
use crate::server::Shared;
use crate::util::TestDir;

/// Rated above small talk, so a model is asked for the plan.
pub(super) const GOAL: &str =
    "请在 src/feature.ts 与 docs/notes.md 中实现完整的功能模块并补充文档，拆分任务后交给成员实现，验证通过后合入。";

/// Holds everything a member may do but `change`.
fn position(id: u64, name: &str, change: Value) -> Value {
    let mut grants = json!({ "canSupervise": true, "canReview": true, "canWrite": true, "roles": ["design", "implement", "verify", "docs"],
        "autoDispatch": true, "advisable": true, "mentionable": true, "mcpDispatchable": true, "recoveryPickable": true,
        "writeScope": [], "timeLimitSecs": null, "maxTasksPerRun": null, "maxAttempts": null });
    grants.as_object_mut().unwrap().extend(change.as_object().unwrap().clone());
    json!({ "id": format!("pos_{id:016}"), "name": name, "rank": 5, "badge": "teal", "grants": grants,
            "duties": { "summary": "职责", "items": [], "focusRoles": [], "tags": [] }, "payMultiplierPct": 100, "sortOrder": id })
}

/// Positions a member can be given: 1 leads, 2 may not lead, 3 is only named, 4 takes no kind of task.
pub(super) const LEAD: u64 = 1;
pub(super) const STAFF: u64 = 2;
pub(super) const NAMED: u64 = 3;
pub(super) const IDLE: u64 = 4;

/// What the path of the project counts for on every machine: in quarters of a token, and in bytes as JSON
/// text. It is in every planning prompt, whose tokens are estimated and whose request says how long it is,
/// so with a temporary folder of another length, or with other separators, the same prompt would have
/// other numbers. Both leave room for the temporary folder of every system.
const PATH_QUARTERS: i64 = 166;
const PATH_BYTES: i64 = 196;

fn quarters_and_bytes(path: &Path) -> (i64, i64) {
    let path = path.to_string_lossy();
    (estimate_tokens(&path.repeat(4)), json!(path).to_string().len() as i64 - 2)
}

/// The folder for the project in `dir`, and the one in between that makes up what its path lacks: an `x`
/// counts for a quarter and a byte, an `ø` for a quarter and two bytes.
fn project_in(dir: &Path) -> (PathBuf, PathBuf) {
    let (quarters, bytes) = quarters_and_bytes(&dir.join("x").join("project"));
    let (quarters, bytes) = (PATH_QUARTERS - quarters + 1, PATH_BYTES - bytes + 1);
    let (two, one) = (bytes - quarters, 2 * quarters - bytes);
    assert!(two >= 0 && one >= 0 && quarters > 0, "no comparison of plans in the temporary folder {}", dir.display());
    let room = dir.join("x".repeat(one as usize) + &"ø".repeat(two as usize));
    let project = room.join("project");
    assert_eq!(quarters_and_bytes(&project), (PATH_QUARTERS, PATH_BYTES));
    (room, project)
}

pub(super) struct Office {
    pub(super) state: Shared,
    pub(super) session: String,
    pub(super) model: stub::Stub,
    events: UnboundedReceiver<Value>,
    base: String,
    server: JoinHandle<()>,
    dir: TestDir,
    /// Holds the project, in `dir`.
    room: PathBuf,
    /// The members as `everything` saw them told last.
    members: Value,
}

/// A provider's answer with `text`.
pub(super) fn answer(text: &str) -> Reply {
    Reply::json(200, &json!({"choices": [{"message": {"content": text}, "finish_reason": "stop"}]}).to_string())
}

/// A plan of one task for `agent`.
pub(super) fn plan(agent: &str) -> Reply {
    let task = json!({"id": "a", "role": "implement", "agentId": agent, "title": "写入", "executionSpec": "做", "targetFiles": ["src/a.ts"],
        "writeScope": ["src/a.ts"], "dependsOn": [], "acceptanceCriteria": ["存在"]});
    answer(&json!({"planMarkdown": "## 方案", "proposedTasks": [task]}).to_string())
}

impl Office {
    /// `supervisor` leads the session; the provider of `api_boss` gives `replies`.
    pub(super) async fn new(supervisor: &str, replies: Vec<Reply>) -> Office {
        let (dir, state) = exit_confirm::test_state("plan-gate");
        let cli = |id: &str, name: &str| json!({"id": id, "name": id, "displayName": name, "installed": true, "executablePath": dir.join("absent").join(id)});
        *state.cli_store.write().unwrap() = vec![cli("claude", "克劳德"), cli("codex", "小码"), cli("gemini", "小双")];
        let model = stub::start(replies).await;
        let (room, folder) = project_in(&dir);
        std::fs::create_dir_all(folder.join("src")).unwrap();
        std::fs::write(folder.join("src/a.ts"), "export const a = 1;\n").unwrap();
        let (base, secrets, lead, folder) =
            (model.base.clone(), state.secrets.clone(), supervisor.to_string(), folder.to_string_lossy().into_owned());
        let session = state
            .db
            .call(move |conn| {
                let provider = repo::ProviderInput {
                    id: Some("prov_stub".into()),
                    name: "桩".into(),
                    kind: "openai-compatible".into(),
                    base_url: base,
                    api_key: "sk-stub".into(),
                    models: Some(vec!["stub-model".into()]),
                    selected_model: Some("stub-model".into()),
                    is_verified: None,
                };
                let provider = repo::upsert_provider(conn, &secrets, provider)?["id"].as_str().unwrap().to_string();
                let boss = repo::CustomAgentInput {
                    id: Some("api_boss".into()),
                    name: "api_boss".into(),
                    display_name: "接口主控".into(),
                    provider_id: provider,
                    model_id: "stub-model".into(),
                    system_prompt: None,
                    role_tag: None,
                };
                repo::upsert_custom_agent(conn, boss)?;
                let new = repo::NewSession {
                    title: None,
                    workspace_path: Some(folder),
                    supervisor_agent_id: Some(lead),
                    require_plan_approval: Some(true),
                };
                repo::create_session(conn, new, "", "claude")
            })
            .await
            .unwrap()["id"]
            .as_str()
            .unwrap()
            .to_string();
        let app = crate::routes::api(axum::Router::new()).with_state(state.clone());
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let events = state.hub.tap_for_test();
        Office { state, session, model, events, base, server, dir, room, members: Value::Null }
    }

    /// Stores an organization: who holds which position and reports to whom, and whether G1 is on.
    pub(super) async fn organize(&self, enforced: bool, subtree: bool, members: &[(&str, u64, Option<&str>)]) {
        let positions = [
            position(LEAD, "经理", json!({})),
            position(STAFF, "员工", json!({ "canSupervise": false })),
            position(NAMED, "顾问", json!({ "autoDispatch": false })),
            position(IDLE, "旁听", json!({ "roles": [] })),
        ];
        let members: Vec<Value> = members
            .iter()
            .map(|(id, position, to)| {
                json!({ "agentId": id, "positionId": format!("pos_{position:016}"), "departmentId": null, "reportsTo": to,
                        "personalDuty": "", "limits": {} })
            })
            .collect();
        let draft = json!({ "enforced": enforced, "rules": { "subtreeDispatch": subtree, "reviewerOutranks": false },
            "positions": positions, "departments": [], "members": members });
        let draft: org::model::Draft = serde_json::from_value(draft).unwrap();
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

    /// Sends a message of the user's and waits until it is dealt with; `Err` is the `ERROR` event's text.
    pub(super) async fn say(&self, content: &str) -> Result<(), String> {
        let (sid, text) = (self.session.clone(), content.to_string());
        let message = self.state.db.call(move |conn| store::add_message(conn, &sid, ("user", "指挥官"), "USER_TEXT", &text)).await.unwrap();
        let request = UserRequest { content: content.into(), ..Default::default() };
        chat::orchestrate(&self.state, &self.session, request, vec![], message["id"].as_str().unwrap()).await
    }

    /// Status and body of a request.
    pub(super) async fn ask(&self, method: &str, path: &str, body: Value) -> (u16, Value) {
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let request = client.request(method.parse().unwrap(), format!("{}{path}", self.base));
        let request = if method == "GET" { request } else { request.header("content-type", "application/json").body(body.to_string()) };
        let answer = request.send().await.unwrap();
        let (status, text) = (answer.status().as_u16(), answer.text().await.unwrap());
        (status, if status == 204 { Value::Null } else { serde_json::from_str(&text).unwrap() })
    }

    pub(super) async fn session(&self) -> Value {
        let sid = self.session.clone();
        self.state.db.call(move |conn| repo::get_session(conn, &sid)).await.unwrap().unwrap()
    }

    pub(super) async fn messages(&self) -> Vec<Value> {
        let sid = self.session.clone();
        self.state.db.call(move |conn| repo::list_messages(conn, &sid)).await.unwrap()
    }

    /// The text of every message that is not the user's.
    pub(super) async fn told(&self) -> Vec<String> {
        let messages = self.messages().await;
        messages.iter().filter(|m| m["senderId"] != "user").map(|m| m["content"].as_str().unwrap().to_string()).collect()
    }

    pub(super) async fn cards(&self) -> Vec<Value> {
        self.messages().await.into_iter().filter(|m| m["type"] == "PLAN_APPROVAL_CARD").collect()
    }

    /// A card as an earlier planning left it, with its `USER_TEXT` origin.
    pub(super) async fn card(&self, payload: Value) -> Value {
        let (sid, sup) = (self.session.clone(), self.session().await["supervisorAgentId"].as_str().unwrap().to_string());
        self.state
            .db
            .call(move |conn| {
                let origin = store::add_message(conn, &sid, ("user", "指挥官"), "USER_TEXT", GOAL)?;
                let card = store::add_message(conn, &sid, (&sup, "主控"), "PLAN_APPROVAL_CARD", "方案")?;
                let mut plan = json!({"planId": "plan_aaaa1111", "status": "PENDING", "revisionCount": 0, "originMessageId": origin["id"],
                    "originalGoal": GOAL, "attachmentIds": [], "disablePrerequisites": true, "planningInfo": {"stage": 1}, "planMarkdown": "方案",
                    "proposedTasks": [], "feedbackHistory": []});
                plan.as_object_mut().unwrap().extend(payload.as_object().unwrap().clone());
                let patch = MessagePatch { plan_payload: Some(plan), ..MessagePatch::default() };
                Ok(store::update_message(conn, card["id"].as_str().unwrap(), patch)?.unwrap())
            })
            .await
            .unwrap()
    }

    /// Asks for another version of a card.
    pub(super) async fn revise(&self, card: &Value) -> (u16, Value) {
        let body = json!({"planId": card["planPayload"]["planId"], "messageId": card["id"], "feedback": "换个文件名"});
        self.ask("POST", &format!("/api/sessions/{}/plan/revise", self.session), body).await
    }

    /// The first of two stages is delivered.
    pub(super) async fn finished_stage(&self) {
        let task =
            json!({"id": "b", "agentId": "codex", "agentName": "小码", "title": "b", "executionSpec": "写入", "targetFiles": ["src/b.ts"]});
        self.card(json!({"status": "APPROVED", "remainingStages": [[task]]})).await;
        super::stages::offer_next(&self.state, &self.session, "run_plan_aaaa1111", "abc").await;
    }

    /// What is streamed is told by another task than the rest, and the members also whenever the tokens
    /// counted so far are written down, so only the order within each is fixed. The tokens are left out,
    /// and with them an `AGENTS_UPDATED` that says nothing else, even one that comes after the last call.
    async fn everything(&mut self, ended: Result<(), String>) -> Value {
        let (streamed, events): (Vec<Value>, Vec<Value>) =
            self.events().into_iter().partition(|e| e["type"] == "PTY_DATA" || e["type"] == "MESSAGE_STREAM_DELTA");
        let (mut members, events): (Vec<Value>, Vec<Value>) = events.into_iter().partition(|e| e["type"] == "AGENTS_UPDATED");
        members.retain_mut(|e| {
            e["agents"].as_array_mut().unwrap().iter_mut().for_each(|a| drop(a.as_object_mut().unwrap().remove("quota")));
            std::mem::replace(&mut self.members, e.clone()) != *e
        });
        json!({"ended": ended.err(), "streamed": streamed, "members": members, "events": events, "session": self.session().await, "messages": self.messages().await,
               "asked": self.asked()})
    }

    /// The events since the last call.
    pub(super) fn events(&mut self) -> Vec<Value> {
        std::iter::from_fn(|| self.events.try_recv().ok()).collect()
    }

    pub(super) fn asked(&self) -> Vec<String> {
        self.model.requests.lock().unwrap().clone()
    }

    /// `value` without what differs from run to run: ids, times, the folder and the ports.
    pub(super) fn plain(&self, value: &Value) -> String {
        static IDS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\b(sess|msg|plan)_[0-9a-f]{6,}(-[0-9a-f]+)*").unwrap());
        static UUID: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\b[0-9a-f]{8}(-[0-9a-f]{4}){3}-[0-9a-f]{12}\b").unwrap());
        static TIMES: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(r#"\b1[0-9]{12}\b|\b[0-9]{2}-[0-9]{2} [0-9]{2}:[0-9]{2}\b|("(?:\w*[mM]s|elapsed\w*)":)[0-9.]+"#).unwrap()
        });
        static PORTS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"127\.0\.0\.1:[0-9]+").unwrap());
        static PATHS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"<dir>[^"\s]*"#).unwrap());
        static SEPARATORS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\\+").unwrap());
        let mut text = value.to_string();
        let name = self.dir.file_name().unwrap().to_string_lossy();
        for folder in [&self.room, &*self.dir] {
            let dir = json!(folder.to_string_lossy()).to_string();
            let dir = dir.trim_matches('"');
            for form in [dir.replace('\\', "\\\\"), dir.to_string(), dir.replace("\\\\", "/")] {
                text = text.replace(&form, "<dir>");
            }
        }
        text = text.replace(&*name, "<name>");
        let mut names: Vec<String> = Vec::new();
        let text = IDS.replace_all(&text, |c: &regex::Captures| {
            let at = names.iter().position(|n| *n == c[0]).unwrap_or_else(|| {
                names.push(c[0].to_string());
                names.len() - 1
            });
            format!("{}_#{at}", &c[1])
        });
        let text = UUID.replace_all(&text, "<uuid>");
        let text = TIMES.replace_all(&text, "${1}0");
        let text = PORTS.replace_all(&text, "<stub>");
        PATHS.replace_all(&text, |c: &regex::Captures| SEPARATORS.replace_all(&c[0], "/").into_owned()).into_owned()
    }

    pub(super) async fn end(self) {
        self.server.abort();
        let _ = self.server.await;
        let state = self.state.clone();
        drop(self.state);
        tokio::task::spawn_blocking(move || state.db.close()).await.unwrap();
    }
}

/// Positions that would refuse every entrance were they enforced.
pub(super) const NOBODY: [(&str, u64, Option<&str>); 4] =
    [("claude", STAFF, None), ("codex", STAFF, None), ("gemini", NAMED, None), ("api_boss", IDLE, Some("codex"))];

/// The same requests and messages for every entrance; what is told, stored, sent and asked of a model.
/// `plan_gate_off.json` is what the kernel before `plan_gate` (6e87c9b3) made of them.
pub(super) async fn every_entrance(enforced: bool, subtree: bool, members: &[(&str, u64, Option<&str>)]) -> Vec<Value> {
    let mut lines = Vec::new();

    // The routes.
    let mut o = Office::new("codex", vec![answer("好")]).await;
    o.organize(enforced, subtree, members).await;
    let path = format!("/api/sessions/{}", o.session);
    let policy = json!({"enabled": true, "workerCliOnly": false});
    for (what, method, path, body) in [
        ("create with the default supervisor", "POST", "/api/sessions", json!({})),
        ("create with a named one", "POST", "/api/sessions", json!({"supervisorAgentId": " gemini ", "title": "新"})),
        ("change the supervisor", "PATCH", path.as_str(), json!({"supervisorAgentId": "claude"})),
        ("change him to himself", "PATCH", path.as_str(), json!({"supervisorAgentId": "claude"})),
        ("rename", "PATCH", path.as_str(), json!({"title": "改名"})),
        ("change an unknown session", "PATCH", "/api/sessions/none", json!({"supervisorAgentId": "claude"})),
        ("the pool", "GET", "/api/routing-policy", Value::Null),
        ("the rehearsal", "POST", "/api/routing-policy/simulate", json!({"policy": policy})),
        ("bootstrap", "GET", "/api/bootstrap", Value::Null),
    ] {
        let (status, mut body) = o.ask(method, path, body).await;
        if what == "bootstrap" {
            body = json!({"routingPool": body["routingPool"], "activeSession": body["activeSession"], "agents": body["agents"]});
        }
        let value = json!({"status": status, "body": body, "events": o.events()});
        lines.push(json!([what, o.plain(&value)]));
    }
    o.end().await;

    // A CLI that does not start: no direct answer, then the local template; and no plan at all.
    for goal in ["你好", GOAL] {
        let mut o = Office::new("claude", vec![answer("好")]).await;
        o.organize(enforced, subtree, members).await;
        let ended = o.say(goal).await;
        let value = o.everything(ended).await;
        lines.push(json!([format!("a CLI supervisor: {goal}"), o.plain(&value)]));
        o.end().await;
    }

    // A provider: a direct answer, a plan and its revision.
    let mut o = Office::new("api_boss", vec![answer("我在。"), plan("codex")]).await;
    o.organize(enforced, subtree, members).await;
    for goal in ["你好", GOAL] {
        let ended = o.say(goal).await;
        let value = o.everything(ended).await;
        lines.push(json!([format!("an API supervisor: {goal}"), o.plain(&value)]));
    }
    if let Some(card) = o.cards().await.pop() {
        let (status, body) = o.revise(&card).await;
        let value = json!([status, body, o.everything(Ok(())).await]);
        lines.push(json!(["a revision", o.plain(&value)]));
    }
    o.end().await;

    let mut o = Office::new("claude", vec![answer("好")]).await;
    o.organize(enforced, subtree, members).await;
    o.finished_stage().await;
    let value = o.everything(Ok(())).await;
    lines.push(json!(["the next stage", o.plain(&value)]));
    o.end().await;
    lines
}
