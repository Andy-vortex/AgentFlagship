//! The plan approval gate: planning a chat message (`orchestrateUserDirective` up to the
//! proposal and its approval or dispatch. Revising and cancelling are in plan_revise.rs, approving
//! a card in approve.rs.
//!
//! Every database step of one transition runs in one `Db::call` inside a transaction, so a plan
//! card, its session status and the messages around it change together or not at all.

use std::collections::HashSet;

use rusqlite::Connection;
use serde_json::{Map, Value, json};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

use super::budget::{Budget, Limits, Planned};
use super::claude_stream::partial_plan_markdown;
use super::complexity::{Assessment, Level};
use super::graph::{self, GraphOptions};
use super::intent::{is_exact_plan_approval, is_revision_note};
use super::lineup::{Crew, Positions};
use super::planned_by;
use super::planner::{self, DraftError, PlanInput, Stream, find_agent, total_limit_draft};
use super::store::{self, MessagePatch};
use super::{ACTIVE_THREAD_STATUSES, Overlay, SUPERVISOR_STREAM_THREAD_ID, plan_gate, routing, scheduled_turn};
use crate::error::ApiError;
use crate::org::effective::Way;
use crate::org::supervise::planners;
use crate::org::supervise::{self, Needed, start_facts};
use crate::server::Shared;
use crate::{logging, repo, util};

/// What a failed step reports; the routes and the `ERROR` event carry it as the message.
pub type StepResult<T> = Result<T, String>;

pub(super) fn msg(error: ApiError) -> String {
    error.message
}

/// The project blueprint and repo map blocks of the planning prompt (`buildPlanDraft`); none for a
/// request the local template answers, as the TypeScript kernel builds them only after that check.
pub(super) async fn context_blocks(state: &Shared, workspace: &str, template: bool) -> (String, String) {
    if template || workspace.is_empty() {
        return (String::new(), String::new());
    }
    let root = crate::code_index::normalize_root(workspace);
    let blueprint = match crate::code_index::blueprint::get_or_build(state, &root, false).await {
        Ok(bp) => format!("[项目架构蓝图 (Project Blueprint)]\n{}", bp["blueprintMarkdown"].as_str().unwrap_or_default()),
        Err(_) => String::new(),
    };
    // The planner's map keeps the global order (no query), as in the TypeScript kernel.
    let map = crate::code_index::query::planning_block(state, &root, 5200.0, 36.0).await;
    (blueprint, map)
}

/// Nothing can be done in this folder because a removal of the project stopped on its way (`why`): that stays in the
/// conversation, where a notice that goes away and the record of a scheduled run are not. Once, as long as nothing else is said.
pub(super) async fn tell_stopped_removal(state: &Shared, session_id: &str, workspace: &str, why: &str) {
    if crate::local::work::stopped_removal(state, workspace).await.as_deref() != Some(why) {
        return;
    }
    let (sid, text) = (session_id.to_string(), why.to_string());
    let added = state.db.call(move |conn| {
        let said = |m: &Value| m["type"] == "SYSTEM_EVENT" && m["content"] == text.as_str();
        if repo::list_messages(conn, &sid)?.last().is_some_and(said) {
            return Ok(None);
        }
        store::add_message(conn, &sid, ("system", "本地文件夹"), "SYSTEM_EVENT", &text).map(Some)
    });
    match added.await {
        Ok(Some(message)) => emit(state, "MESSAGE_ADDED", "message", message),
        Ok(None) => {}
        Err(error) => crate::logging::warn("LOCAL", "没能在会话里说明项目移除停在了半路", json!({ "error": msg(error) })),
    }
}

/// Something only the internal copy had was put aside before it was brought up to date: the conversation says what and where.
pub(super) async fn tell_set_aside(state: &Shared, session_id: &str, text: Option<String>) {
    let Some(text) = text else { return };
    let sid = session_id.to_string();
    match state.db.call(move |conn| store::add_message(conn, &sid, ("system", "本地文件夹"), "SYSTEM_EVENT", &text)).await {
        Ok(message) => emit(state, "MESSAGE_ADDED", "message", message),
        Err(error) => crate::logging::warn("LOCAL", "没能在会话里说明有内容挪到了旁边", json!({ "error": msg(error) })),
    }
}

/// The folder a planning of this session reads (`local::work::planning`). When the internal copy of a
/// local folder project could not be brought up to date, a message in the session says so. The second one is to be kept
/// until nothing reads there any more: the copy is not deleted before.
pub(super) async fn planning_folder(
    state: &Shared,
    session_id: &str,
    workspace: &str,
) -> StepResult<(String, crate::local::work::Reading)> {
    let (folder, reading, note, aside) = match crate::local::work::planning(state, workspace).await {
        Ok(planning) => (planning.folder, planning.reading, planning.note, planning.aside),
        Err(why) => {
            tell_stopped_removal(state, session_id, workspace, &why).await;
            return Err(why);
        }
    };
    tell_set_aside(state, session_id, aside).await;
    if let Some(note) = note {
        let sid = session_id.to_string();
        let added = state.db.call(move |conn| store::add_message(conn, &sid, ("system", "本地文件夹"), "SYSTEM_EVENT", &note)).await;
        emit(state, "MESSAGE_ADDED", "message", added.map_err(msg)?);
    }
    Ok((folder, reading))
}

/// The API planner for this plan, when the route or the supervisor is an API agent.
pub(super) async fn api_planner(
    state: &Shared,
    route: Option<&Value>,
    agents: &[Value],
    supervisor: &str,
) -> Result<Option<super::api_model::ApiTarget>, String> {
    let route = route.cloned();
    let supervisor = find_agent(agents, supervisor).cloned();
    let secrets = state.secrets.clone();
    state.db.call(move |conn| super::api_model::planner_target(conn, &secrets, route.as_ref(), supervisor.as_ref())).await.map_err(msg)
}

/// The fields of `SendMessageRequest` the orchestrator reads.
#[derive(Default)]
pub struct UserRequest {
    pub content: String,
    pub skill_name: Option<String>,
    pub target_agent_id: Option<String>,
    pub thinking_mode: Option<String>,
    pub disable_prerequisites: bool,
    /// What the card showed that "approve it" is about (`shown.rs`).
    pub shown: Option<String>,
    /// A scheduled task says it for the user: it is planned like `/plan`, so the plan waits for the
    /// user whatever the session's setting becomes meanwhile (`scheduled_turn`).
    pub scheduled: bool,
    /// The user clicked that such a sentence may start (`unattended::start`): they are there now.
    pub started_by_user: bool,
}

/// `emitSupervisorTerminal`.
pub(super) fn terminal(state: &Shared, session: &str, data: &str, reset: bool) {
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

pub(super) fn streaming(message: &Value, on: bool) -> Value {
    let mut message = message.clone();
    message["streaming"] = json!(on);
    message
}

pub(super) fn emit(state: &Shared, kind: &str, key: &str, value: Value) {
    state.hub.broadcast(&json!({"type": kind, key: value}));
}

/// `broadcastAgentsUpdated(sessionId)`.
pub(crate) async fn agents_updated(state: &Shared, supervisor: &str) {
    let _ = state.announce_agents(Some(supervisor.to_string())).await;
}

pub(super) fn display_name(agents: &[Value], id: &str) -> String {
    find_agent(agents, id).and_then(|a| a["displayName"].as_str()).unwrap_or(id).to_string()
}

pub(super) fn str_of(v: &Value, key: &str) -> String {
    v[key].as_str().unwrap_or_default().to_string()
}

/// Routes and inputs shared by planning and revising.
pub(super) struct Routing {
    pub(super) policy: Value,
    pub(super) supervisor_route: Option<Value>,
    pub(super) worker_preview: Option<Value>,
}

/// `placeholder`: the message that stands for the plan so far, if there is one.
pub(super) async fn routing_for(
    state: &Shared,
    session: &str,
    supervisor: &str,
    agents: &[Value],
    level: Level,
    placeholder: Option<&str>,
    skills: &[String],
) -> StepResult<Routing> {
    let org = plan_gate::may_go_on(state, session, &[supervisor], agents, placeholder).await?;
    let secrets = state.secrets.clone();
    let (policy, providers) =
        match state.db.call(move |conn| Ok((store::read_policy(conn)?, repo::routing_providers(conn, &secrets)?))).await {
            Ok(pair) => pair,
            Err(error) => return Err(plan_gate::close_placeholder(state, session, supervisor, placeholder, msg(error)).await),
        };
    // Models a failed request marked as exhausted (`markRouteExhausted`) are not kept by the Rust
    // kernel; usage limits are checked by the routing candidates themselves.
    let exhausted = HashSet::new();
    let enabled = policy["enabled"] == true;
    // Whoever plans reads the skills chosen for the plan (P14).
    let leads = planners(Some(&org), agents, supervisor);
    let may_plan = |id: &str| leads(id) && skills.iter().all(|key| org.effective(id).allows_skill(key));
    let supervisor_route = (enabled && policy["supervisorUseBestThinking"] == true && level != Level::Low)
        .then(|| routing::best_supervisor(supervisor, agents, &providers, &policy, &exhausted, &may_plan))
        .flatten();
    let worker_preview =
        enabled.then(|| plan_gate::worker_preview(&org, supervisor, agents, &providers, &policy)).flatten().filter(|v| !v.is_null());
    Ok(Routing { policy, supervisor_route, worker_preview })
}

/// Forwards a planner's live output: terminal text, and `MESSAGE_STREAM_DELTA` previews of the
/// plan's markdown on `message`.
pub(super) fn forward_stream(state: Shared, session: String, message: Option<String>, mut rx: mpsc::Receiver<Stream>) -> JoinHandle<()> {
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
pub(super) async fn generate(state: &Shared, session: &str, input: PlanInput, message: Option<String>) -> StepResult<Option<Planned>> {
    // The last check before a model is asked.
    let routed = input.supervisor_route.as_ref().and_then(|r| r["agentId"].as_str()).filter(|a| !a.is_empty());
    let leads: Vec<&str> = std::iter::once(input.supervisor_id.as_str()).chain(routed).collect();
    let org = plan_gate::may_go_on(state, session, &leads, &input.agents, message.as_deref()).await?;
    let notes = planner::member_notes(state, &input.agents).await;
    let mut budget = Budget::new(Limits::from_json(&input.policy["planningTimeoutSeconds"]), input.assessment.level);
    let meter = super::usage::PlanMeter::new(state, session);
    // `setAgentThinkingLevel` before planning (ops-directives.ts, ops-approval.ts): the planner
    // the route picked, else the supervisor, with the route's model.
    let route = input.supervisor_route.as_ref();
    let planner = route.and_then(|r| r["agentId"].as_str()).filter(|a| !a.is_empty()).unwrap_or(&input.supervisor_id);
    meter.thinking(planner, input.assessment.level.as_str(), route.and_then(|r| r["modelId"].as_str()));
    budget.meter = Some(meter.clone());
    let total = budget.total();
    let (planner_id, mut cancel) = state.orchestrator.start_planner(session);
    let (tx, rx) = mpsc::channel(256);
    let forwarder = forward_stream(state.clone(), session.to_string(), message.clone(), rx);
    let outcome = {
        let work = tokio::time::timeout(total, planner::build_draft(&input, &org, &notes, &mut budget, &tx));
        tokio::select! {
            result = work => Some(result),
            // A closed channel means the planner was replaced or stopped as well.
            _ = cancel.wait_for(|cancelled| *cancelled) => None,
        }
    };
    drop(tx);
    let _ = forwarder.await;
    // What the planner used is told before what became of its plan.
    meter.told().await;
    state.orchestrator.end_planner(session, planner_id);
    match outcome {
        None => Ok(None),
        Some(Ok(Ok(planned))) => Ok(Some(planned)),
        Some(Ok(Err(DraftError::Refused(reason)))) => {
            Err(plan_gate::stop(state, session, &input.supervisor_id, message.as_deref(), reason).await)
        }
        Some(Ok(Err(DraftError::Invalid(reason)))) if budget.started.elapsed() < total => {
            Err(plan_gate::close_placeholder(state, session, &input.supervisor_id, message.as_deref(), reason).await)
        }
        Some(_) => Ok(Some(total_limit_draft(&mut budget))),
    }
}

/// `closeCancelledPlanner`.
pub(super) async fn close_cancelled(state: &Shared, message: Option<String>) {
    let Some(id) = message.filter(|_| !state.orchestrator.shutting_down()) else { return };
    if let Ok(Some(m)) = super::late::closed(state, id, "规划已取消，未派发任务。").await {
        emit(state, "MESSAGE_UPDATED", "message", streaming(&m, false));
    }
}

pub(super) fn thinking_reason(a: &Assessment) -> String {
    format!("{} ({}/100) · {}", a.label(), a.score, a.reasons.join("；"))
}

/// The fields of a plan payload after `planningInfo` (`PlanPayload` key order).
pub(super) fn put_plan_tail(p: &mut Map<String, Value>, planned: &Planned) {
    p.insert("planningInfo".into(), planned.info.clone());
    if let Some(stages) = &planned.draft.remaining_stages {
        p.insert("remainingStages".into(), json!(stages));
    }
}

pub(super) fn put_thinking(p: &mut Map<String, Value>, a: &Assessment, routes: &Routing) {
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

pub(super) fn new_plan_id() -> String {
    format!("plan_{}", util::uuid_prefix(8))
}

pub(super) fn has_active_threads(conn: &Connection, session: &str) -> Result<bool, ApiError> {
    Ok(repo::list_threads(conn, session)?.iter().any(|t| ACTIVE_THREAD_STATUSES.contains(&t["status"].as_str().unwrap_or_default())))
}

/// `handleUserMessage` after the user message is stored: plans the directive and reports a
/// failure as an `ERROR` event, that of a scheduled turn also on its run row.
pub fn spawn_directive(state: Shared, session: String, request: UserRequest, attachments: Vec<Value>, message_id: String) {
    let asked = super::stopping::Asked::now(&state, &session);
    let planning = request.scheduled.then(|| scheduled_turn::Planning::new(&state, &message_id));
    tokio::spawn(async move {
        let work = super::chat::orchestrate(&state, &session, request, attachments, &message_id);
        if let Err(message) = super::stopping::on_behalf(asked, work).await {
            state.hub.broadcast(&json!({"type": "ERROR", "message": message, "sessionId": session}));
            if planning.is_some() {
                scheduled_turn::failed(&state, &message_id, &message).await;
            }
        }
        drop(planning);
    });
}

pub(super) struct Proposal {
    pub(super) session_id: String,
    pub(super) supervisor: String,
    pub(super) supervisor_name: String,
    pub(super) planned: Planned,
    pub(super) origin_message_id: String,
    pub(super) original_goal: String,
    pub(super) attachment_ids: Vec<Value>,
    pub(super) disable_prerequisites: bool,
    pub(super) assessment: Assessment,
    pub(super) routes: Routing,
    pub(super) existing_message_id: Option<String>,
    /// `/plan`: wait for approval even when the session does not require it.
    pub(super) require_approval: bool,
    pub(super) attachments: Vec<Value>,
    pub(super) skill_name: Option<String>,
    pub(super) prerequisite_names: Vec<String>,
}

/// What became of a proposed plan: its message and the session, or what the session has of a plan the user
/// had stopped by then.
pub(super) enum Stored {
    /// `told`: why a plan that was to begin by itself is a card, unless the user asked for cards. `awaiting`: it is one.
    InTime {
        message: Value,
        session: Option<Value>,
        told: Option<Value>,
        awaiting: bool,
    },
    AfterStop(super::late::Put, Option<Value>),
}

pub(super) async fn tell_after_stop(state: &Shared, done: &super::late::Put, session: Option<Value>, supervisor: &str) {
    super::late::tell_messages(state, done);
    if let Some(session) = session {
        emit(state, "SESSION_UPDATED", "session", session);
    }
    agents_updated(state, supervisor).await;
}

/// `proposeExecutionPlan` with `persistPlanMessage`; a plan that needs no approval is recorded as
/// approved with its run and dispatched at once.
pub(super) async fn propose(state: &Shared, p: Proposal) -> StepResult<()> {
    let draft = &p.planned.draft;
    let tasks = if draft.proposed_tasks.is_empty() && !p.planned.diagnostics.is_empty() {
        Vec::new()
    } else {
        graph::validate(&draft.proposed_tasks, GraphOptions { strict: draft.graph_version == Some(1), full_plan: false })?
    };
    let (sid0, origin) = (p.session_id.clone(), p.origin_message_id.clone());
    let (current, scheduled) = state
        .db
        .call(move |conn| Ok((repo::get_session(conn, &sid0)?, scheduled_turn::is_scheduled(conn, &origin)?)))
        .await
        .map_err(msg)?;
    let awaiting = current.as_ref().is_none_or(|s| s["requirePlanApproval"] != false)
        || p.require_approval
        // Said by the stored message itself, whoever called.
        || scheduled
        || tasks.is_empty();
    // One that would start by itself with a task positions keep everybody from waits for its user instead.
    let barred = match (&current, awaiting) {
        (Some(_), false) => barred_now(state, &p.supervisor, &tasks, p.assessment.level).await,
        _ => None,
    };
    let (approval, hold) = match (&current, awaiting || barred.is_some()) {
        (Some(session), false) => {
            let workspace = session["workspacePath"].as_str().unwrap_or_default();
            let started = match crate::git_version::need(&state.data_dir).await {
                Ok(()) => crate::local::work::approve_now(state, workspace).await,
                Err(why) => Err(why),
            };
            match started {
                Ok((hold, facts)) => {
                    tell_set_aside(state, &p.session_id, hold.as_ref().and_then(crate::local::work::Hold::set_aside)).await;
                    (Some(facts), hold)
                }
                // A project or a git that cannot start now: the plan is kept as a card to approve later.
                Err(message) => {
                    tell_stopped_removal(state, &p.session_id, workspace, &message).await;
                    state.hub.broadcast(&json!({"type": "ERROR", "message": message, "sessionId": p.session_id}));
                    (None, None)
                }
            }
        }
        _ => (None, None),
    };
    let awaiting = approval.is_none();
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
    if let Some(skill) = &p.skill_name {
        payload.insert("skillName".into(), json!(skill));
    }
    if !p.prerequisite_names.is_empty() {
        payload.insert("prerequisiteSkills".into(), json!(p.prerequisite_names));
    }
    payload.insert("planMarkdown".into(), json!(draft.plan_markdown));
    payload.insert("proposedTasks".into(), json!(tasks));
    payload.insert("revisionCount".into(), json!(0));
    payload.insert("feedbackHistory".into(), json!([]));
    put_thinking(&mut payload, &p.assessment, &p.routes);
    let folder = current.as_ref().map(|s| str_of(s, "workspacePath")).unwrap_or_default();
    payload.extend(crate::local::work::card_target(state, &folder).await);
    if !awaiting {
        payload.insert("runId".into(), json!(format!("run_{plan_id}")));
    }
    let plan = Value::Object(payload);
    let (st, level) = (state.clone(), p.assessment.level);
    let plan_for_dispatch = plan.clone();
    let kind = if awaiting { "PLAN_APPROVAL_CARD" } else { "SUPERVISOR_PLAN" };
    let (sid, sup, sup_name, origin, existing) =
        (p.session_id.clone(), p.supervisor.clone(), p.supervisor_name, p.origin_message_id, p.existing_message_id.clone());
    // `persistPlanMessage` records the plan's skill on the card message too.
    let skill_used = p.skill_name.clone().map(Some);
    // The plan was paid for: it waits for a database that is busy, and is kept beside one that stays so.
    let new_id = repo::new_message_id();
    let record = super::late::plan(&sid, (&sup, &sup_name), existing.as_deref(), &new_id, &plan, p.skill_name.as_deref());
    // One that starts by itself: nobody finds its record before it is registered.
    let turn = if awaiting { None } else { Some(super::take_back::alone(state, &format!("run_{plan_id}")).await) };
    #[cfg(test)]
    super::mention::test_hook::fire(state, &format!("plan_stored:{sid}")).await;
    let stored = super::late::store(state, record, move |tx, record| {
        if super::late::after_a_stop(tx, record)? {
            let done = super::late::put(tx, record)?;
            return Ok(Stored::AfterStop(done, repo::get_session(tx, &sid)?));
        }
        if repo::get_session(tx, &sid)?.is_none() {
            return Err(ApiError::not_found(format!("Session not found: {sid}"), None));
        }
        let Some(session) = repo::get_session(tx, &sid)? else {
            return Err(ApiError::not_found(format!("Session not found: {sid}"), None));
        };
        let from_origin = repo::get_message(tx, &origin)?;
        if !from_origin.is_some_and(|m| m["sessionId"] == sid.as_str() && m["type"] == "USER_TEXT") {
            return Err(ApiError::conflict("规划来源消息与当前会话不匹配", None));
        }
        // Asked before this waited, for the folder and for the database. Whoever wants to be asked by now is, with the
        // card they would have got then. It does not count the other way: a card stays one.
        let approval = approval.as_ref().filter(|_| session["requirePlanApproval"] == false);
        // Nor does a run begin for somebody who leads no more: whoever leads now would review the plan of another.
        let another = planned_by::another(&st, tx, &session, &sup);
        let approval = approval.filter(|_| another.is_none());
        let (begins, held) = match approval.map(|approval| first_record(&st, tx, &session, &sup, &plan, approval, level)) {
            None => (None, None),
            Some(Ok(Ok(record))) => (Some(record), None),
            Some(Ok(Err(barred))) => (None, Some(barred)),
            Some(Err(why)) if supervise::is_refusal(&why) => (None, Some(why.message)),
            Some(Err(error)) => return Err(error),
        };
        // The plan was paid for: no run of it begins by itself now, the user can begin it later.
        let (kind, plan) = match &begins {
            None => ("PLAN_APPROVAL_CARD", to_approve(&plan)),
            Some(_) => (kind, plan.clone()),
        };
        let content = plan["planMarkdown"].as_str().unwrap_or_default().to_string();
        let message = match &existing {
            Some(id) => {
                let current = repo::get_message(tx, id)?;
                if !current.is_some_and(|m| {
                    m["sessionId"] == sid.as_str() && m["senderId"] == sup.as_str() && m.get("planPayload").is_none_or(Value::is_null)
                }) {
                    return Err(ApiError::conflict("规划占位消息与当前会话不匹配", None));
                }
                let patch = MessagePatch {
                    kind: Some(kind.into()),
                    content: Some(content),
                    skill_used: skill_used.clone(),
                    plan_payload: Some(plan.clone()),
                };
                store::update_message(tx, id, patch)?.ok_or_else(|| ApiError::conflict("保存方案失败", None))?
            }
            None => {
                let mut m = repo::message_value(store::text_message(&sid, (&sup, &sup_name), kind, &content));
                m["id"] = json!(new_id);
                repo::insert_message(tx, &m)?;
                let patch = MessagePatch { plan_payload: Some(plan.clone()), skill_used: skill_used.clone(), ..MessagePatch::default() };
                store::update_message(tx, m["id"].as_str().unwrap_or_default(), patch)?
                    .ok_or_else(|| ApiError::conflict("保存方案失败", None))?
            }
        };
        let session = match &begins {
            None => store::set_status(tx, &sid, "AWAITING_PLAN_APPROVAL", None)?,
            Some(record) => {
                super::runs::save_run(tx, plan["runId"].as_str().unwrap_or_default(), record)?;
                None
            }
        };
        let told = match held {
            _ if another.is_some() => Some(planned_by::tell(tx, &sid, &another.unwrap_or_default())?),
            Some(why) => {
                let text = format!("方案没有自动开始，留在方案卡上等你批准。{why}");
                Some(store::add_message(tx, &sid, ("system", "组织架构"), "SYSTEM_EVENT", &text)?)
            }
            None => None,
        };
        Ok(Stored::InTime { message, session, told, awaiting: begins.is_none() })
    });
    let (message, session, held, awaiting) = match stored.await.map_err(msg)? {
        Stored::InTime { message, session, told, awaiting } => (message, session, told, awaiting),
        // No run begins, whatever the session says about approvals.
        Stored::AfterStop(done, session) => {
            tell_after_stop(state, &done, session, &p.supervisor).await;
            return Ok(());
        }
    };
    if p.existing_message_id.is_some() {
        emit(state, "MESSAGE_UPDATED", "message", streaming(&message, false));
    } else {
        emit(state, "MESSAGE_ADDED", "message", message);
    }
    // It waits for another reason than positions, and for more than an approval.
    let barred = barred.filter(|_| held.is_none());
    if let Some(why) = held {
        emit(state, "MESSAGE_ADDED", "message", why);
    }
    if !awaiting {
        // Only a plan that can run and needs no confirmation starts by itself.
        let opts = super::dispatch::DispatchOptions {
            run_id: format!("run_{plan_id}"),
            attachments: p.attachments,
            level: Some(p.assessment.level),
            allow_auto_publish: true,
            hold,
            turn: turn.clone(),
            caller: super::stopping::Caller::Background,
            ..Default::default()
        };
        let tasks = plan_for_dispatch["proposedTasks"].as_array().cloned().unwrap_or_default();
        let run_id = opts.run_id.clone();
        return match super::dispatch::dispatch(state, &p.session_id, &tasks, &p.original_goal, opts).await {
            Err(why) if why != super::stopping::NOT_STARTED => {
                Err(super::dispatch::left_unstarted(state, &p.session_id, &run_id, &why).await)
            }
            done => done,
        };
    }
    state
        .orchestrator
        .set_overlay(&p.supervisor, Some(Overlay { status: "AWAITING_PLAN_APPROVAL", progress: 25, title: Some("等待方案确认".into()) }));
    if let Some(session) = session {
        emit(state, "SESSION_UPDATED", "session", session);
    }
    if let Some(why) = barred {
        // Stays in the session, unlike an event: without it nobody could tell later why the plan did not start.
        let told = format!("方案没有自动开始，改成了等你批准。{why}");
        let sid = p.session_id.clone();
        match state.db.call(move |conn| store::add_message(conn, &sid, ("system", "派工"), "SYSTEM_EVENT", &told)).await {
            Ok(message) => emit(state, "MESSAGE_ADDED", "message", message),
            Err(e) => logging::error("DISPATCH", "没能写下方案没有自动开始的原因", json!({"error": e.message})),
        }
    }
    agents_updated(state, &p.supervisor).await;
    Ok(())
}

/// The first record of a run that begins without an approval; its tasks go to whom the dispatcher picks. Or why it does
/// not: positions keep everybody from one of them (`barred_now`, which was asked before the wait for the folder).
fn first_record(
    state: &Shared,
    conn: &Connection,
    session: &Value,
    supervisor: &str,
    plan: &Value,
    approval: &Map<String, Value>,
    level: Level,
) -> Result<Result<Value, String>, ApiError> {
    let run_id = plan["runId"].as_str().unwrap_or_default();
    if run_id.is_empty() || super::runs::get_run(conn, run_id)?.is_some() {
        return Err(ApiError::conflict("方案运行标识缺失或已占用", None));
    }
    let nobody = Map::new();
    let mut record = super::approve::run_record(session, supervisor, plan, &nobody, approval.clone(), store::read_policy(conn)?);
    let tasks = plan["proposedTasks"].as_array().map_or(&[][..], Vec::as_slice);
    let ways: Vec<(String, Way)> = tasks.iter().filter_map(|t| t["id"].as_str()).map(|id| (id.to_string(), Way::Auto)).collect();
    let positions = Positions::now(conn, &ways);
    let crew = Crew::read(state, conn, supervisor, Some(&record["policy"]), Some(level), positions)?;
    let (routes, limits) = (crew.routes(tasks, &nobody), crew.limits(tasks, &nobody));
    let leads = session["supervisorAgentId"].as_str().unwrap_or("claude");
    let (facts, routes) = start_facts(state, conn, &ways, Needed { supervisor: leads, locked: &nobody, tasks, routes })?;
    if !limits.is_empty() {
        return Ok(Err(limits.message(tasks)));
    }
    for (key, value) in facts {
        record[key] = value;
    }
    record["routes"] = routes;
    record["thinking"] = json!(level.as_str());
    Ok(Ok(record))
}

/// A plan that was to begin by itself, as a card that waits for the user.
fn to_approve(plan: &Value) -> Value {
    let mut plan = plan.clone();
    plan["status"] = json!("PENDING");
    if let Some(plan) = plan.as_object_mut() {
        plan.shift_remove("runId");
    }
    plan
}

/// Why a plan of `tasks` cannot start by itself: what positions keep it from. When that cannot be asked, `first_record`
/// asks again and lets no run begin.
async fn barred_now(state: &Shared, supervisor: &str, tasks: &[Value], level: Level) -> Option<String> {
    let (st, sup, tasks) = (state.clone(), supervisor.to_string(), tasks.to_vec());
    let ask = move |conn: &mut Connection| {
        let ways: Vec<(String, Way)> = tasks.iter().map(|t| (str_of(t, "id"), Way::Auto)).collect();
        let positions = Positions::now(conn, &ways);
        if !positions.in_force() {
            return Ok(None);
        }
        let limits = Crew::read(&st, conn, &sup, None, Some(level), positions)?.limits(&tasks, &Map::new());
        Ok((!limits.is_empty()).then(|| limits.message(&tasks)))
    };
    state.db.call(ask).await.unwrap_or_else(|e| {
        logging::error("DISPATCH", "没能核对职位限制", json!({"error": e.message}));
        None
    })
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
                    m["type"] == "USER_TEXT" && !is_exact_plan_approval(content) && !is_revision_note(content)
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

#[cfg(test)]
pub(crate) async fn propose_for_test(state: &Shared, session_id: &str, origin_message_id: &str, tasks: Vec<Value>) -> StepResult<()> {
    propose_by_for_test(state, session_id, origin_message_id, tasks, "claude").await
}

/// [`propose_for_test`], with the plan of `supervisor`.
#[cfg(test)]
pub(crate) async fn propose_by_for_test(
    state: &Shared,
    session_id: &str,
    origin_message_id: &str,
    tasks: Vec<Value>,
    supervisor: &str,
) -> StepResult<()> {
    propose(
        state,
        Proposal {
            session_id: session_id.into(),
            supervisor: supervisor.into(),
            supervisor_name: "主控".into(),
            planned: Planned {
                draft: super::plan_json::Draft {
                    plan_markdown: "免批准自动开始测试方案".into(),
                    proposed_tasks: tasks,
                    remaining_stages: None,
                    graph_version: None,
                },
                info: json!({}),
                diagnostics: vec![],
            },
            origin_message_id: origin_message_id.into(),
            original_goal: "改说明".into(),
            attachment_ids: vec![],
            disable_prerequisites: true,
            assessment: Assessment { level: Level::Low, mode: "auto".into(), score: 10, reasons: vec![] },
            routes: Routing { policy: json!({}), supervisor_route: None, worker_preview: None },
            existing_message_id: None,
            require_approval: false,
            attachments: vec![],
            skill_name: None,
            prerequisite_names: vec![],
        },
    )
    .await
}
