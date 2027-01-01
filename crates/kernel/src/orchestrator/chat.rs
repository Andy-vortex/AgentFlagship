//! A chat message to the supervisor (`orchestrateUserDirective` of ops-directives.ts): `/compact`,
//! a plan confirmation, an `@` mention dispatched straight to one member, a light question the
//! supervisor answers itself, or a request it plans. The proposal itself is in plans.rs.

use std::sync::LazyLock;

use regex::Regex;
use serde_json::{Value, json};

use super::complexity::{self, Level};
use super::intent::{self, Directive};
use super::memory::{self, BlockOptions};
use super::planner::PlanInput;
use super::plans::{
    Proposal, StepResult, UserRequest, agents_updated, api_planner, close_cancelled, context_blocks, display_name, emit, generate, msg,
    propose, routing_for, str_of, streaming, terminal,
};
use super::skill_use::{self, Role};
use super::{Overlay, store};
use crate::repo;
use crate::server::Shared;

/// Whether a message is the command that compacts the session's memory.
pub(crate) fn is_compact_command(text: &str) -> bool {
    COMPACT.is_match(text)
}

static COMPACT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^(?:/compact|/压缩记忆)(?:\s+([\s\S]+))?$").expect("compact pattern"));

/// `orchestrateUserDirective`.
pub(super) async fn orchestrate(
    state: &Shared,
    session_id: &str,
    request: UserRequest,
    attachments: Vec<Value>,
    message_id: &str,
) -> StepResult<()> {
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
    let compact = is_compact_command(&directive.clean_content) && !directive.plan_only;
    // Checked before it was posted (`schedule::gate`). A member renamed since then can still make the
    // sentence name one; it neither approves a plan nor sends anybody to work.
    if request.scheduled && (directive.confirm_plan || compact || directive.target_agent_id.is_some()) {
        return Err("定时任务不能替你确认方案，也不能点名成员直接派活".into());
    }
    if directive.confirm_plan {
        return confirm_plan(state, &session, request.shown.as_deref()).await;
    }
    if compact {
        return super::compact::directive(state, &session, &agents).await;
    }
    if directive.target_agent_id.is_some() {
        let files = intent::file_paths(&directive.clean_content);
        let assessment = assess(&directive, &attachments, files.len(), directive.explicit_skill_name.as_deref());
        return super::mention::dispatch(state, &session, &directive, &assessment, attachments, message_id).await;
    }
    let turn = Turn { message_id, scheduled: request.scheduled, unattended: request.scheduled && !request.started_by_user };
    plan_directive(state, &session, &supervisor, agents, directive, attachments, turn).await
}

/// The message a turn answers.
#[derive(Clone, Copy)]
struct Turn<'a> {
    message_id: &'a str,
    /// A scheduled task said it.
    scheduled: bool,
    /// And the user has not said yes to anything of it yet (`unattended.rs`).
    unattended: bool,
}

fn assess(directive: &Directive, attachments: &[Value], files: usize, skill: Option<&str>) -> complexity::Assessment {
    complexity::assess(&complexity::Input {
        text: &directive.clean_content,
        attachment_count: attachments.len(),
        attachment_total_bytes: attachments.iter().filter_map(|a| a["size"].as_i64()).sum(),
        target_files_count: files,
        skill_name: skill,
        mode: Some(&directive.thinking_mode),
    })
}

/// What typing an approval is answered with where the results go to the user's own folder.
const ON_THE_CARD: &str = "这个项目的成果会写回你的文件夹，打字不能批准。请在方案卡片上查看说明后点批准。";

/// The `confirmPlan` branch: the one pending card with tasks is approved. Not for a local folder: what
/// the approval lets happen to the user's files is told on the card, and only its button says which
/// version was read. For any other project the words count when they come with what that card showed (`shown`).
async fn confirm_plan(state: &Shared, session: &Value, shown: Option<&str>) -> StepResult<()> {
    let session_id = &str_of(session, "id");
    let sid = session_id.clone();
    let messages = state.db.call(move |conn| repo::list_messages(conn, &sid)).await.map_err(msg)?;
    let cards: Vec<&Value> = messages.iter().filter(|m| store::is_pending_card(m)).collect();
    let pending: Vec<&&Value> =
        cards.iter().filter(|c| c["planPayload"]["proposedTasks"].as_array().is_some_and(|t| !t.is_empty())).collect();
    if pending.is_empty() && !cards.is_empty() && cards.iter().all(|c| store::is_held_turn(c)) {
        return Err("这里没有方案，只有一句还没有开始的定时的话，请在那张卡片上点“现在开始”。".into());
    }
    if pending.is_empty() && !cards.is_empty() {
        return Err("方案受阻，请在卡片上点击“重新规划”。".into());
    }
    if pending.len() > 1 {
        return Err("当前会话有多个待确认方案，请在对应的方案卡片上确认。".into());
    }
    let Some(card) = pending.first() else { return Err("当前会话没有待确认的方案。".into()) };
    if crate::local::work::needs_card(state, &str_of(session, "workspacePath")).await {
        let sid = session_id.clone();
        let added = state.db.call(move |conn| store::add_message(conn, &sid, ("system", "本地文件夹"), "SYSTEM_EVENT", ON_THE_CARD)).await;
        emit(state, "MESSAGE_ADDED", "message", added.map_err(msg)?);
        return Ok(());
    }
    let plan = &card["planPayload"];
    let request = json!({"planId": plan["planId"], "messageId": card["id"], "revisionCount": plan["revisionCount"], "shown": shown});
    super::approve::approve_as(state, session_id, &request, super::stopping::Caller::Background).await.map_err(|refused| refused.message)
}

async fn plan_directive(
    state: &Shared,
    session: &Value,
    supervisor: &str,
    agents: Vec<Value>,
    directive: Directive,
    attachments: Vec<Value>,
    turn: Turn<'_>,
) -> StepResult<()> {
    let session_id = str_of(session, "id");
    // Before the supervisor answers himself or plans (P1).
    super::plan_gate::may_begin(state, &session_id, supervisor, &agents).await?;
    crate::git_version::need(&state.data_dir).await?;
    let planning = super::planning::UnderWay::begin(state, &session_id);
    let done = answer_or_plan(state, session, supervisor, agents, directive, attachments, turn).await;
    planning.over().await;
    done
}

async fn answer_or_plan(
    state: &Shared,
    session: &Value,
    supervisor: &str,
    agents: Vec<Value>,
    directive: Directive,
    attachments: Vec<Value>,
    Turn { message_id, scheduled, unattended }: Turn<'_>,
) -> StepResult<()> {
    let session_id = str_of(session, "id");
    let workspace = str_of(session, "workspacePath");
    let files = intent::file_paths(&directive.clean_content);
    let skills = skill_use::member_skills(state, &workspace, supervisor, None).await;
    let explicit = directive.explicit_skill_name.as_deref();
    let matched = skill_use::match_skill(&skills, &directive.clean_content, explicit);
    if let Some(name) = explicit.filter(|_| matched.is_none()) {
        return Err(skill_use::why_not(state, &workspace, supervisor, name).await);
    }
    skill_use::record_use(state, &session_id, &workspace, matched.as_slice()).await;
    let assessment = assess(&directive, &attachments, files.len(), matched.as_ref().map(|k| k.name.as_str()).or(explicit));
    let session_memory = memory::session_block(
        state,
        &session_id,
        memory::Role::Supervisor,
        BlockOptions { exclude_message_id: Some(message_id), query: Some(&directive.clean_content), ..Default::default() },
    )
    .await;
    let said_by = super::scheduled_turn::said_by(state, Some(message_id)).await?;
    let status_inquiry = intent::is_status_inquiry(&directive.clean_content);
    let light = assessment.level == Level::Low
        && attachments.is_empty()
        && explicit.is_none()
        && matched.is_none()
        && files.is_empty()
        && !intent::should_split_verification(&directive.clean_content, attachments.len(), files.len());
    let name = display_name(&agents, supervisor);
    // From here on the project is read by the supervisor.
    let (reading, _kept) = super::plans::planning_folder(state, &session_id, &workspace).await?;
    let mut placeholder = None;
    if !directive.plan_only && (light || (status_inquiry && attachments.is_empty())) {
        if unattended && super::unattended::must_wait(&agents, supervisor) {
            return super::unattended::hold(state, &session_id, (supervisor, &name), &directive.clean_content, message_id).await;
        }
        let sid = session_id.clone();
        let policy = state.db.call(|conn| store::read_policy(conn)).await.map_err(msg)?;
        let ask = super::direct::Ask {
            session_id: &sid,
            workspace: &reading,
            supervisor,
            agents: &agents,
            goal: &directive.clean_content,
            said_by: said_by.as_deref(),
            unattended,
            session_memory: &session_memory,
            status_inquiry,
            policy: &policy,
        };
        match super::direct::reply(state, ask).await? {
            super::direct::Outcome::Answered => return Ok(()),
            super::direct::Outcome::Plan(id) => placeholder = Some(id),
        }
    }
    let prerequisites: Vec<crate::skills::Skill> =
        if !directive.disable_prerequisites && (assessment.level != Level::Low || matched.is_some() || explicit.is_some()) {
            let id = matched.as_ref().map(|k| k.id.clone());
            let all = skill_use::prerequisites(&skills, Role::Supervisor);
            skill_use::record_use(state, &session_id, &workspace, &all).await;
            all.into_iter().filter(|p| Some(&p.id) != id.as_ref()).collect()
        } else {
            Vec::new()
        };

    let chosen = skill_use::keys(matched.iter().chain(&prerequisites));
    let routes = routing_for(state, &session_id, supervisor, &agents, assessment.level, placeholder.as_deref(), &chosen).await?;
    let sid = session_id.clone();
    let planning = match state.db.call(move |conn| store::set_status(conn, &sid, "PLANNING", Some(10.0))).await {
        Ok(session) => session,
        Err(error) => {
            return Err(super::plan_gate::close_placeholder(state, &session_id, supervisor, placeholder.as_deref(), msg(error)).await);
        }
    };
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
    let memories = match state.db.call(move |conn| repo::list_memories(conn, Some(&ws))).await {
        Ok(memories) => memories,
        Err(error) => {
            return Err(super::plan_gate::close_placeholder(state, &session_id, supervisor, placeholder.as_deref(), msg(error)).await);
        }
    };
    let live = !(assessment.level == Level::Low && attachments.is_empty() && matched.is_none());
    if placeholder.is_none() && live {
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
    let api = match api_planner(state, routes.supervisor_route.as_ref(), &agents, supervisor).await {
        Ok(api) => api,
        Err(reason) => {
            return Err(super::plan_gate::close_placeholder(state, &session_id, supervisor, placeholder.as_deref(), reason).await);
        }
    };
    let (project_blueprint, repo_map) = context_blocks(state, &reading, !live).await;
    let skill_name = matched.as_ref().map(|k| k.name.clone());
    let prerequisite_names = prerequisites.iter().map(|p| p.name.clone()).collect();
    let input = PlanInput {
        api,
        project_blueprint,
        repo_map,
        workspace: reading,
        supervisor_id: supervisor.to_string(),
        goal: directive.clean_content.clone(),
        said_by,
        attachments: attachments.clone(),
        memories,
        agents,
        feedback: Vec::new(),
        assessment: assessment.clone(),
        supervisor_route: routes.supervisor_route.clone(),
        worker_preview: routes.worker_preview.clone(),
        policy: routes.policy.clone(),
        skill: matched,
        prerequisites,
        session_memory,
    };
    let Some(planned) = generate(state, &session_id, input, placeholder.clone()).await? else {
        // Nobody reads the session of a task as it runs: its run says so too, before the session does.
        // The next start notes a turn that the end of the kernel cut off.
        if scheduled && !state.orchestrator.shutting_down() {
            super::scheduled_turn::failed(state, message_id, "规划已取消").await;
        }
        close_cancelled(state, placeholder).await;
        return Ok(());
    };
    if live {
        terminal(state, &session_id, "\r\n\x1b[32m[主控流式输出完成]\x1b[0m\r\n", false);
    }
    // Planning is done reading the internal copy; release the read lock before `propose` may auto-approve and sync.
    drop(_kept);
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
        require_approval: directive.plan_only || scheduled,
        attachments,
        skill_name,
        prerequisite_names,
    };
    propose(state, proposal).await
}
