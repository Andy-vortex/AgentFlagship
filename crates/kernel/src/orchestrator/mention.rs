//! `@member` direct dispatch (the first branch of `orchestrateUserDirective`): the named member
//! gets the message as one task, with the prerequisite skills, a named skill, its session memory
//! and the attachments, and no supervisor planning.

use serde_json::{Map, Value, json};

use super::complexity::{Assessment, Level};
use super::given;
use super::intent::{self, Directive};
use super::memory::{self, BlockOptions};
use super::plans::{StepResult, agents_updated, emit, msg};
use super::skill_use::{self, Role};
use super::store;
use super::text::{js_head, js_len};
use crate::org::effective::Way;
use crate::org::unreadable;
use crate::server::Shared;
use crate::{logging, repo};

/// `formatAttachmentsForCli`.
pub fn attachments_for_cli(attachments: &[Value]) -> String {
    if attachments.is_empty() {
        return String::new();
    }
    let mut lines = vec!["[多模态本地附件（请直接读取本机绝对路径）]".to_string()];
    for a in attachments {
        let kb = memory::to_fixed_1(a["size"].as_f64().unwrap_or(0.0) / 1024.0);
        let s = |k: &str| a[k].as_str().unwrap_or_default().to_string();
        lines.push(format!("- {} ({}, {kb} KB): {}", s("originalName"), s("kind"), s("localPath")));
        if let Some(preview) = a["previewText"].as_str().filter(|p| !p.is_empty()) {
            let mut snippet = String::new();
            let mut in_break = false;
            for ch in js_head(preview, 400).chars() {
                if ch == '\n' {
                    if !in_break {
                        snippet.push(' ');
                    }
                    in_break = true;
                } else {
                    in_break = false;
                    snippet.push(ch);
                }
            }
            let more = if js_len(preview) > 400 { "…" } else { "" };
            lines.push(format!("  摘要: {snippet}{more}"));
        }
    }
    lines.join("\n")
}

pub async fn dispatch(
    state: &Shared,
    session: &Value,
    directive: &Directive,
    assessment: &Assessment,
    attachments: Vec<Value>,
    message_id: &str,
) -> StepResult<()> {
    let started = start(state, session, directive, assessment, attachments, message_id).await;
    if started.is_err() {
        put_back(state, session).await;
    }
    started
}

/// The mention was refused before a run of it was there (a skill that does not exist, a local folder that is not
/// imported yet): the session goes back to the state it had in `before`, unless a run of it works by now. Work that
/// went on in `before` and is over by now is no state to go back to.
async fn put_back(state: &Shared, before: &Value) {
    let (st, before) = (state.clone(), before.clone());
    let restored = state
        .db
        .call(move |conn| {
            let sid = before["id"].as_str().unwrap_or_default();
            let now = repo::get_session(conn, sid)?.unwrap_or(Value::Null);
            if now["planStatus"] != "EXECUTING" || super::finish::working(&st, conn, sid)?.is_some() {
                return Ok(None);
            }
            let was = before["planStatus"].as_str().unwrap_or("IDLE");
            let over = was == "EXECUTING" || was == "PLANNING" && !st.orchestrator.is_planning(sid);
            let (status, progress) =
                if over { super::planning::without_planning(&st, conn, sid)? } else { (was, before["progress"].as_f64()) };
            store::set_status(conn, sid, status, progress)
        })
        .await;
    match restored {
        Ok(Some(session)) => emit(state, "SESSION_UPDATED", "session", session),
        Ok(None) => (),
        Err(error) => logging::error("SESSION", "点名没有开始，对话的状态没能放回去", json!({"error": error.message})),
    }
}

/// Leaves the reason in the session, where it is found again after the page was loaded anew, and gives it back.
async fn tell(state: &Shared, session_id: &str, why: String) -> String {
    let (sid, text) = (session_id.to_string(), why.clone());
    match state.db.call(move |conn| store::add_message(conn, &sid, ("system", "组织架构"), "SYSTEM_EVENT", &text)).await {
        Ok(message) => emit(state, "MESSAGE_ADDED", "message", message),
        Err(error) => logging::error("SESSION", "点名没有开始，原因没能写进对话", json!({"error": error.message})),
    }
    why
}

async fn start(
    state: &Shared,
    session: &Value,
    directive: &Directive,
    assessment: &Assessment,
    attachments: Vec<Value>,
    message_id: &str,
) -> StepResult<()> {
    let target = directive.target_agent_id.clone().unwrap_or_default();
    let session_id = session["id"].as_str().unwrap_or_default().to_string();
    let workspace = session["workspacePath"].as_str().unwrap_or_default().to_string();
    let supervisor = session["supervisorAgentId"].as_str().unwrap_or_default().to_string();
    let title = js_head(&directive.clean_content, 60);
    let title = if title.is_empty() { "直通执行任务" } else { title };
    let files = intent::file_paths(&directive.clean_content);
    let task = |spec: &str| json!({"id": "direct", "agentId": target, "title": title, "executionSpec": spec, "targetFiles": files});
    let way = Way::Mention;
    crate::git_version::need(&state.data_dir).await?;
    // Before anything of the session or of the member is touched.
    let (st, sup, member, asked) = (state.clone(), supervisor.clone(), target.clone(), task(&directive.clean_content));
    if let Err(refused) = state.db.call(move |conn| given::check(&st, conn, &sup, &member, &asked, way)).await {
        let unread = [unreadable::CODE, unreadable::NOT_READ_CODE].map(Some).contains(&refused.code);
        let why = match &directive.explicit_skill_name {
            // The skill it was asked for is not there either then, which has a sentence of its own.
            Some(name) if unread => skill_use::why_not(state, &workspace, &target, name).await,
            _ if refused.code.is_none() => return Err(refused.told_of("读取职位限制")),
            _ => refused.message,
        };
        return Err(tell(state, &session_id, why).await);
    }
    // `setAgentThinkingLevel` of the named member, which the list of members then shows.
    state.quotas.set_thinking_level(&target, assessment.level.as_str(), None);
    agents_updated(state, &supervisor).await;
    let sid = session_id.clone();
    if let Some(s) = state.db.call(move |conn| store::set_status(conn, &sid, "EXECUTING", Some(10.0))).await.map_err(msg)? {
        emit(state, "SESSION_UPDATED", "session", s);
    }
    let skills = skill_use::member_skills(state, &workspace, &target, None).await;
    let skill = match &directive.explicit_skill_name {
        Some(name) => match skill_use::match_skill(&skills, &directive.clean_content, Some(name)) {
            Some(skill) => Some(skill),
            None => return Err(skill_use::why_not(state, &workspace, &target, name).await),
        },
        None => None,
    };
    skill_use::record_use(state, &session_id, &workspace, skill.as_slice()).await;
    let prerequisites = if !directive.disable_prerequisites && (assessment.level != Level::Low || skill.is_some()) {
        let id = skill.as_ref().map(|k| k.id.clone());
        let all = skill_use::prerequisites(&skills, Role::Worker);
        skill_use::record_use(state, &session_id, &workspace, &all).await;
        all.into_iter().filter(|p| Some(&p.id) != id.as_ref()).collect()
    } else {
        Vec::new()
    };
    let memory = memory::session_block(
        state,
        &session_id,
        memory::Role::Worker,
        BlockOptions {
            exclude_message_id: Some(message_id),
            query: Some(&directive.clean_content),
            target_agent_id: Some(&target),
            ..Default::default()
        },
    )
    .await;
    let spec = [
        skill_use::worker_prerequisite_hint(&prerequisites),
        skill_use::matched_section(skill.as_ref()),
        memory,
        directive.clean_content.clone(),
        attachments_for_cli(&attachments),
    ]
    .into_iter()
    .filter(|p| !p.is_empty())
    .collect::<Vec<_>>()
    .join("\n\n");
    let task = task(&spec);
    let mut locked = Map::new();
    locked.insert("direct".into(), json!(target));
    let opts = super::dispatch::DispatchOptions {
        run_id: format!("run_{}", crate::util::uuid_prefix(36)),
        attachments,
        locked,
        allow_auto_publish: false,
        level: Some(assessment.level),
        disable_prerequisites: directive.disable_prerequisites,
        way: Some(way),
        caller: super::stopping::Caller::Background,
        ..Default::default()
    };
    super::dispatch::dispatch(state, &session_id, &[task], &directive.clean_content, opts).await
}
