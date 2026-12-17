//! The plan approval gate: planning a chat message (`orchestrateUserDirective` up to the
//! proposal), revising and cancelling a plan (`revisePlan`, `cancelPlan` of ops-approval.ts).
//! Approving a plan dispatches workers, which this stage does not have yet.
//!
//! Every database step of one transition runs in one `Db::call` inside a transaction, so a plan
//! card, its session status and the messages around it change together or not at all.

use std::collections::HashSet;
use std::sync::LazyLock;

use regex::Regex;
use rusqlite::Connection;
use serde_json::{Map, Value, json};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

use super::budget::{Budget, Limits, Planned};
use super::claude_stream::partial_plan_markdown;
use super::complexity::{self, Assessment, Level};
use super::graph::{self, GraphOptions};
use super::intent::{self, Directive, is_exact_plan_approval};
use super::planner::{self, DraftError, PlanInput, Stream, find_agent, total_limit_draft};
use super::store::{self, MessagePatch};
use super::{ACTIVE_THREAD_STATUSES, Overlay, SUPERVISOR_STREAM_THREAD_ID, routing};
use crate::error::ApiError;
use crate::server::Shared;
use crate::{repo, util};

/// What a failed step reports; the routes and the `ERROR` event carry it as the message.
pub type StepResult<T> = Result<T, String>;

fn msg(error: ApiError) -> String {
    error.message
}

/// The fields of `SendMessageRequest` the orchestrator reads.
#[derive(Default)]
pub struct UserRequest {
    pub content: String,
    pub skill_name: Option<String>,
    pub target_agent_id: Option<String>,
    pub thinking_mode: Option<String>,
    pub disable_prerequisites: bool,
}

/// `emitSupervisorTerminal`.
fn terminal(state: &Shared, session: &str, data: &str, reset: bool) {
    if data.is_empty() && !reset {
        return;
    }
    let mut event = json!({"type": "PTY_DATA", "threadId": SUPERVISOR_STREAM_THREAD_ID, "sessionId": session, "data": data});
    if reset {
        event["reset"] = json!(true);
    }
    event["timestamp"] = json!(util::now_ms());
    state.hub.broadcast(&event);
}

fn streaming(message: &Value, on: bool) -> Value {
    let mut message = message.clone();
    message["streaming"] = json!(on);
    message
}

fn emit(state: &Shared, kind: &str, key: &str, value: Value) {
    state.hub.broadcast(&json!({"type": kind, key: value}));
}

/// `broadcastAgentsUpdated(sessionId)`.
pub(crate) async fn agents_updated(state: &Shared, supervisor: &str) {
    if let Ok(agents) = state.agents(Some(supervisor.to_string())).await {
        state.hub.broadcast(&json!({"type": "AGENTS_UPDATED", "agents": agents, "cliStore": state.cli_store()}));
    }
}

fn display_name(agents: &[Value], id: &str) -> String {
    find_agent(agents, id).and_then(|a| a["displayName"].as_str()).unwrap_or(id).to_string()
}

fn str_of(v: &Value, key: &str) -> String {
    v[key].as_str().unwrap_or_default().to_string()
}

/// Routes and inputs shared by planning and revising.
struct Routing {
    policy: Value,
    supervisor_route: Option<Value>,
    worker_preview: Option<Value>,
}

async fn routing_for(state: &Shared, supervisor: &str, agents: &[Value], level: Level) -> StepResult<Routing> {
    let secrets = state.secrets.clone();
    let (policy, providers) =
        state.db.call(move |conn| Ok((store::read_policy(conn)?, repo::routing_providers(conn, &secrets)?))).await.map_err(msg)?;
    // No quota tracker in the Rust kernel yet, so no model is marked as exhausted.
    let exhausted = HashSet::new();
    let enabled = policy["enabled"] == true;
    let supervisor_route = (enabled && policy["supervisorUseBestThinking"] == true && level != Level::Low)
        .then(|| routing::best_supervisor(supervisor, agents, &providers, &policy, &exhausted))
        .flatten();
    let worker_preview =
        enabled.then(|| routing::worker_route(supervisor, agents, &providers, &policy, None, &exhausted)).filter(|v| !v.is_null());
    Ok(Routing { policy, supervisor_route, worker_preview })
}

/// Forwards a planner's live output: terminal text, and `MESSAGE_STREAM_DELTA` previews of the
/// plan's markdown on `message`.
fn forward_stream(state: Shared, session: String, message: Option<String>, mut rx: mpsc::Receiver<Stream>) -> JoinHandle<()> {
    tokio::spawn(async move {
        let (mut raw, mut last) = (String::new(), String::new());
        while let Some(item) = rx.recv().await {
            match item {
                Stream::Terminal(text) => terminal(&state, &session, &text, false),
                Stream::Answer(chunk) => {
                    let Some(message_id) = message.as_deref().filter(|_| !chunk.is_empty()) else { continue };
                    raw.push_str(&chunk);
                    let preview = partial_plan_markdown(&raw);
                    if preview.is_empty() || preview == last {
                        continue;
                    }
                    let delta = if preview.starts_with(&last) { preview[last.len()..].to_string() } else { preview.clone() };
                    last.clone_from(&preview);
                    state.hub.broadcast(&json!({
                        "type": "MESSAGE_STREAM_DELTA", "sessionId": session, "messageId": message_id,
                        "delta": delta, "content": preview, "timestamp": util::now_ms(),
                    }));
                }
            }
        }
    })
}

/// `generateExecutionPlanDraft`: `Ok(None)` when the planner was cancelled.
async fn generate(state: &Shared, session: &str, input: PlanInput, message: Option<String>) -> StepResult<Option<Planned>> {
    let mut budget = Budget::new(Limits::from_json(&input.policy["planningTimeoutSeconds"]), input.assessment.level);
    let total = budget.total();
    let (planner_id, mut cancel) = state.orchestrator.start_planner(session);
    let (tx, rx) = mpsc::channel(256);
    let forwarder = forward_stream(state.clone(), session.to_string(), message, rx);
    let outcome = {
        let work = tokio::time::timeout(total, planner::build_draft(&input, &mut budget, &tx));
        tokio::select! {
            result = work => Some(result),
            // A closed channel means the planner was replaced or stopped as well.
            _ = cancel.wait_for(|cancelled| *cancelled) => None,
        }
    };
    drop(tx);
    let _ = forwarder.await;
    state.orchestrator.end_planner(session, planner_id);
    match outcome {
        None => Ok(None),
        Some(Ok(Ok(planned))) => Ok(Some(planned)),
        Some(Ok(Err(DraftError::Invalid(reason)))) if budget.started.elapsed() < total => Err(reason),
        Some(_) => Ok(Some(total_limit_draft(&mut budget))),
    }
}

/// `closeCancelledPlanner`.
async fn close_cancelled(state: &Shared, message: Option<String>) {
    let Some(id) = message.filter(|_| !state.orchestrator.shutting_down()) else { return };
    let patch = MessagePatch { content: Some("规划已取消，未派发任务。".into()), ..MessagePatch::default() };
    if let Ok(Some(m)) = state.db.call(move |conn| store::update_message(conn, &id, patch)).await {
        emit(state, "MESSAGE_UPDATED", "message", streaming(&m, false));
    }
}

fn thinking_reason(a: &Assessment) -> String {
    format!("{} ({}/100) · {}", a.label(), a.score, a.reasons.join("；"))
}

/// The fields of a plan payload after `planningInfo` (`PlanPayload` key order).
fn put_plan_tail(p: &mut Map<String, Value>, planned: &Planned) {
    p.insert("planningInfo".into(), planned.info.clone());
    if let Some(stages) = &planned.draft.remaining_stages {
        p.insert("remainingStages".into(), json!(stages));
    }
}

fn put_thinking(p: &mut Map<String, Value>, a: &Assessment, routes: &Routing) {
    p.insert("thinkingLevel".into(), json!(a.level.as_str()));
    p.insert("thinkingMode".into(), json!(a.mode));
    p.insert("complexityScore".into(), json!(a.score));
    p.insert("thinkingReason".into(), json!(thinking_reason(a)));
    if let Some(route) = &routes.supervisor_route {
        p.insert("routingDecision".into(), route.clone());
    }
    if let Some(preview) = &routes.worker_preview {
        p.insert("workerRoutePreview".into(), preview.clone());
    }
}

fn new_plan_id() -> String {
    format!("plan_{}", util::uuid_prefix(8))
}

fn has_active_threads(conn: &Connection, session: &str) -> Result<bool, ApiError> {
    Ok(repo::list_threads(conn, session)?.iter().any(|t| ACTIVE_THREAD_STATUSES.contains(&t["status"].as_str().unwrap_or_default())))
}

static COMPACT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^(?:/compact|/压缩记忆)(?:\s+([\s\S]+))?$").expect("compact pattern"));

/// `handleUserMessage` after the user message is stored: plans the directive and reports a
/// failure as an `ERROR` event.
pub fn spawn_directive(state: Shared, session: String, request: UserRequest, attachments: Vec<Value>, message_id: String) {
    tokio::spawn(async move {
        if let Err(message) = orchestrate(&state, &session, request, attachments, &message_id).await {
            state.hub.broadcast(&json!({"type": "ERROR", "message": message, "sessionId": session}));
        }
    });
}

/// `orchestrateUserDirective` up to the plan proposal.
async fn orchestrate(state: &Shared, session_id: &str, request: UserRequest, attachments: Vec<Value>, message_id: &str) -> StepResult<()> {
    let sid = session_id.to_string();
    let Some(session) = state.db.call(move |conn| repo::get_session(conn, &sid)).await.map_err(msg)? else { return Ok(()) };
    let supervisor = str_of(&session, "supervisorAgentId");
    let agents = state.agents(Some(supervisor.clone())).await.map_err(msg)?;
    let req = intent::Request {
        content: &request.content,
        skill_name: request.skill_name.as_deref(),
        target_agent_id: request.target_agent_id.as_deref(),
        thinking_mode: request.thinking_mode.as_deref(),
        disable_prerequisites: request.disable_prerequisites,
        attachment_count: attachments.len(),
    };
    let directive = intent::parse(&req, &agents);
    if directive.confirm_plan {
        return confirm_plan(state, session_id).await;
    }
    if COMPACT.is_match(&directive.clean_content) && !directive.plan_only {
        return Err("Rust 内核暂未实现会话记忆压缩，请改用 TypeScript 内核。".into());
    }
    if directive.target_agent_id.is_some() {
        return Err("Rust 内核暂未实现 @ 点名直接派发，请改用 TypeScript 内核。".into());
    }
    plan_directive(state, &session, &supervisor, agents, directive, attachments, message_id).await
}

/// The `confirmPlan` branch: the one pending card with tasks is approved.
async fn confirm_plan(state: &Shared, session_id: &str) -> StepResult<()> {
    let sid = session_id.to_string();
    let messages = state.db.call(move |conn| repo::list_messages(conn, &sid)).await.map_err(msg)?;
    let cards: Vec<&Value> = messages.iter().filter(|m| store::is_pending_card(m)).collect();
    let pending: Vec<&&Value> =
        cards.iter().filter(|c| c["planPayload"]["proposedTasks"].as_array().is_some_and(|t| !t.is_empty())).collect();
    if pending.is_empty() && !cards.is_empty() {
        return Err("方案受阻，请在卡片上点击“重新规划”。".into());
    }
    if pending.len() > 1 {
        return Err("当前会话有多个待确认方案，请在对应的方案卡片上确认。".into());
    }
    let Some(card) = pending.first() else { return Err("当前会话没有待确认的方案。".into()) };
    let request =
        json!({"planId": card["planPayload"]["planId"], "messageId": card["id"], "revisionCount": card["planPayload"]["revisionCount"]});
    super::approve::approve(state, session_id, &request).await
}

async fn plan_directive(
    state: &Shared,
    session: &Value,
    supervisor: &str,
    agents: Vec<Value>,
    directive: Directive,
    attachments: Vec<Value>,
    message_id: &str,
) -> StepResult<()> {
    let session_id = str_of(session, "id");
    let workspace = str_of(session, "workspacePath");
    let files = intent::file_paths(&directive.clean_content);
    let assessment = complexity::assess(&complexity::Input {
        text: &directive.clean_content,
        attachment_count: attachments.len(),
        attachment_total_bytes: attachments.iter().filter_map(|a| a["size"].as_i64()).sum(),
        target_files_count: files.len(),
        skill_name: directive.explicit_skill_name.as_deref(),
        mode: Some(&directive.thinking_mode),
    });
    // Light chat and status questions get a direct supervisor answer in the TypeScript kernel;
    // that answer is not ported, so they are planned like any other message (the TypeScript
    // kernel falls back the same way when the direct answer is empty).
    let routes = routing_for(state, supervisor, &agents, assessment.level).await?;
    let sid = session_id.clone();
    let planning = state.db.call(move |conn| store::set_status(conn, &sid, "PLANNING", Some(10.0))).await.map_err(msg)?;
    if let Some(s) = planning {
        emit(state, "SESSION_UPDATED", "session", s);
    }
    let title = match &routes.supervisor_route {
        Some(route) => format!("旗舰模型 {} 深度拆解中", str_of(route, "modelId")),
        None => format!("正在规划方案 ({})", assessment.label()),
    };
    state.orchestrator.set_overlay(supervisor, Some(Overlay { status: "PLANNING", progress: 15, title: Some(title) }));
    agents_updated(state, supervisor).await;

    let ws = workspace.clone();
    let memories = state.db.call(move |conn| repo::list_memories(conn, Some(&ws))).await.map_err(msg)?;
    let live = !(assessment.level == Level::Low && attachments.is_empty());
    let name = display_name(&agents, supervisor);
    let mut placeholder = None;
    if live {
        let (sid, sup, sup_name) = (session_id.clone(), supervisor.to_string(), name.clone());
        let m = state
            .db
            .call(move |conn| store::add_message(conn, &sid, (&sup, &sup_name), "SUPERVISOR_PLAN", "正在深度思考并编排技术执行方案..."))
            .await
            .map_err(msg)?;
        emit(state, "MESSAGE_ADDED", "message", streaming(&m, true));
        placeholder = Some(str_of(&m, "id"));
        terminal(state, &session_id, &format!("\x1b[36m[AgentOffice 主控]\x1b[0m {name} 正在规划技术执行方案...\r\n\r\n"), true);
    }
    let input = PlanInput {
        workspace,
        supervisor_id: supervisor.to_string(),
        goal: directive.clean_content.clone(),
        attachments: attachments.clone(),
        memories,
        agents,
        feedback: Vec::new(),
        assessment: assessment.clone(),
        supervisor_route: routes.supervisor_route.clone(),
        worker_preview: routes.worker_preview.clone(),
        policy: routes.policy.clone(),
    };
    let Some(planned) = generate(state, &session_id, input, placeholder.clone()).await? else {
        close_cancelled(state, placeholder).await;
        return Ok(());
    };
    if live {
        terminal(state, &session_id, "\r\n\x1b[32m[主控流式输出完成]\x1b[0m\r\n", false);
    }
    let proposal = Proposal {
        session_id,
        supervisor: supervisor.to_string(),
        supervisor_name: name,
        planned,
        origin_message_id: message_id.to_string(),
        original_goal: directive.clean_content,
        attachment_ids: attachments.iter().map(|a| a["id"].clone()).collect(),
        disable_prerequisites: directive.disable_prerequisites,
        assessment,
        routes,
        existing_message_id: placeholder,
        require_approval: directive.plan_only,
        attachments,
    };
    propose(state, proposal).await
}

struct Proposal {
    session_id: String,
    supervisor: String,
    supervisor_name: String,
    planned: Planned,
    origin_message_id: String,
    original_goal: String,
    attachment_ids: Vec<Value>,
    disable_prerequisites: bool,
    assessment: Assessment,
    routes: Routing,
    existing_message_id: Option<String>,
    /// `/plan`: wait for approval even when the session does not require it.
    require_approval: bool,
    attachments: Vec<Value>,
}

/// `proposeExecutionPlan` with `persistPlanMessage`; a plan that needs no approval is recorded as
/// approved with its run and dispatched at once.
async fn propose(state: &Shared, p: Proposal) -> StepResult<()> {
    let draft = &p.planned.draft;
    let tasks = if draft.proposed_tasks.is_empty() && !p.planned.diagnostics.is_empty() {
        Vec::new()
    } else {
        graph::validate(&draft.proposed_tasks, GraphOptions { strict: draft.graph_version == Some(1), full_plan: false })?
    };
    let sid0 = p.session_id.clone();
    let current = state.db.call(move |conn| repo::get_session(conn, &sid0)).await.map_err(msg)?;
    let awaiting = current.as_ref().is_none_or(|s| s["requirePlanApproval"] != false) || p.require_approval || tasks.is_empty();
    let approval = match (&current, awaiting) {
        (Some(session), false) => Some(super::managed::approval_workspace(session["workspacePath"].as_str().unwrap_or_default()).await),
        _ => None,
    };
    let mut payload = Map::new();
    let plan_id = new_plan_id();
    payload.insert("planId".into(), json!(plan_id));
    payload.insert("status".into(), json!(if awaiting { "PENDING" } else { "APPROVED" }));
    payload.insert("originMessageId".into(), json!(p.origin_message_id));
    payload.insert("originalGoal".into(), json!(p.original_goal));
    payload.insert("attachmentIds".into(), json!(p.attachment_ids));
    payload.insert("disablePrerequisites".into(), json!(p.disable_prerequisites));
    if let Some(version) = draft.graph_version.filter(|v| *v != 0) {
        payload.insert("graphVersion".into(), json!(version));
    }
    put_plan_tail(&mut payload, &p.planned);
    if !p.planned.diagnostics.is_empty() {
        payload.insert("planningDiagnostics".into(), json!(p.planned.diagnostics));
    }
    payload.insert("planMarkdown".into(), json!(draft.plan_markdown));
    payload.insert("proposedTasks".into(), json!(tasks));
    payload.insert("revisionCount".into(), json!(0));
    payload.insert("feedbackHistory".into(), json!([]));
    put_thinking(&mut payload, &p.assessment, &p.routes);
    if !awaiting {
        payload.insert("runId".into(), json!(format!("run_{plan_id}")));
    }
    let plan = Value::Object(payload);
    let plan_for_dispatch = plan.clone();
    let kind = if awaiting { "PLAN_APPROVAL_CARD" } else { "SUPERVISOR_PLAN" };
    let (sid, sup, sup_name, origin, existing) =
        (p.session_id.clone(), p.supervisor.clone(), p.supervisor_name, p.origin_message_id, p.existing_message_id.clone());
    let (message, session) = state
        .db
        .call(move |conn| {
            let tx = conn.transaction()?;
            if repo::get_session(&tx, &sid)?.is_none() {
                return Err(ApiError::not_found(format!("Session not found: {sid}"), None));
            }
            let Some(session) = repo::get_session(&tx, &sid)? else {
                return Err(ApiError::not_found(format!("Session not found: {sid}"), None));
            };
            let from_origin = repo::get_message(&tx, &origin)?;
            if !from_origin.is_some_and(|m| m["sessionId"] == sid.as_str() && m["type"] == "USER_TEXT") {
                return Err(ApiError::conflict("规划来源消息与当前会话不匹配", None));
            }
            let content = plan["planMarkdown"].as_str().unwrap_or_default().to_string();
            let message = match existing {
                Some(id) => {
                    let current = repo::get_message(&tx, &id)?;
                    if !current.is_some_and(|m| {
                        m["sessionId"] == sid.as_str() && m["senderId"] == sup.as_str() && m.get("planPayload").is_none_or(Value::is_null)
                    }) {
                        return Err(ApiError::conflict("规划占位消息与当前会话不匹配", None));
                    }
                    let patch = MessagePatch {
                        kind: Some(kind.into()),
                        content: Some(content),
                        skill_used: None,
                        plan_payload: Some(plan.clone()),
                    };
                    store::update_message(&tx, &id, patch)?.ok_or_else(|| ApiError::conflict("保存方案失败", None))?
                }
                None => {
                    let m = store::add_message(&tx, &sid, (&sup, &sup_name), kind, &content)?;
                    let patch = MessagePatch { plan_payload: Some(plan.clone()), ..MessagePatch::default() };
                    store::update_message(&tx, m["id"].as_str().unwrap_or_default(), patch)?
                        .ok_or_else(|| ApiError::conflict("保存方案失败", None))?
                }
            };
            let session = match approval {
                None => store::set_status(&tx, &sid, "AWAITING_PLAN_APPROVAL", None)?,
                Some(approval) => {
                    let run_id = plan["runId"].as_str().unwrap_or_default();
                    if run_id.is_empty() || super::runs::get_run(&tx, run_id)?.is_some() {
                        return Err(ApiError::conflict("方案运行标识缺失或已占用", None));
                    }
                    let record = super::approve::run_record(&session, &sup, &plan, &Map::new(), approval, store::read_policy(&tx)?);
                    super::runs::save_run(&tx, run_id, &record)?;
                    None
                }
            };
            tx.commit()?;
            Ok((message, session))
        })
        .await
        .map_err(msg)?;
    if p.existing_message_id.is_some() {
        emit(state, "MESSAGE_UPDATED", "message", streaming(&message, false));
    } else {
        emit(state, "MESSAGE_ADDED", "message", message);
    }
    if !awaiting {
        // Only a plan that can run and needs no confirmation starts by itself.
        let opts = super::dispatch::DispatchOptions {
            run_id: format!("run_{plan_id}"),
            attachments: p.attachments,
            level: Some(p.assessment.level),
            allow_auto_publish: true,
            ..Default::default()
        };
        let tasks = plan_for_dispatch["proposedTasks"].as_array().cloned().unwrap_or_default();
        return super::dispatch::dispatch(state, &p.session_id, &tasks, &p.original_goal, opts).await;
    }
    state
        .orchestrator
        .set_overlay(&p.supervisor, Some(Overlay { status: "AWAITING_PLAN_APPROVAL", progress: 25, title: Some("等待方案确认".into()) }));
    if let Some(session) = session {
        emit(state, "SESSION_UPDATED", "session", session);
    }
    agents_updated(state, &p.supervisor).await;
    Ok(())
}

/// `getPlanOrigin`: the goal, attachments and source message of a plan card.
pub(crate) fn plan_origin(conn: &Connection, card: &Value) -> Result<(String, Vec<Value>, Option<String>), ApiError> {
    let session = card["sessionId"].as_str().unwrap_or_default();
    let plan = &card["planPayload"];
    let original = match plan["originMessageId"].as_str() {
        Some(id) => repo::get_message(conn, id)?,
        None => {
            let history = repo::list_messages(conn, session)?;
            let index = history.iter().position(|m| m["id"] == card["id"]).unwrap_or(0);
            history[..index]
                .iter()
                .rev()
                .find(|m| {
                    let content = m["content"].as_str().unwrap_or_default();
                    m["type"] == "USER_TEXT" && !is_exact_plan_approval(content) && !content.starts_with("修改意见：")
                })
                .cloned()
        }
    };
    let origin = original.filter(|m| m["sessionId"] == session && m["type"] == "USER_TEXT");
    let attachments: Vec<Value> = match plan["attachmentIds"].as_array() {
        Some(ids) => {
            let ids: Vec<String> = ids.iter().filter_map(|v| v.as_str().map(str::to_string)).collect();
            let found: Vec<Value> = repo::attachments_by_ids(conn, &ids)?.into_iter().filter(|a| a["sessionId"] == session).collect();
            let distinct: HashSet<&String> = ids.iter().collect();
            if distinct.len() != found.len() {
                return Err(ApiError::not_found("原方案的附件已丢失或不属于当前会话，请重新上传后规划。", None));
            }
            found
        }
        None => origin
            .as_ref()
            .and_then(|m| m["attachments"].as_array())
            .into_iter()
            .flatten()
            .filter(|a| a["sessionId"] == session)
            .cloned()
            .collect(),
    };
    let goal = plan["originalGoal"]
        .as_str()
        .map(str::to_string)
        .or_else(|| origin.as_ref().map(|m| str_of(m, "content")))
        .unwrap_or_else(|| str_of(plan, "planMarkdown"));
    Ok((goal, attachments, origin.map(|m| str_of(&m, "id"))))
}

/// A revise or cancel request (`PlanReviseRequest`, `PlanCancelRequest`).
pub struct CardRequest {
    pub plan_id: String,
    pub message_id: Option<String>,
    pub text: Option<String>,
}

/// `revisePlan`: marks the card as revised, records the feedback and plans again.
pub async fn revise(state: &Shared, session_id: &str, req: CardRequest) -> StepResult<()> {
    let raw_feedback = req.text.clone().unwrap_or_default();
    let feedback = raw_feedback.trim().to_string();
    let sid = session_id.to_string();
    let prepared = state
        .db
        .call(move |conn| {
            let tx = conn.transaction()?;
            let session = repo::get_session(&tx, &sid)?.ok_or_else(|| ApiError::not_found(format!("Session not found: {sid}"), None))?;
            let card = store::plan_card(&tx, &sid, &req.plan_id, req.message_id.as_deref())?;
            if card["planPayload"]["status"] != "PENDING" {
                return Err(ApiError::conflict("只能修订待确认的方案。", None));
            }
            if feedback.is_empty() {
                return Err(ApiError::conflict("请输入要修改的内容。", None));
            }
            let (goal, attachments, origin) = plan_origin(&tx, &card)?;
            let mut history: Vec<Value> = card["planPayload"]["feedbackHistory"].as_array().cloned().unwrap_or_default();
            history.push(json!(feedback));
            history.retain(|f| f.as_str().is_some_and(|s| !s.is_empty()));
            let mut old = card["planPayload"].clone();
            old["status"] = json!("REVISION_REQUESTED");
            old["feedbackHistory"] = json!(history);
            let patch = MessagePatch { plan_payload: Some(old), ..MessagePatch::default() };
            let previous = store::update_message(&tx, card["id"].as_str().unwrap_or_default(), patch)?;
            let note = store::add_message(&tx, &sid, ("user", "指挥官"), "USER_TEXT", &format!("修改意见：{feedback}"))?;
            let planning = store::set_status(&tx, &sid, "PLANNING", None)?;
            tx.commit()?;
            Ok((session, card, goal, attachments, origin, history, previous, note, planning))
        })
        .await
        .map_err(msg)?;
    let (session, card, goal, attachments, origin, history, previous, note, planning) = prepared;
    if let Some(m) = previous {
        emit(state, "MESSAGE_UPDATED", "message", m);
    }
    emit(state, "MESSAGE_ADDED", "message", note);
    if let Some(s) = planning {
        emit(state, "SESSION_UPDATED", "session", s);
    }
    let supervisor = str_of(&session, "supervisorAgentId");
    state
        .orchestrator
        .set_overlay(&supervisor, Some(Overlay { status: "PLANNING", progress: 20, title: Some("正在根据反馈修订执行方案".into()) }));
    agents_updated(state, &supervisor).await;

    let old_plan = &card["planPayload"];
    let workspace = str_of(&session, "workspacePath");
    let ws = workspace.clone();
    let memories = state.db.call(move |conn| repo::list_memories(conn, Some(&ws))).await.map_err(msg)?;
    let agents = state.agents(Some(supervisor.clone())).await.map_err(msg)?;
    let text = format!("{goal}\n{raw_feedback}");
    let assessment = complexity::assess(&complexity::Input {
        text: &text,
        attachment_count: attachments.len(),
        attachment_total_bytes: attachments.iter().filter_map(|a| a["size"].as_i64()).sum(),
        target_files_count: intent::file_paths(&text).len(),
        skill_name: old_plan["skillName"].as_str(),
        mode: Some(old_plan["thinkingMode"].as_str().unwrap_or("auto")),
    });
    let routes = routing_for(state, &supervisor, &agents, assessment.level).await?;
    let name = display_name(&agents, &supervisor);
    let (sid, sup, sup_name) = (session_id.to_string(), supervisor.clone(), name.clone());
    let placeholder = state
        .db
        .call(move |conn| store::add_message(conn, &sid, (&sup, &sup_name), "SUPERVISOR_PLAN", "正在根据反馈重新思考并修订技术执行方案..."))
        .await
        .map_err(msg)?;
    emit(state, "MESSAGE_ADDED", "message", streaming(&placeholder, true));
    let placeholder_id = str_of(&placeholder, "id");
    terminal(state, session_id, &format!("\x1b[36m[AgentOffice 主控]\x1b[0m {name} 正在修订方案...\r\n\r\n"), true);
    let feedback_list: Vec<String> = history.iter().filter_map(|f| f.as_str().map(str::to_string)).collect();
    let input = PlanInput {
        workspace,
        supervisor_id: supervisor.clone(),
        goal: goal.clone(),
        attachments: attachments.clone(),
        memories,
        agents,
        feedback: feedback_list,
        assessment: assessment.clone(),
        supervisor_route: routes.supervisor_route.clone(),
        worker_preview: routes.worker_preview.clone(),
        policy: routes.policy.clone(),
    };
    let planned = generate(state, session_id, input, Some(placeholder_id.clone())).await?;
    terminal(state, session_id, "\r\n\x1b[32m[主控流式输出完成]\x1b[0m\r\n", false);
    let Some(planned) = planned else {
        close_cancelled(state, Some(placeholder_id)).await;
        return Ok(());
    };
    let revision = old_plan["revisionCount"].as_i64().unwrap_or(0) + 1;
    let mut payload = Map::new();
    payload.insert("planId".into(), json!(new_plan_id()));
    payload.insert("status".into(), json!("PENDING"));
    if let Some(origin) = origin {
        payload.insert("originMessageId".into(), json!(origin));
    }
    payload.insert("originalGoal".into(), json!(goal));
    payload.insert("attachmentIds".into(), json!(attachments.iter().map(|a| a["id"].clone()).collect::<Vec<_>>()));
    payload.insert("disablePrerequisites".into(), json!(old_plan["disablePrerequisites"] == true));
    if let Some(version) = planned.draft.graph_version.filter(|v| *v != 0) {
        payload.insert("graphVersion".into(), json!(version));
    }
    put_plan_tail(&mut payload, &planned);
    if let Some(sha) = old_plan.get("previousStageSha").filter(|v| !v.is_null()) {
        payload.insert("previousStageSha".into(), sha.clone());
    }
    if !planned.diagnostics.is_empty() {
        payload.insert("planningDiagnostics".into(), json!(planned.diagnostics));
    }
    let skill = old_plan["skillName"].as_str().map(str::to_string);
    if let Some(skill) = &skill {
        payload.insert("skillName".into(), json!(skill));
    }
    payload.insert("planMarkdown".into(), json!(planned.draft.plan_markdown));
    payload.insert("proposedTasks".into(), json!(planned.draft.proposed_tasks));
    payload.insert("revisionCount".into(), json!(revision));
    payload.insert("feedbackHistory".into(), json!(history));
    put_thinking(&mut payload, &assessment, &routes);
    let sid = session_id.to_string();
    let content = planned.draft.plan_markdown.clone();
    let (card, session) = state
        .db
        .call(move |conn| {
            let tx = conn.transaction()?;
            let patch = MessagePatch {
                kind: Some("PLAN_APPROVAL_CARD".into()),
                content: Some(content),
                skill_used: skill.map(Some),
                plan_payload: Some(Value::Object(payload)),
            };
            let card = store::update_message(&tx, &placeholder_id, patch)?;
            let session = store::set_status(&tx, &sid, "AWAITING_PLAN_APPROVAL", None)?;
            tx.commit()?;
            Ok((card, session))
        })
        .await
        .map_err(msg)?;
    if let Some(card) = card {
        emit(state, "MESSAGE_UPDATED", "message", streaming(&card, false));
    }
    if let Some(session) = session {
        emit(state, "SESSION_UPDATED", "session", session);
    }
    let title = format!("方案已修订 (#{revision})，等待确认");
    state.orchestrator.set_overlay(&supervisor, Some(Overlay { status: "AWAITING_PLAN_APPROVAL", progress: 25, title: Some(title) }));
    agents_updated(state, &supervisor).await;
    Ok(())
}

/// `cancelPlan`.
pub async fn cancel(state: &Shared, session_id: &str, req: CardRequest) -> StepResult<()> {
    let sid = session_id.to_string();
    let done = state
        .db
        .call(move |conn| {
            let tx = conn.transaction()?;
            let session = repo::get_session(&tx, &sid)?.ok_or_else(|| ApiError::not_found(format!("Session not found: {sid}"), None))?;
            let card = store::plan_card(&tx, &sid, &req.plan_id, req.message_id.as_deref())?;
            match card["planPayload"]["status"].as_str() {
                Some("CANCELLED") => return Ok(None),
                Some("PENDING") => {}
                _ => return Err(ApiError::conflict("只能取消待确认的方案。", None)),
            }
            let mut plan = card["planPayload"].clone();
            plan["status"] = json!("CANCELLED");
            let patch = MessagePatch { plan_payload: Some(plan), ..MessagePatch::default() };
            let updated = store::update_message(&tx, card["id"].as_str().unwrap_or_default(), patch)?;
            let reason = req.text.as_deref().map(str::trim).filter(|r| !r.is_empty());
            let text = reason.map_or_else(|| "执行方案已取消。".to_string(), |r| format!("方案已取消：{r}"));
            let note = store::add_message(&tx, &sid, ("system", "系统"), "SYSTEM_EVENT", &text)?;
            let idle = !has_active_threads(&tx, &sid)?
                && !store::has_pending_plan(&tx, &sid)?
                && session["planStatus"] == "AWAITING_PLAN_APPROVAL";
            // With active threads the TypeScript kernel recomputes the session's completion; the
            // Rust kernel does not run threads yet and leaves the session as it is.
            let reset = if idle { store::set_status(&tx, &sid, "IDLE", Some(0.0))? } else { None };
            tx.commit()?;
            Ok(Some((session, updated, note, idle, reset)))
        })
        .await
        .map_err(msg)?;
    let Some((session, updated, note, idle, reset)) = done else { return Ok(()) };
    if let Some(m) = updated {
        emit(state, "MESSAGE_UPDATED", "message", m);
    }
    emit(state, "MESSAGE_ADDED", "message", note);
    let supervisor = str_of(&session, "supervisorAgentId");
    if idle {
        state.orchestrator.set_overlay(&supervisor, None);
    }
    if let Some(s) = reset {
        emit(state, "SESSION_UPDATED", "session", s);
    }
    agents_updated(state, &supervisor).await;
    Ok(())
}
