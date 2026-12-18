//! `buildSessionMemoryBlock` (ops-context.ts): reads the session, its threads, messages and the
//! project's memories, finds matches in the project's other sessions, and assembles the memory
//! context for the supervisor or a worker.

use serde_json::Value;

use super::{ContextInput, Role, context};
use crate::history::{self, SearchInput};
use crate::server::Shared;
use crate::{repo, util};

#[derive(Default)]
pub struct BlockOptions<'a> {
    pub exclude_message_id: Option<&'a str>,
    pub exclude_thread_id: Option<&'a str>,
    pub query: Option<&'a str>,
    pub target_agent_id: Option<&'a str>,
}

/// The supervisor's MCP configuration file, which the kernel writes at start; its presence tells
/// the supervisor that the history tools are there (`getSupervisorMcpConfigPath`).
pub fn supervisor_mcp_config(state: &Shared) -> std::path::PathBuf {
    state.data_dir.join("mcp").join("supervisor-mcp.json")
}

pub async fn session_block(state: &Shared, session_id: &str, role: Role, options: BlockOptions<'_>) -> String {
    let (sid, query, exclude_thread) =
        (session_id.to_string(), options.query.map(str::to_string), options.exclude_thread_id.map(str::to_string));
    let read = state
        .db
        .call(move |conn| {
            let session = repo::get_session(conn, &sid)?;
            let threads: Vec<Value> =
                repo::list_threads(conn, &sid)?.into_iter().filter(|t| exclude_thread.as_deref().is_none_or(|x| t["id"] != x)).collect();
            let messages = repo::list_messages(conn, &sid)?;
            let workspace = session.as_ref().and_then(|s| s["workspacePath"].as_str()).unwrap_or_default().to_string();
            let memories = if session.is_some() { repo::list_memories(conn, Some(&workspace))? } else { Vec::new() };
            let mut cross = Vec::new();
            if let Some(q) = query.filter(|q| !q.trim().is_empty() && !workspace.is_empty()) {
                let input = SearchInput {
                    session_id: sid.clone(),
                    workspace_path: Some(workspace),
                    query: q,
                    start: None,
                    end: None,
                    cross_session: true,
                    limit: 6.0,
                };
                cross = history::messages(conn, input)
                    .unwrap_or_default()
                    .into_iter()
                    .filter(|(m, _)| m["sessionId"] != sid.as_str())
                    .collect();
            }
            Ok((session, threads, messages, memories, cross))
        })
        .await;
    let Ok((session, threads, messages, memories, cross)) = read else { return String::new() };
    let budget_agent = options
        .target_agent_id
        .map(str::to_string)
        .or_else(|| session.as_ref().and_then(|s| s["supervisorAgentId"].as_str()).map(str::to_string))
        .unwrap_or_else(|| "claude".into());
    let context_window = state.quotas.quota(&budget_agent).and_then(|q| q["limitTokens"].as_f64());
    let rolling = session.as_ref().and_then(|s| s["rollingSummary"].as_str()).map(str::to_string);
    let mcp = role == Role::Supervisor && supervisor_mcp_config(state).is_file();
    context(&ContextInput {
        threads: &threads,
        messages: &messages,
        exclude_message_id: options.exclude_message_id,
        role,
        rolling_summary: rolling.as_deref(),
        memories: &memories,
        query: options.query,
        context_window,
        cross_session: &cross,
        mcp_tools_available: mcp,
        now_ms: util::now_ms(),
    })
}
