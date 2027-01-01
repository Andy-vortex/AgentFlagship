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

const WAY: Way = Way::Mention;

/// Formats and records a `given::check` refusal identically whether it happened before touching
/// state, before `record_use`, or inside `dispatch`'s initial `PREPARING` transaction.
async fn handle_refusal(
    state: &Shared,
    session_id: &str,
    workspace: &str,
    target: &str,
    explicit_skill_name: Option<&str>,
    refused: crate::error::ApiError,
) -> String {
    let unread = [unreadable::CODE, unreadable::NOT_READ_CODE].map(Some).contains(&refused.code);
    let why = match explicit_skill_name {
        // The skill it was asked for is not there either then, which has a sentence of its own.
        Some(name) if unread => skill_use::why_not(state, workspace, target, name).await,
        _ if refused.code.is_none() || refused.code == Some("INTERNAL_ERROR") => return refused.told_of("读取职位限制"),
        _ => refused.message,
    };
    tell(state, session_id, why).await
}

async fn restore_thinking(state: &Shared, supervisor: &str, target: &str, prev: Option<Option<&str>>) {
    match prev {
        Some(Some(level)) => state.quotas.set_thinking_level(target, level, None),
        Some(None) => state.quotas.clear_thinking_level(target, false),
        None => state.quotas.clear_thinking_level(target, true),
    }
    agents_updated(state, supervisor).await;
}

/// Checks position limits for `@member` direct dispatch. When refused, writes the reason into the
/// session (`SYSTEM_EVENT` from `组织架构`) and returns `Err(why)`.
async fn check_given(
    state: &Shared,
    session_id: &str,
    workspace: &str,
    supervisor: &str,
    target: &str,
    asked: Value,
    explicit_skill_name: Option<&str>,
) -> StepResult<()> {
    let (st, sup, member) = (state.clone(), supervisor.to_string(), target.to_string());
    if let Err(refused) = state.db.call(move |conn| given::check(&st, conn, &sup, &member, &asked, WAY)).await {
        return Err(handle_refusal(state, session_id, workspace, target, explicit_skill_name, refused).await);
    }
    Ok(())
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
    crate::git_version::need(&state.data_dir).await?;
    // Before anything of the session or of the member is touched.
    check_given(
        state,
        &session_id,
        &workspace,
        &supervisor,
        &target,
        task(&directive.clean_content),
        directive.explicit_skill_name.as_deref(),
    )
    .await?;
    let prev_thinking = state.quotas.quota(&target).map(|q| q["thinkingLevel"].as_str().map(str::to_string));
    // `setAgentThinkingLevel` of the named member, which the list of members then shows.
    state.quotas.set_thinking_level(&target, assessment.level.as_str(), None);
    agents_updated(state, &supervisor).await;
    let sid = session_id.clone();
    if let Some(s) = state.db.call(move |conn| store::set_status(conn, &sid, "EXECUTING", Some(10.0))).await.map_err(msg)? {
        emit(state, "SESSION_UPDATED", "session", s);
    }
    #[cfg(test)]
    test_hook::fire(state, &session_id).await;
    let skills = skill_use::member_skills(state, &workspace, &target, None).await;
    let skill = match &directive.explicit_skill_name {
        Some(name) => match skill_use::match_skill(&skills, &directive.clean_content, Some(name)) {
            Some(skill) => Some(skill),
            None => return Err(skill_use::why_not(state, &workspace, &target, name).await),
        },
        None => None,
    };
    let (all_prereqs, prerequisites) = if !directive.disable_prerequisites && (assessment.level != Level::Low || skill.is_some()) {
        let id = skill.as_ref().map(|k| k.id.clone());
        let all = skill_use::prerequisites(&skills, Role::Worker);
        let filtered = all.iter().filter(|p| Some(&p.id) != id.as_ref()).cloned().collect();
        (all, filtered)
    } else {
        (Vec::new(), Vec::new())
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
    // Re-check immediately before `record_use` and `dispatch::dispatch`: keeps the exact baseline write/event
    // order on the allowed path while avoiding skill usage, run, thread, branch and process on late refusal.
    if let Err(why) =
        check_given(state, &session_id, &workspace, &supervisor, &target, task.clone(), directive.explicit_skill_name.as_deref()).await
    {
        restore_thinking(state, &supervisor, &target, prev_thinking.as_ref().map(|o| o.as_deref())).await;
        return Err(why);
    }
    let mut recorded = skill_use::record_use(state, &session_id, &workspace, skill.as_slice()).await;
    recorded.extend(skill_use::record_use(state, &session_id, &workspace, &all_prereqs).await);
    let mut locked = Map::new();
    locked.insert("direct".into(), json!(target));
    let opts = super::dispatch::DispatchOptions {
        run_id: format!("run_{}", crate::util::uuid_prefix(36)),
        attachments,
        locked,
        allow_auto_publish: false,
        level: Some(assessment.level),
        disable_prerequisites: directive.disable_prerequisites,
        way: Some(WAY),
        caller: super::stopping::Caller::Background,
        ..Default::default()
    };
    // In a `Box`: inside of this future and its callers' it overflows the stack of a thread (debug build).
    let task = [task];
    match Box::pin(super::dispatch::dispatch_direct(state, &session_id, &task, &directive.clean_content, opts)).await {
        Ok(()) => Ok(()),
        Err(super::dispatch::DispatchError::Refused(refused)) => {
            skill_use::undo_use(state, &workspace, &recorded).await;
            let why = handle_refusal(state, &session_id, &workspace, &target, directive.explicit_skill_name.as_deref(), refused).await;
            restore_thinking(state, &supervisor, &target, prev_thinking.as_ref().map(|o| o.as_deref())).await;
            Err(why)
        }
        Err(super::dispatch::DispatchError::TxFailed(failed)) => {
            skill_use::undo_use(state, &workspace, &recorded).await;
            restore_thinking(state, &supervisor, &target, prev_thinking.as_ref().map(|o| o.as_deref())).await;
            Err(failed.message)
        }
        Err(super::dispatch::DispatchError::Other(why)) => Err(why),
    }
}

#[cfg(test)]
pub(crate) mod test_hook {
    use std::collections::HashMap;
    use std::future::Future;
    use std::pin::Pin;
    use std::sync::{LazyLock, Mutex};

    use crate::server::Shared;

    type AsyncHook = Box<dyn FnOnce(Shared) -> Pin<Box<dyn Future<Output = ()> + Send>> + Send>;
    type SyncHook = Box<dyn FnOnce() + Send>;
    static HOOKS: LazyLock<Mutex<HashMap<String, AsyncHook>>> = LazyLock::new(|| Mutex::new(HashMap::new()));
    static SYNC_HOOKS: LazyLock<Mutex<HashMap<String, SyncHook>>> = LazyLock::new(|| Mutex::new(HashMap::new()));

    pub(crate) fn arm<F, Fut>(key: &str, f: F)
    where
        F: FnOnce(Shared) -> Fut + Send + 'static,
        Fut: Future<Output = ()> + Send + 'static,
    {
        HOOKS.lock().unwrap().insert(key.to_string(), Box::new(move |s| Box::pin(f(s))));
    }

    pub(crate) async fn fire(state: &Shared, key: &str) {
        let hook = HOOKS.lock().unwrap().remove(key);
        if let Some(f) = hook {
            f(state.clone()).await;
        }
    }

    pub(crate) fn arm_sync<F>(key: &str, f: F)
    where
        F: FnOnce() + Send + 'static,
    {
        SYNC_HOOKS.lock().unwrap().insert(key.to_string(), Box::new(f));
    }

    pub(crate) fn fire_sync(key: &str) {
        let hook = SYNC_HOOKS.lock().unwrap().remove(key);
        if let Some(f) = hook {
            f();
        }
    }
}

#[cfg(test)]
mod test_org {
    use serde_json::Value;

    use crate::org;
    use crate::server::Shared;

    pub(super) async fn save(state: &Shared, value: Value) {
        let draft: org::model::Draft = serde_json::from_value(value).unwrap();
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

    pub(super) async fn lose_position(state: &Shared, agent_id: &str) {
        let id = agent_id.to_string();
        state
            .db
            .call(move |conn| {
                conn.execute_batch(&format!(
                    "PRAGMA foreign_keys = OFF; UPDATE org_members SET position_id = 'pos.gone' WHERE agent_id = '{id}'; PRAGMA foreign_keys = ON;"
                ))?;
                Ok(())
            })
            .await
            .unwrap();
    }

    pub(super) fn enforceable() -> bool {
        org::routes::ENFORCEABLE
    }

    pub(super) async fn break_org(state: &Shared) {
        state
            .db
            .call(|conn| {
                conn.execute_batch("UPDATE org_positions SET grants_json = '{}';")?;
                Ok(())
            })
            .await
            .unwrap();
    }
}

#[cfg(test)]
#[path = "direct_late_refusal_tests.rs"]
mod direct_late_refusal_tests;
