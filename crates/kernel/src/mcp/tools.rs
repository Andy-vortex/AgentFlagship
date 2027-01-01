//! What each MCP tool does (`registerCoreTools` of mcp/mcp-server.ts and the orchestrator handlers
//! it calls). Every call first passes `PluginRegistry.invoke`'s checks (orchestrator/plugins.rs):
//! the session exists, the tool is granted for its project, and a named workspace, thread or
//! message belongs to the session. Then the position of the session's supervisor, who is the one that
//! calls, has to allow the tool (P15); it never stands in for the project's grant. The use is recorded as `ok` or `failed`.

use std::time::Instant;

use rusqlite::Connection;
use serde_json::{Map, Value, json};

use crate::code_index::{blueprint, query, readable_root};
use crate::error::{ApiError, ApiResult};
use crate::orchestrator::dispatch::{self, DispatchOptions};
use crate::orchestrator::given;
use crate::orchestrator::planner::find_agent;
use crate::orchestrator::plugins::{self, Call};
use crate::orchestrator::skill_use;
use crate::orchestrator::stopping::{self, Asked};
use crate::orchestrator::{runs, scheduled_turn};
use crate::org::effective::{Applied, Way};
use crate::org::{supervise, unreadable};
use crate::server::Shared;
use crate::skills::Skill;
use crate::{history, logging, repo, util};

/// A tool's MCP result: one text item.
fn text(body: String) -> Value {
    json!({"content": [{"type": "text", "text": body}]})
}

fn pretty(value: &Value) -> String {
    serde_json::to_string_pretty(value).unwrap_or_default()
}

/// The tools that read the project's files.
const CODE_TOOLS: [&str; 5] = ["get_repo_map", "find_symbol", "read_symbol_body", "find_references", "get_project_blueprint"];

fn s<'a>(args: &'a Value, key: &str) -> Option<&'a str> {
    args.get(key).and_then(Value::as_str)
}

fn n(args: &Value, key: &str) -> Option<f64> {
    args.get(key).and_then(Value::as_f64)
}

/// Runs one checked call: the `invoke` checks, the tool, and its usage record.
pub async fn call(state: &Shared, tool: &str, args: Value) -> ApiResult<Value> {
    let start = Instant::now();
    let session = s(&args, "session_id").unwrap_or_default().to_string();
    let (name, owned_args, worker) = (tool.to_string(), args.clone(), state.clone());
    let workspace = state
        .db
        .call(move |conn| {
            let call = Call {
                tool: &name,
                session_id: s(&owned_args, "session_id").unwrap_or_default(),
                workspace_path: s(&owned_args, "workspace_path"),
                thread_id: s(&owned_args, "thread_id"),
                message_id: s(&owned_args, "message_id"),
            };
            let workspace = plugins::authorize(conn, &call)?;
            if let Some(refusal) = against_position(&worker, conn, call.session_id, call.tool) {
                plugins::record(conn, &workspace, call.session_id, &format!("mcp:{tool}", tool = call.tool), "denied", 0.0, 0)?;
                return Err(ApiError::conflict(refusal, None));
            }
            Ok(workspace)
        })
        .await?;
    let outcome = run(state, tool, &args, &session, &workspace).await;
    let elapsed = start.elapsed().as_secs_f64() * 1000.0;
    let (status, bytes) = match &outcome {
        Ok(result) => ("ok", result.to_string().len()),
        Err(_) => ("failed", 0),
    };
    let plugin = format!("mcp:{tool}");
    state.db.call(move |conn| plugins::record(conn, &workspace, &session, &plugin, status, elapsed, bytes)).await?;
    outcome
}

/// Why the session's supervisor may not use a tool its project granted (P15). What cannot be read allows
/// nothing.
fn against_position(state: &Shared, conn: &Connection, session: &str, tool: &str) -> Option<String> {
    let asked = || {
        let org = Applied::now(conn)?;
        if !org.in_force() {
            return Ok(None);
        }
        let (agents, supervisor) = (state.agents_in(conn, None)?, supervisor_of(conn, session)?);
        let id = supervise::member(&agents, &supervisor);
        let name = find_agent(&agents, id).and_then(|a| a["displayName"].as_str()).unwrap_or(id);
        Ok(org.tool_refusal(id, name, tool))
    };
    asked().unwrap_or_else(|error: ApiError| {
        logging::error("MCP", "核对不了职位能不能用这个工具，没有调用", json!({"tool": tool, "error": error.message}));
        let why = if unreadable::is_passing(&error) {
            "数据库现在忙，没有读到组织架构，核对不了职位能不能用这个工具，没有调用。请过一会儿再试。"
        } else {
            "组织架构现在读不出来，核对不了职位能不能用这个工具，没有调用。"
        };
        Some(why.into())
    })
}

fn supervisor_of(conn: &Connection, session: &str) -> ApiResult<String> {
    let session = repo::get_session(conn, session)?.ok_or_else(|| ApiError::conflict("请提供有效会话", None))?;
    Ok(s(&session, "supervisorAgentId").unwrap_or_default().to_string())
}

async fn run(state: &Shared, tool: &str, args: &Value, session: &str, workspace: &str) -> ApiResult<Value> {
    let (root, _kept) = if CODE_TOOLS.contains(&tool) {
        let (root, kept) = readable_root(state, workspace).await?;
        (root, Some(kept))
    } else {
        (String::new(), None)
    };
    match tool {
        "match_and_load_skill" => match_skill(state, args, session, workspace).await,
        "inspect_and_verify" => {
            let id = s(args, "thread_id").unwrap_or_default().to_string();
            let thread = state.db.call(move |conn| crate::orchestrator::runs::get_thread(conn, &id)).await?;
            match thread.map(|t| t["receipt"].clone()).filter(|r| r.is_object()) {
                Some(receipt) => Ok(text(pretty(&receipt))),
                None => Err(ApiError::conflict("线程尚未完成证据检查", None)),
            }
        }
        "search_conversation_history" => {
            let (start, end) = history::date_range(s(args, "date_hint"), util::now_ms());
            let input = history::SearchInput {
                session_id: session.to_string(),
                workspace_path: Some(workspace.to_string()),
                query: s(args, "query").unwrap_or_default().to_string(),
                start,
                end,
                cross_session: args["include_cross_session"] != json!(false),
                limit: n(args, "limit").unwrap_or(8.0),
            };
            Ok(text(pretty(&state.db.call(move |conn| history::search(conn, input)).await?)))
        }
        "read_history_message" => {
            let id = s(args, "message_id").unwrap_or_default().to_string();
            let radius = n(args, "neighbor_radius").unwrap_or(1.0);
            let detail = state.db.call(move |conn| history::message_detail(conn, &id, radius)).await?;
            Ok(text(pretty(&detail.unwrap_or_else(|| json!({"found": false, "messages": []})))))
        }
        "get_repo_map" => {
            let opts = query::MapOptions {
                focus_dir: s(args, "focus_dir").map(str::to_string),
                query: s(args, "query").map(str::to_string),
                max_chars: n(args, "max_chars").unwrap_or(6000.0),
                max_files: 45.0,
                target_files: Vec::new(),
            };
            Ok(text(pretty(&query::repo_map(state, &root, opts).await?)))
        }
        "find_symbol" => {
            let found = query::find_symbol(
                state,
                &root,
                s(args, "query").unwrap_or_default().to_string(),
                s(args, "kind").map(str::to_string),
                s(args, "file_prefix").map(str::to_string),
                n(args, "limit").unwrap_or(15.0),
            )
            .await?;
            Ok(text(pretty(&found)))
        }
        "read_symbol_body" => {
            let opts = query::BodyOptions {
                file: s(args, "file_path").unwrap_or_default().to_string(),
                symbol: s(args, "symbol_name").map(str::to_string),
                start_line: n(args, "start_line"),
                end_line: n(args, "end_line"),
                context_lines: n(args, "context_lines"),
            };
            Ok(text(pretty(&query::symbol_body(state, &root, opts).await?)))
        }
        "find_references" => {
            let symbol = s(args, "symbol_name").unwrap_or_default();
            Ok(text(pretty(&query::references(state, &root, symbol, n(args, "limit").unwrap_or(30.0)).await?)))
        }
        "get_project_blueprint" => {
            let force = args["force"] == json!(true);
            Ok(text(pretty(&blueprint::get_or_build(state, &root, force).await?)))
        }
        "dispatch_worker" => dispatch_worker(state, args, session).await,
        // Planning from inside the MCP process (`propose_execution_plan`) is permanently not ported
        // (open-questions.md / parity.md M3): submit plans through the main chat interface instead.
        _ => Err(ApiError::conflict("不支持通过 MCP 提交执行方案，请在主对话界面中提交方案", None)),
    }
}

fn format_refusal(mut refused: ApiError) -> ApiError {
    if let Some(code) = refused.code {
        refused.message.push_str(&format!("（{code}）"));
    }
    refused
}

/// Checks position limits for MCP `dispatch_worker`. A tool's answer has no place for a code, so
/// the text carries it in parentheses.
async fn check_given(state: &Shared, sup: &str, member: &str, task: &Value, way: Way) -> ApiResult<()> {
    let (st, sup, member, asked_for) = (state.clone(), sup.to_string(), member.to_string(), task.clone());
    if let Err(refused) = state.db.call(move |conn| given::check(&st, conn, &sup, &member, &asked_for, way)).await {
        return Err(format_refusal(refused));
    }
    Ok(())
}

/// `dispatchWorker` of ops-receipts.ts: one task, locked to the member named, dispatched as a run
/// of its own that never publishes by itself (`allowAutoPublish: false`). The run is the
/// orchestrator's ordinary one, in this process as in the TypeScript kernel's MCP process, so it
/// is held by the same gates as any other run: an approved check runs only once the user approved
/// the exact text of the workspace command behind it (consent.rs, batch_review.rs), and a managed
/// work tree never runs the project's setup commands (worktree.rs).
pub(crate) async fn dispatch_worker(state: &Shared, args: &Value, session: &str) -> ApiResult<Value> {
    let asked = Asked::now(state, session);
    let sid = session.to_string();
    let (found, waits) =
        state.db.call(move |conn| Ok((repo::get_session(conn, &sid)?, scheduled_turn::waits_for_user(conn, &sid)?))).await?;
    let Some(found) = found else { return Err(ApiError::not_found("会话不存在", None)) };
    if found["requirePlanApproval"] != false {
        return Err(ApiError::conflict("当前会话要求先提出方案并由用户确认", None));
    }
    // The session's setting says nothing about a turn the user did not begin in person.
    if waits {
        let text = format!("{}（{}）", scheduled_turn::NEEDS_APPROVAL_TEXT, scheduled_turn::NEEDS_APPROVAL);
        return Err(ApiError::conflict(text, Some(scheduled_turn::NEEDS_APPROVAL)));
    }
    let agent = s(args, "agent_id").unwrap_or_default();
    let title = s(args, "task_title").unwrap_or_default();
    let task = json!({
        "id": "task_1", "agentId": agent, "title": title,
        "executionSpec": s(args, "execution_spec").unwrap_or_default(),
        "targetFiles": args["target_files"].as_array().cloned().unwrap_or_default(),
    });
    let way = Way::Mcp;
    let sup = found["supervisorAgentId"].as_str().unwrap_or("claude").to_string();
    check_given(state, &sup, agent, &task, way).await?;
    #[cfg(test)]
    crate::orchestrator::mention::test_hook::fire(state, &format!("mcp:{session}")).await;
    crate::git_version::need(&state.data_dir).await.map_err(|why| ApiError::conflict(why, None))?;
    // Re-check immediately before dispatch so late narrowing, member removal, lost position or
    // unreadable org returns the exact same refusal and never creates a run or answers `ok: true`.
    check_given(state, &sup, agent, &task, way).await?;
    let mut locked = Map::new();
    locked.insert("task_1".into(), json!(agent));
    let run_id = format!("run_{}", util::uuid_prefix(36));
    let opts = DispatchOptions {
        run_id: run_id.clone(),
        locked,
        allow_auto_publish: false,
        way: Some(way),
        caller: stopping::Caller::Sync,
        ..Default::default()
    };
    let task = [task];
    stopping::on_behalf(asked, dispatch::dispatch_direct(state, session, &task, title, opts)).await.map_err(|e| match e {
        dispatch::DispatchError::Refused(refused) => format_refusal(refused),
        dispatch::DispatchError::TxFailed(failed) => format_refusal(failed),
        dispatch::DispatchError::Other(why) => ApiError::conflict(why, None),
    })?;
    let thread_id = state.orchestrator.registry().run(&run_id).and_then(|(_, ctl)| ctl.thread_ids().into_iter().next());
    let thread = match thread_id {
        Some(id) => state.db.call(move |conn| runs::get_thread(conn, &id)).await?,
        None => None,
    };
    let Some(thread) = thread else { return Err(ApiError::internal("派发后未找到子任务线程")) };
    // `JSON.stringify` leaves out a work tree path that is not set yet.
    let mut body = json!({"ok": true, "threadId": thread["id"], "status": thread["status"]});
    if let Some(path) = thread.get("worktreePath").filter(|p| p.is_string()) {
        body["worktreePath"] = path.clone();
    }
    Ok(text(body.to_string()))
}

/// `matchAndLoadSkill` and the supervisor's prerequisite skills, with the project's grants and what his
/// position allows of them.
async fn match_skill(state: &Shared, args: &Value, session: &str, workspace: &str) -> ApiResult<Value> {
    let sid = session.to_string();
    let supervisor = state.db.call(move |conn| supervisor_of(conn, &sid)).await?;
    let skills = skill_use::member_skills(state, workspace, &supervisor, None).await;
    let explicit = s(args, "explicit_skill_name").filter(|e| !e.is_empty());
    let matched: Option<Skill> = if skills.is_empty() {
        None
    } else if let Some(explicit) = explicit {
        let target = explicit.trim().to_lowercase();
        skills
            .iter()
            .find(|s| {
                let file = s.filename.to_lowercase();
                s.name.to_lowercase() == target
                    || file == target
                    || file.strip_suffix(".md").unwrap_or(&file) == target
                    || s.id.to_lowercase() == target
            })
            .filter(|s| s.enabled)
            .cloned()
    } else {
        crate::skills::Library::best_match(&skills, s(args, "task_description").unwrap_or_default())
    };
    let prerequisites: Vec<Skill> =
        skills.iter().filter(|s| s.enabled && s.is_prerequisite && s.scope.as_deref() != Some("worker")).cloned().collect();
    // `recordSkill` for the matched skill and for each prerequisite handed out.
    let used: Vec<(String, usize)> =
        matched.iter().chain(prerequisites.iter()).map(|s| (format!("skill:{}:{}", s.source, s.id), s.content.len())).collect();
    let (ws, sid) = (workspace.to_string(), session.to_string());
    state
        .db
        .call(move |conn| {
            for (id, bytes) in &used {
                plugins::record(conn, &ws, &sid, id, "ok", 0.0, *bytes)?;
            }
            Ok(())
        })
        .await?;
    let prerequisites: Vec<Value> = prerequisites
        .iter()
        .map(|p| json!({"id": p.id, "name": p.name, "scope": p.scope.as_deref().unwrap_or("both"), "content": p.content}))
        .collect();
    let body = match matched {
        Some(skill) => json!({"matched": true, "id": skill.id, "name": skill.name, "description": skill.description,
            "content": skill.content, "prerequisites": prerequisites}),
        None => json!({"matched": false, "prerequisites": prerequisites}),
    };
    Ok(text(pretty(&body)))
}
