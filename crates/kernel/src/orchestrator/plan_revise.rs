//! Revising and cancelling a pending plan (`revisePlan`, `cancelPlan` of ops-approval.ts). Each
//! transition's database step runs in one transaction.

use serde_json::{Map, Value, json};

use super::Overlay;
use super::complexity::{self, Level};
use super::intent;
use super::late::STORED_LATER;
use super::planned_by;
use super::planner::PlanInput;
use super::plans::{
    StepResult, Stored, agents_updated, close_cancelled, display_name, emit, generate, has_active_threads, msg, new_plan_id, plan_origin,
    put_plan_tail, put_thinking, routing_for, str_of, streaming, tell_after_stop, terminal,
};
use super::scheduled_turn;
use super::skill_use::Role;
use super::store::{self, MessagePatch};
use crate::error::{ApiError, ApiResult};
use crate::repo;
use crate::server::Shared;

/// A revise or cancel request (`PlanReviseRequest`, `PlanCancelRequest`).
pub struct CardRequest {
    pub plan_id: String,
    pub message_id: Option<String>,
    pub text: Option<String>,
}

/// `revisePlan`: marks the card as revised, records the feedback and plans again. 409 when positions do
/// not let the session plan, and the card stays; any other failure is 404, as in the TypeScript kernel. A
/// plan that is kept and comes later is one too, with a code of its own: it must not be asked for again.
pub async fn revise(state: &Shared, session_id: &str, req: CardRequest) -> ApiResult<()> {
    super::plan_gate::may_revise(state, session_id).await?;
    crate::git_version::need(&state.data_dir).await.map_err(|why| ApiError::not_found(why, None))?;
    let planning = super::planning::UnderWay::begin(state, session_id);
    let done = plan_again(state, session_id, req).await;
    planning.over().await;
    done.map_err(|failed| match failed {
        Failed::Said(message) => ApiError::not_found(message, None),
        Failed::Kept(message) => ApiError::not_found(message, Some(STORED_LATER)),
    })
}

enum Failed {
    Said(String),
    Kept(String),
}

impl From<String> for Failed {
    fn from(message: String) -> Failed {
        Failed::Said(message)
    }
}

async fn plan_again(state: &Shared, session_id: &str, req: CardRequest) -> Result<(), Failed> {
    let raw_feedback = req.text.clone().unwrap_or_default();
    let feedback = raw_feedback.trim().to_string();
    // Before the card changes: a project that cannot be read now leaves it as it is.
    let sid = session_id.to_string();
    let session = state.db.call(move |conn| repo::get_session(conn, &sid)).await.map_err(msg)?;
    let (reading, _kept) = match session.as_ref().and_then(|s| s["workspacePath"].as_str()) {
        Some(workspace) => super::plans::planning_folder(state, session_id, workspace).await.map(|(folder, kept)| (folder, Some(kept)))?,
        None => (String::new(), None),
    };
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
            if store::is_held_turn(&card) {
                return Err(ApiError::conflict("这不是方案，是一句还没有开始的话，不能修订。", None));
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
            let note = store::add_message(&tx, &sid, ("user", "指挥官"), "USER_TEXT", &super::intent::revision_note(&feedback))?;
            if let Some(origin) = &origin {
                scheduled_turn::open(&tx, origin)?;
            }
            let planning = store::set_status(&tx, &sid, "PLANNING", None)?;
            tx.commit()?;
            Ok((session, card, goal, attachments, origin, history, previous, note, planning))
        })
        .await
        .map_err(msg)?;
    let (session, card, goal, attachments, origin, history, previous, note, planning) = prepared;
    // Until the revised plan is there (or this breaks off), nobody is sent to work for a scheduled turn.
    let _planning = origin.as_deref().map(|id| scheduled_turn::Planning::new(state, id));
    let note_id = note["id"].as_str().map(str::to_string);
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
    let skills = super::skill_use::member_skills(state, &workspace, &supervisor, None).await;
    let matched = super::skill_use::match_skill(&skills, &text, old_plan["skillName"].as_str());
    super::skill_use::record_use(state, session_id, &workspace, matched.as_slice()).await;
    let assessment = complexity::assess(&complexity::Input {
        text: &text,
        attachment_count: attachments.len(),
        attachment_total_bytes: attachments.iter().filter_map(|a| a["size"].as_i64()).sum(),
        target_files_count: intent::file_paths(&text).len(),
        skill_name: matched.as_ref().map(|k| k.name.as_str()).or(old_plan["skillName"].as_str()),
        mode: Some(old_plan["thinkingMode"].as_str().unwrap_or("auto")),
    });
    let prerequisites = if old_plan["disablePrerequisites"] != true
        && (assessment.level != Level::Low || matched.is_some() || old_plan["skillName"].as_str().is_some())
    {
        let id = matched.as_ref().map(|k| k.id.clone());
        let all = super::skill_use::prerequisites(&skills, Role::Supervisor);
        super::skill_use::record_use(state, session_id, &workspace, &all).await;
        all.into_iter().filter(|p| Some(&p.id) != id.as_ref()).collect()
    } else {
        Vec::new()
    };
    let chosen = super::skill_use::keys(matched.iter().chain(&prerequisites));
    let routes = routing_for(state, session_id, &supervisor, &agents, assessment.level, None, &chosen).await?;
    let session_memory = super::memory::session_block(
        state,
        session_id,
        super::memory::Role::Supervisor,
        super::memory::BlockOptions { exclude_message_id: note_id.as_deref(), query: Some(&text), ..Default::default() },
    )
    .await;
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
    let api = match super::plans::api_planner(state, routes.supervisor_route.as_ref(), &agents, &supervisor).await {
        Ok(api) => api,
        Err(reason) => {
            return Err(super::plan_gate::close_placeholder(state, session_id, &supervisor, Some(&placeholder_id), reason).await.into());
        }
    };
    // A revision always carries feedback, so it is never the local template.
    let (project_blueprint, repo_map) = super::plans::context_blocks(state, &reading, false).await;
    let said_by = match scheduled_turn::said_by(state, origin.as_deref()).await {
        Ok(said_by) => said_by,
        Err(reason) => {
            return Err(super::plan_gate::close_placeholder(state, session_id, &supervisor, Some(&placeholder_id), reason).await.into());
        }
    };
    let input = PlanInput {
        api,
        project_blueprint,
        repo_map,
        workspace: reading,
        supervisor_id: supervisor.clone(),
        goal: goal.clone(),
        said_by,
        attachments: attachments.clone(),
        memories,
        agents,
        feedback: feedback_list,
        assessment: assessment.clone(),
        supervisor_route: routes.supervisor_route.clone(),
        worker_preview: routes.worker_preview.clone(),
        policy: routes.policy.clone(),
        prerequisites: prerequisites.clone(),
        skill: matched.clone(),
        session_memory,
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
    let skill = super::skill_use::named_again(state, matched.as_ref(), old_plan["skillName"].as_str()).await;
    if let Some(skill) = &skill {
        payload.insert("skillName".into(), json!(skill));
    }
    if !prerequisites.is_empty() {
        payload.insert("prerequisiteSkills".into(), json!(prerequisites.iter().map(|p| p.name.clone()).collect::<Vec<_>>()));
    }
    payload.insert("planMarkdown".into(), json!(planned.draft.plan_markdown));
    payload.insert("proposedTasks".into(), json!(planned.draft.proposed_tasks));
    payload.insert("revisionCount".into(), json!(revision));
    payload.insert("feedbackHistory".into(), json!(history));
    put_thinking(&mut payload, &assessment, &routes);
    payload.extend(crate::local::work::card_target(state, &workspace).await);
    let sid = session_id.to_string();
    let content = planned.draft.plan_markdown.clone();
    let (st, sup) = (state.clone(), supervisor.clone());
    // The plan was paid for: it waits for a database that is busy, and is kept beside one that stays so.
    let plan = Value::Object(payload.clone());
    let record = super::late::plan(&sid, (&supervisor, &name), Some(&placeholder_id), &placeholder_id, &plan, skill.as_deref());
    #[cfg(test)]
    super::mention::test_hook::fire(state, &format!("revised:{session_id}")).await;
    let stored = super::late::store(state, record, move |tx, record| {
        if super::late::after_a_stop(tx, record)? {
            let done = super::late::put(tx, record)?;
            return Ok(Stored::AfterStop(done, repo::get_session(tx, &sid)?));
        }
        let patch = MessagePatch {
            kind: Some("PLAN_APPROVAL_CARD".into()),
            content: Some(content.clone()),
            skill_used: skill.clone().map(Some),
            plan_payload: Some(Value::Object(payload.clone())),
        };
        let card = store::update_message(tx, &placeholder_id, patch)?;
        let session = store::set_status(tx, &sid, "AWAITING_PLAN_APPROVAL", None)?;
        // Somebody else may lead by now: the revised plan would be refused as the one before it was.
        let another = repo::get_session(tx, &sid)?.and_then(|now| planned_by::another(&st, tx, &now, &sup));
        let told = another.map(|why| planned_by::tell(tx, &sid, &why)).transpose()?;
        Ok(Stored::InTime { message: card.unwrap_or_default(), session, told, awaiting: true })
    });
    let (card, session, told) =
        match stored.await.map_err(|e| if e.code == Some(STORED_LATER) { Failed::Kept(e.message) } else { Failed::Said(e.message) })? {
            Stored::InTime { message, session, told, .. } => (message, session, told),
            Stored::AfterStop(done, session) => {
                tell_after_stop(state, &done, session, &supervisor).await;
                return Ok(());
            }
        };
    if card.is_object() {
        emit(state, "MESSAGE_UPDATED", "message", streaming(&card, false));
    }
    if let Some(told) = told {
        emit(state, "MESSAGE_ADDED", "message", told);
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
    let (st, sid) = (state.clone(), session_id.to_string());
    let done = state
        .db
        .call(move |conn| {
            let tx = conn.transaction()?;
            let session = repo::get_session(&tx, &sid)?.ok_or_else(|| ApiError::not_found(format!("Session not found: {sid}"), None))?;
            let card = store::plan_card(&tx, &sid, &req.plan_id, req.message_id.as_deref())?;
            match card["planPayload"]["status"].as_str() {
                Some("CANCELLED") => return Ok(None),
                Some("PENDING") => {}
                _ if store::is_held_turn(&card) => return Err(ApiError::conflict("这句话已经开始了，不能再收起。", None)),
                _ => return Err(ApiError::conflict("只能取消待确认的方案。", None)),
            }
            // Whoever this card or another of them waits for: not always the one who leads the session now.
            let mut named = super::unattended::named(&tx, Some(&sid))?;
            let mut plan = card["planPayload"].clone();
            plan["status"] = json!("CANCELLED");
            let patch = MessagePatch { plan_payload: Some(plan), ..MessagePatch::default() };
            let updated = store::update_message(&tx, card["id"].as_str().unwrap_or_default(), patch)?;
            let reason = req.text.as_deref().map(str::trim).filter(|r| !r.is_empty());
            let (gone, because) = if store::is_held_turn(&card) {
                ("这句定时的话没有开始，你收起了它。", "这句定时的话没有开始，你收起了它：")
            } else {
                ("执行方案已取消。", "方案已取消：")
            };
            let text = reason.map_or_else(|| gone.to_string(), |r| format!("{because}{r}"));
            let note = store::add_message(&tx, &sid, ("system", "系统"), "SYSTEM_EVENT", &text)?;
            // What is left waits for the user too, and may be the other of the two.
            let waited = [store::AWAITING_PLAN, store::AWAITING_START].iter().any(|s| session["planStatus"] == *s);
            let left = store::session_waits_for(&tx, &sid)?;
            let rests = waited && !has_active_threads(&tx, &sid)?;
            let idle = rests && left.is_none();
            // With active threads the TypeScript kernel recomputes the session's completion; the
            // Rust kernel does not run threads yet and leaves the session as it is.
            let reset = match left {
                None if idle => store::set_status(&tx, &sid, "IDLE", Some(0.0))?,
                Some(left) if rests && session["planStatus"] != left => store::set_status(&tx, &sid, left, None)?,
                _ => None,
            };
            // A plan was what the supervisor waited with, and no other one is left.
            let free = rests && !store::is_held_turn(&card) && left != Some(store::AWAITING_PLAN);
            tx.commit()?;
            // Nothing from here on may fail: the page is still to be told what is stored.
            let supervisor = str_of(&session, "supervisorAgentId");
            if free {
                st.orchestrator.set_overlay(&supervisor, None);
                named.push(supervisor.clone());
            }
            super::unattended::stand(&st, conn, &named);
            Ok(Some((supervisor, updated, note, reset)))
        })
        .await
        .map_err(msg)?;
    let Some((supervisor, updated, note, reset)) = done else { return Ok(()) };
    if let Some(m) = updated {
        emit(state, "MESSAGE_UPDATED", "message", m);
    }
    emit(state, "MESSAGE_ADDED", "message", note);
    if let Some(s) = reset {
        emit(state, "SESSION_UPDATED", "session", s);
    }
    agents_updated(state, &supervisor).await;
    Ok(())
}
