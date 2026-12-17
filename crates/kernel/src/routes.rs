//! The /api routes this stage serves. Each handler validates its input into a typed request,
//! runs its queries on the database thread and answers with the TypeScript kernel's body.
//! Every route here must be an operation of docs/kernel-contract/openapi.yaml.

use std::collections::HashMap;

use axum::Router;
use axum::body::Body;
use axum::extract::{DefaultBodyLimit, Path, Query, Request, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::Response;
use axum::routing::{delete, get, patch, post, put};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::error::{ApiError, ApiResult};
use crate::server::{JSON_BODY_LIMIT, PROTOCOL_VERSION, Shared, json_response, parse_json, read_body};
use crate::{history, logging, repo, sources, uploads, util};

type Q = Query<HashMap<String, String>>;

pub fn api(router: Router<Shared>) -> Router<Shared> {
    crate::plan_routes::routes(crate::consent::routes(router))
        .route("/api/health", get(health))
        .route("/api/bootstrap", get(bootstrap))
        .route("/api/agents", get(agents))
        .route("/api/agents/scan", post(scan_agents))
        .route("/api/cli-store", get(cli_store))
        .route("/api/cli-store/{id}/install", post(install_cli))
        .route("/api/sessions", get(list_sessions).post(create_session))
        .route("/api/sessions/{id}", get(get_session).patch(update_session).delete(delete_session))
        .route("/api/sessions/{id}/draft", get(get_draft).put(save_draft))
        .route("/api/sessions/{id}/timeline", get(timeline))
        .route("/api/sessions/{id}/original-instruction", get(original_instruction))
        .route("/api/sessions/{id}/messages", post(send_message))
        .route("/api/sessions/{id}/history/search", get(search_history))
        .route("/api/messages/{id}/detail", get(message_detail))
        .route("/api/sessions/{id}/context-packs", get(context_packs))
        .route(
            "/api/sessions/{id}/uploads",
            post(upload).layer(DefaultBodyLimit::max(usize::try_from(uploads::MAX_BODY_BYTES).unwrap_or(usize::MAX))),
        )
        .route("/api/uploads/{session_id}/{filename}", get(download))
        .route("/api/sessions/{id}/recoveries", get(recoveries))
        .route("/api/sessions/{id}/project-insights", get(project_insights))
        .route("/api/deliveries/pending", get(pending_deliveries))
        .route("/api/sessions/{id}/enabled-skills", get(enabled_skills))
        .route("/api/sessions/{id}/compact", post(compact))
        .route("/api/sessions/{id}/stop-all", post(stop_all))
        .route("/api/memories", get(list_memories).post(add_memory))
        .route("/api/memories/{id}", patch(update_memory).delete(delete_memory))
        .route("/api/providers", get(list_providers).post(save_provider))
        .route("/api/providers/{id}", delete(delete_provider))
        .route("/api/external-sources", get(external_sources))
        .route("/api/external-sources/{id}", put(set_external_source))
}

fn ok(value: Value) -> ApiResult<Response> {
    Ok(json_response(StatusCode::OK, value))
}

// ---------------------------------------------------------------------------------------------
// Health, bootstrap, agents

async fn health() -> Response {
    json_response(StatusCode::OK, json!({ "ok": true, "timestamp": util::now_ms(), "protocolVersion": PROTOCOL_VERSION }))
}

async fn bootstrap(State(state): State<Shared>, Query(query): Q) -> ApiResult<Response> {
    let requested = query.get("sessionId").filter(|s| !s.is_empty()).cloned();
    let windowed = query.get("timeline").is_some_and(|t| t == "1");
    let workspace = state.workspace.clone();
    let first = state.first_installed_cli.clone();
    let secrets = state.secrets.clone();
    let data = state
        .db
        .call(move |conn| {
            if requested.is_none() && windowed {
                repo::initialize_layout(conn)?;
            }
            let summary = match requested.as_deref().map(|id| repo::get_session(conn, id)).transpose()?.flatten() {
                Some(found) => found,
                None => match repo::active_session(conn)? {
                    Some(active) => active,
                    None => repo::ensure_default_session(conn, &workspace, &first)?,
                },
            };
            let id = summary["id"].as_str().unwrap_or_default().to_string();
            let cursor = repo::Cursor::default();
            let detail = repo::session_detail(conn, &id, windowed.then_some(&cursor))?
                .ok_or_else(|| ApiError::internal("active session vanished"))?;
            let path = summary["workspacePath"].as_str().unwrap_or_default().to_string();
            Ok((
                summary,
                detail,
                repo::list_sessions(conn)?,
                repo::list_providers(conn, &secrets)?,
                repo::list_custom_agents(conn)?,
                repo::list_memories(conn, Some(&path))?,
                path,
            ))
        })
        .await?;
    let (summary, detail, sessions, providers, custom_agents, memories, path) = data;
    let agents = state.agents(summary["supervisorAgentId"].as_str().map(str::to_string)).await?;
    ok(json!({
        "activeSession": detail,
        "sessions": sessions,
        "agents": agents,
        "cliStore": state.cli_store(),
        "skills": [],
        "providers": providers,
        "customAgents": custom_agents,
        "memories": memories,
        "workspacePath": path,
    }))
}

async fn agents(State(state): State<Shared>) -> ApiResult<Response> {
    let agents = state.agents(None).await?;
    ok(json!({ "agents": agents, "cliStore": state.cli_store() }))
}

async fn scan_agents(State(state): State<Shared>) -> ApiResult<Response> {
    let store = crate::cli::scan(&state.home).await;
    *state.cli_store.write().unwrap_or_else(|p| p.into_inner()) = store;
    let agents = state.agents(None).await?;
    let cli_store = state.cli_store();
    state.hub.broadcast(&json!({ "type": "AGENTS_UPDATED", "agents": agents, "cliStore": cli_store }));
    ok(json!({ "agents": agents, "cliStore": cli_store }))
}

async fn cli_store(State(state): State<Shared>) -> ApiResult<Response> {
    ok(json!({ "cliStore": state.cli_store() }))
}

/// Starts the install and answers at once; progress arrives as `CLI_INSTALL_PROGRESS`.
async fn install_cli(State(state): State<Shared>, Path(id): Path<String>) -> ApiResult<Response> {
    tokio::spawn(crate::install::install(state, id.clone()));
    ok(json!({ "ok": true, "cliId": id }))
}

// ---------------------------------------------------------------------------------------------
// Sessions

async fn list_sessions(State(state): State<Shared>) -> ApiResult<Response> {
    let sessions = state.db.call(|conn| repo::list_sessions(conn)).await?;
    ok(json!({ "sessions": sessions }))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CreateSessionRequest {
    title: Option<String>,
    workspace_path: Option<String>,
    supervisor_agent_id: Option<String>,
    require_plan_approval: Option<bool>,
}

async fn create_session(State(state): State<Shared>, Query(query): Q, headers: HeaderMap, body: Body) -> ApiResult<Response> {
    let bytes = read_body(&headers, body, JSON_BODY_LIMIT).await?;
    let request: CreateSessionRequest = parse_json(&bytes, "会话参数无效", "INVALID_SESSION")?;
    let windowed = query.get("timeline").is_some_and(|t| t == "1");
    let workspace = state.workspace.clone();
    let first = state.first_installed_cli.clone();
    let (summary, detail) = state
        .db
        .call(move |conn| {
            let input = repo::NewSession {
                title: request.title,
                workspace_path: request.workspace_path,
                supervisor_agent_id: request.supervisor_agent_id,
                require_plan_approval: request.require_plan_approval,
            };
            let summary = repo::create_session(conn, input, &workspace, &first)?;
            let id = summary["id"].as_str().unwrap_or_default().to_string();
            let cursor = repo::Cursor::default();
            let detail = repo::session_detail(conn, &id, windowed.then_some(&cursor))?
                .ok_or_else(|| ApiError::internal("created session vanished"))?;
            Ok((summary, detail))
        })
        .await?;
    state.hub.broadcast(&json!({ "type": "SESSION_UPDATED", "session": summary }));
    Ok(json_response(StatusCode::CREATED, json!({ "session": detail })))
}

async fn get_session(State(state): State<Shared>, Path(id): Path<String>, Query(query): Q) -> ApiResult<Response> {
    let windowed = query.get("timeline").is_some_and(|t| t == "1");
    let detail = state
        .db
        .call(move |conn| {
            let cursor = repo::Cursor::default();
            repo::session_detail(conn, &id, windowed.then_some(&cursor))
        })
        .await?
        .ok_or_else(ApiError::session_not_found)?;
    ok(json!({ "session": detail }))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct UpdateSessionRequest {
    title: Option<String>,
    workspace_path: Option<String>,
    supervisor_agent_id: Option<String>,
    require_plan_approval: Option<bool>,
}

async fn update_session(State(state): State<Shared>, Path(id): Path<String>, headers: HeaderMap, body: Body) -> ApiResult<Response> {
    let bytes = read_body(&headers, body, JSON_BODY_LIMIT).await?;
    let request: UpdateSessionRequest = parse_json(&bytes, "会话参数无效", "INVALID_SESSION")?;
    let supervisor_changed = request.supervisor_agent_id.is_some();
    let updated = state
        .db
        .call(move |conn| {
            if let Some(path) = &request.workspace_path {
                let current = repo::get_session(conn, &id)?;
                if current.as_ref().and_then(|s| s["workspacePath"].as_str()) != Some(path.as_str()) {
                    return Err(ApiError::conflict("不可移动原会话，请打开另一个项目或新建会话", None));
                }
            }
            let patch = repo::SessionPatch {
                title: request.title,
                workspace_path: request.workspace_path,
                supervisor_agent_id: request.supervisor_agent_id,
                require_plan_approval: request.require_plan_approval,
            };
            repo::update_session(conn, &id, patch)
        })
        .await?
        .ok_or_else(ApiError::session_not_found)?;
    state.hub.broadcast(&json!({ "type": "SESSION_UPDATED", "session": updated }));
    if supervisor_changed {
        let agents = state.agents(updated["supervisorAgentId"].as_str().map(str::to_string)).await?;
        state.hub.broadcast(&json!({ "type": "AGENTS_UPDATED", "agents": agents, "cliStore": state.cli_store() }));
    }
    ok(json!({ "session": updated }))
}

async fn delete_session(State(state): State<Shared>, Path(id): Path<String>) -> ApiResult<Response> {
    let target = id.clone();
    let deleted = state
        .db
        .call(move |conn| {
            let deleted = repo::delete_session(conn, &target)?;
            if deleted {
                repo::forget_draft(conn, &target)?;
            }
            Ok(deleted)
        })
        .await?;
    if !deleted {
        return Err(ApiError::session_not_found());
    }
    if !id.is_empty() && !id.contains('/') && !id.contains('\\') && !id.contains("..") {
        let dir = state.data_dir.join("uploads").join(&id);
        let worktrees = crate::worktree::Worktrees::new(&state.data_dir);
        let session = id.clone();
        tokio::spawn(async move { worktrees.cleanup_session(&session).await });
        tokio::spawn(async move {
            if let Err(error) = tokio::fs::remove_dir_all(&dir).await
                && error.kind() != std::io::ErrorKind::NotFound
            {
                logging::warn("HTTP", "删除会话附件目录失败", json!({ "error": error.to_string() }));
            }
        });
    }
    ok(json!({ "ok": true }))
}

async fn get_draft(State(state): State<Shared>, Path(id): Path<String>) -> ApiResult<Response> {
    let draft = state
        .db
        .call(move |conn| {
            if repo::get_session(conn, &id)?.is_none() {
                return Err(ApiError::not_found("会话不存在", None));
            }
            repo::draft(conn, &id)
        })
        .await?;
    ok(draft)
}

async fn save_draft(State(state): State<Shared>, Path(id): Path<String>, headers: HeaderMap, body: Body) -> ApiResult<Response> {
    let bytes = read_body(&headers, body, JSON_BODY_LIMIT).await?;
    let value: Value = serde_json::from_slice(&bytes).map_err(|_| ApiError::bad_request("草稿内容无效", "INVALID_DRAFT"))?;
    let draft = repo::parse_draft(&value).ok_or_else(|| ApiError::bad_request("草稿内容无效", "INVALID_DRAFT"))?;
    let saved = state
        .db
        .call(move |conn| {
            if repo::get_session(conn, &id)?.is_none() {
                return Err(ApiError::conflict("会话不存在", None));
            }
            repo::save_draft(conn, &id, draft)
        })
        .await?;
    ok(saved)
}

async fn timeline(State(state): State<Shared>, Path(id): Path<String>, Query(query): Q) -> ApiResult<Response> {
    let before = query.get("before").cloned();
    let after = query.get("after").cloned();
    let bad = |v: &Option<String>| v.as_ref().is_some_and(|v| v.is_empty() || v.encode_utf16().count() > 256);
    if (before.is_some() && after.is_some()) || bad(&before) || bad(&after) {
        return Err(ApiError::new(StatusCode::BAD_REQUEST, "历史分页参数无效", None));
    }
    let page = state.db.call(move |conn| repo::timeline(conn, &id, &repo::Cursor { before, after, end: None })).await?;
    match page {
        Some(page) => ok(page),
        None => Err(ApiError::conflict("历史定位已失效，请回到最新消息", None)),
    }
}

async fn original_instruction(State(state): State<Shared>, Path(id): Path<String>, Query(query): Q) -> ApiResult<Response> {
    let Some(run_id) = query.get("runId").filter(|r| !r.is_empty()).cloned() else {
        return Err(ApiError::new(StatusCode::BAD_REQUEST, "缺少任务编号", None));
    };
    let text = state.db.call(move |conn| repo::original_instruction(conn, &id, &run_id)).await?;
    ok(json!({ "text": text }))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SendMessageRequest {
    content: Option<String>,
    attachment_ids: Option<Vec<String>>,
    skill_name: Option<String>,
    target_agent_id: Option<String>,
    thinking_mode: Option<String>,
    disable_prerequisites: Option<bool>,
}

/// `handleUserMessage`: stores the user's message, announces it and plans it in the background
/// (failures are `ERROR` events).
async fn send_message(State(state): State<Shared>, Path(id): Path<String>, headers: HeaderMap, body: Body) -> ApiResult<Response> {
    let bytes = read_body(&headers, body, JSON_BODY_LIMIT).await?;
    let request: SendMessageRequest = parse_json(&bytes, "消息内容不能为空", "INVALID_MESSAGE")?;
    let Some(content) = request.content.filter(|c| !c.trim().is_empty()) else {
        return Err(ApiError::bad_request("消息内容不能为空", "INVALID_MESSAGE"));
    };
    let explicit_skill =
        request.skill_name.as_deref().map(str::trim).filter(|s| !s.is_empty()).is_some() || content.to_lowercase().contains("/skill:");
    let session_id = id.clone();
    let directive = crate::orchestrator::plans::UserRequest {
        content: content.clone(),
        skill_name: request.skill_name.clone(),
        target_agent_id: request.target_agent_id.clone(),
        thinking_mode: request.thinking_mode.clone(),
        disable_prerequisites: request.disable_prerequisites.unwrap_or(false),
    };
    let (message, attachments) = state
        .db
        .call(move |conn| {
            repo::require_session(conn, &id)?;
            // No skill library in this stage, so no skill is enabled for any project.
            if explicit_skill {
                return Err(ApiError::conflict("本项目未启用该技能，请在 Skill / MCP 核对授权。", None));
            }
            let attachments: Vec<Value> = repo::attachments_by_ids(conn, &request.attachment_ids.unwrap_or_default())?
                .into_iter()
                .filter(|a| a["sessionId"] == id.as_str())
                .collect();
            let message = repo::add_message(
                conn,
                repo::NewMessage {
                    session_id: id,
                    sender_id: "user".into(),
                    sender_name: Some("指挥官".into()),
                    kind: "USER_TEXT",
                    content,
                    attachments: attachments.clone(),
                },
            )?;
            Ok((message, attachments))
        })
        .await?;
    state.hub.broadcast(&json!({ "type": "MESSAGE_ADDED", "message": message }));
    let message_id = message["id"].as_str().unwrap_or_default().to_string();
    crate::orchestrator::plans::spawn_directive(state.clone(), session_id, directive, attachments, message_id);
    Ok(json_response(StatusCode::CREATED, json!({ "message": message })))
}

/// `Number(text ?? fallback)` of a query parameter: an absent parameter is the fallback, an
/// empty one is 0 and anything that is not a finite number is `None`.
fn query_number(query: &HashMap<String, String>, name: &str, fallback: f64) -> Option<f64> {
    let Some(raw) = query.get(name) else { return Some(fallback) };
    let trimmed = raw.trim_matches(|c: char| c.is_whitespace() || c == '\u{feff}');
    if trimmed.is_empty() {
        return Some(0.0);
    }
    // JavaScript's Number() also reads 0x/0o/0b prefixes and "Infinity"; Rust's f64 parser
    // accepts "inf"/"nan" spellings that JavaScript does not, so those are refused here.
    let lower = trimmed.to_ascii_lowercase();
    if lower.contains("inf") || lower.contains("nan") {
        return None;
    }
    for (prefix, radix) in [("0x", 16), ("0o", 8), ("0b", 2)] {
        if let Some(digits) = lower.strip_prefix(prefix) {
            return u64::from_str_radix(digits, radix).ok().map(|n| n as f64);
        }
    }
    trimmed.parse::<f64>().ok().filter(|n| n.is_finite())
}

async fn session_or_404(state: &Shared, id: &str, code: Option<&'static str>) -> ApiResult<Value> {
    let id = id.to_string();
    state.db.call(move |conn| repo::get_session(conn, &id)).await?.ok_or_else(|| ApiError::not_found("会话不存在", code))
}

/// The managed runs of `runs` that belong to the project folder `workspace`.
fn runs_in_workspace<'a>(runs: &'a [Value], workspace: &str) -> impl Iterator<Item = &'a Value> {
    runs.iter().filter(move |run| {
        let key = run.get("workspaceKey").filter(|v| !v.is_null()).or_else(|| run.get("workspace"));
        key.and_then(Value::as_str) == Some(workspace)
    })
}

async fn search_history(State(state): State<Shared>, Path(id): Path<String>, Query(query): Q) -> ApiResult<Response> {
    let session = session_or_404(&state, &id, Some("SESSION_NOT_FOUND")).await?;
    let text = query.get("q").map(|q| q.trim().to_string()).unwrap_or_default();
    let hint = query.get("dateHint").map(|h| h.trim().to_string()).filter(|h| !h.is_empty());
    let cross_session = query.get("crossSession").map(String::as_str) != Some("false");
    let limit = query_number(&query, "limit", 10.0).map(|n| n.clamp(1.0, 20.0)).unwrap_or(10.0);
    let (start, end) = history::date_range(hint.as_deref(), util::now_ms());
    let input = history::SearchInput {
        session_id: id,
        workspace_path: session["workspacePath"].as_str().map(str::to_string),
        query: text,
        start,
        end,
        cross_session,
        limit,
    };
    ok(state.db.call(move |conn| history::search(conn, input)).await?)
}

async fn message_detail(State(state): State<Shared>, Path(id): Path<String>, Query(query): Q) -> ApiResult<Response> {
    let radius = query_number(&query, "radius", 1.0).map(|n| n.clamp(0.0, 5.0)).unwrap_or(1.0);
    match state.db.call(move |conn| history::message_detail(conn, &id, radius)).await? {
        Some(detail) => ok(detail),
        None => Err(ApiError::not_found("未找到对应历史消息", Some("MESSAGE_NOT_FOUND"))),
    }
}

async fn context_packs(State(state): State<Shared>, Path(id): Path<String>, Query(query): Q) -> ApiResult<Response> {
    session_or_404(&state, &id, Some("SESSION_NOT_FOUND")).await?;
    // The TypeScript kernel binds a fractional limit as is; SQLite then refuses it. Whole numbers here.
    let limit = query_number(&query, "limit", 20.0).map(|n| n.clamp(1.0, 100.0).floor() as i64).unwrap_or(20);
    let packs = state.db.call(move |conn| repo::list_context_packs(conn, &id, limit)).await?;
    ok(json!({ "total": packs.len(), "packs": packs }))
}

async fn upload(State(state): State<Shared>, Path(id): Path<String>, request: Request) -> ApiResult<Response> {
    session_or_404(&state, &id, Some("SESSION_NOT_FOUND")).await?;
    let saved = uploads::upload(&state.data_dir, &id, request).await?;
    let rows = saved.clone();
    state
        .db
        .call(move |conn| {
            for attachment in &rows {
                repo::save_attachment(conn, attachment)?;
            }
            Ok(())
        })
        .await?;
    Ok(json_response(StatusCode::CREATED, json!({ "attachment": saved[0], "attachments": saved })))
}

async fn download(State(state): State<Shared>, Path((session_id, filename)): Path<(String, String)>) -> ApiResult<Response> {
    let Some((path, mime)) = uploads::resolve_download(&state.data_dir, &session_id, &filename) else {
        return Err(ApiError::not_found("附件不存在或路径非法", Some("FILE_NOT_FOUND")));
    };
    let data = tokio::fs::read(&path).await.map_err(|_| ApiError::not_found("附件不存在或路径非法", Some("FILE_NOT_FOUND")))?;
    let length = data.len();
    let mut response = Response::new(Body::from(data));
    let headers = response.headers_mut();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_str(&mime).unwrap_or(HeaderValue::from_static("text/plain")));
    headers.insert(header::CONTENT_LENGTH, HeaderValue::from(length));
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("private, max-age=3600"));
    Ok(response)
}

/// Recovery previews need the orchestrator's run inspection, which this stage does not have.
/// Without a managed run in the project folder there is nothing to inspect, and the answer is
/// the empty one the TypeScript kernel gives; otherwise the route says it is not implemented.
async fn recoveries(State(state): State<Shared>, Path(id): Path<String>, headers: HeaderMap) -> ApiResult<Response> {
    let session = session_or_404(&state, &id, None).await?;
    let workspace = session["workspacePath"].as_str().unwrap_or_default().to_string();
    let runs = state.db.call(move |conn| repo::list_managed_runs(conn, Some(&id))).await?;
    if runs_in_workspace(&runs, &workspace).next().is_some() {
        return Err(ApiError::not_implemented());
    }
    if headers.get("x-delivery-view").is_some_and(|v| v == "1") {
        return ok(json!({ "recoveries": [], "deliveries": [] }));
    }
    ok(json!([]))
}

async fn project_insights(State(state): State<Shared>, Path(id): Path<String>) -> ApiResult<Response> {
    let session = session_or_404(&state, &id, None).await?;
    let workspace = session["workspacePath"].as_str().unwrap_or_default().to_string();
    let runs = state.db.call(|conn| repo::list_managed_runs(conn, None)).await?;
    if runs_in_workspace(&runs, &workspace).next().is_some() {
        return Err(ApiError::not_implemented());
    }
    let counts = json!({ "runs": 0, "passed": 0, "merged": 0, "retried": 0, "medianMs": null, "timed": 0 });
    ok(json!({
        "schema": "project-observations-v1",
        "decisions": { "accepted": 0, "declined": 0, "changed": 0, "followed": 0, "diverged": 0, "pending": 0 },
        "excluded": { "unfinished": 0, "incomplete": 0, "handoff": 0 },
        "single": counts,
        "team": counts,
        "profiles": [],
        "matched": [],
        "recent": [],
    }))
}

async fn pending_deliveries(State(state): State<Shared>) -> ApiResult<Response> {
    let found = state
        .db
        .call(|conn| {
            let sessions = repo::list_sessions(conn)?;
            let runs = repo::list_managed_runs(conn, None)?;
            Ok(runs.iter().any(|run| {
                let key = run.get("workspaceKey").filter(|v| !v.is_null()).or_else(|| run.get("workspace"));
                sessions.iter().any(|s| s["id"] == run["sessionId"] && key.is_some_and(|k| *k == s["workspacePath"]))
            }))
        })
        .await?;
    if found {
        return Err(ApiError::not_implemented());
    }
    ok(json!([]))
}

/// This stage has no skill library, so no project has an enabled skill.
async fn enabled_skills(State(state): State<Shared>, Path(id): Path<String>) -> ApiResult<Response> {
    session_or_404(&state, &id, None).await?;
    ok(json!({ "skills": [] }))
}

/// A forced compaction. When there is nothing to fold into the checkpoint the answer is the
/// TypeScript kernel's; writing a checkpoint needs the summarizer, which this stage lacks.
async fn compact(State(state): State<Shared>, Path(id): Path<String>) -> ApiResult<Response> {
    let session = session_or_404(&state, &id, Some("SESSION_NOT_FOUND")).await?;
    let messages = state.db.call(move |conn| repo::list_messages(conn, &id)).await?;
    let total = history::relevant_count(&messages) as i64;
    let keep_recent = (total - 2).clamp(0, 8);
    let summarized = session["summarizedCount"].as_i64().unwrap_or(0);
    let overflow = (total - keep_recent).max(0);
    let previous = summarized.clamp(0, overflow);
    if total > 2 && overflow > previous {
        return Err(ApiError::not_implemented());
    }
    let summary = session["rollingSummary"].as_str().unwrap_or_default();
    ok(json!({
        "compacted": false,
        "totalRelevant": total,
        "summarizedCount": summarized,
        "keepRecent": keep_recent,
        "summaryLength": summary.encode_utf16().count(),
        "rollingSummary": summary,
    }))
}

/// Stops the session's work. This stage runs no workers, so stopping records the event, resets
/// the plan status and announces both, as the TypeScript kernel does once its workers stop.
async fn stop_all(State(state): State<Shared>, Path(id): Path<String>) -> ApiResult<Response> {
    state.orchestrator.cancel_planner(&id);
    let stopped = state
        .db
        .call(move |conn| {
            if repo::get_session(conn, &id)?.is_none() {
                return Ok(None);
            }
            let message = repo::add_message(
                conn,
                repo::NewMessage {
                    session_id: id.clone(),
                    sender_id: "system".into(),
                    sender_name: Some("系统".into()),
                    kind: "SYSTEM_EVENT",
                    content: "已紧急终止当前会话全部活跃执行线程。".into(),
                    attachments: Vec::new(),
                },
            )?;
            let session = repo::set_plan_status(conn, &id, "IDLE")?;
            Ok(Some((message, session)))
        })
        .await?;
    if let Some((message, session)) = stopped {
        state.hub.broadcast(&json!({ "type": "MESSAGE_ADDED", "message": message }));
        let supervisor = session.as_ref().and_then(|s| s["supervisorAgentId"].as_str().map(str::to_string));
        if let Some(session) = session {
            state.hub.broadcast(&json!({ "type": "SESSION_UPDATED", "session": session }));
        }
        let agents = state.agents(supervisor).await?;
        state.hub.broadcast(&json!({ "type": "AGENTS_UPDATED", "agents": agents, "cliStore": state.cli_store() }));
    }
    ok(json!({ "ok": true }))
}

// ---------------------------------------------------------------------------------------------
// Project memories

async fn list_memories(State(state): State<Shared>, Query(query): Q) -> ApiResult<Response> {
    let workspace = query.get("workspacePath").filter(|w| !w.is_empty()).cloned();
    let memories = state.db.call(move |conn| repo::list_memories(conn, workspace.as_deref())).await?;
    ok(json!({ "memories": memories }))
}

fn memory_category(category: Option<String>) -> Option<String> {
    category.map(|c| if ["preference", "architecture", "pitfall", "experience"].contains(&c.as_str()) { c } else { "experience".into() })
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct MemoryRequest {
    id: Option<String>,
    workspace_path: Option<String>,
    rule_summary: Option<String>,
    category: Option<String>,
    pinned: Option<bool>,
}

async fn add_memory(State(state): State<Shared>, headers: HeaderMap, body: Body) -> ApiResult<Response> {
    let bytes = read_body(&headers, body, JSON_BODY_LIMIT).await?;
    let request: MemoryRequest = parse_json(&bytes, "工作区路径与记忆内容不能为空", "INVALID_MEMORY")?;
    let workspace = request.workspace_path.as_deref().map(str::trim).unwrap_or_default().to_string();
    let summary = request.rule_summary.as_deref().map(str::trim).unwrap_or_default().to_string();
    if workspace.is_empty() || summary.is_empty() {
        return Err(ApiError::bad_request("工作区路径与记忆内容不能为空", "INVALID_MEMORY"));
    }
    let input = repo::MemoryInput {
        id: request.id,
        workspace_path: workspace,
        rule_summary: summary,
        category: memory_category(request.category),
        pinned: request.pinned,
    };
    let (memory, memories) = state
        .db
        .call(move |conn| {
            let memory = repo::upsert_memory(conn, input)?;
            let memories = repo::list_memories(conn, memory["workspacePath"].as_str())?;
            Ok((memory, memories))
        })
        .await?;
    state.hub.broadcast(&json!({ "type": "MEMORY_ADDED", "memory": memory }));
    ok(json!({ "memory": memory, "memories": memories }))
}

async fn update_memory(State(state): State<Shared>, Path(id): Path<String>, headers: HeaderMap, body: Body) -> ApiResult<Response> {
    let bytes = read_body(&headers, body, JSON_BODY_LIMIT).await?;
    let found = {
        let id = id.clone();
        state.db.call(move |conn| repo::get_memory(conn, &id)).await?
    };
    let Some(existing) = found else { return Err(ApiError::not_found("记忆条目不存在", Some("MEMORY_NOT_FOUND"))) };
    let request: MemoryRequest = parse_json(&bytes, "无效的记忆更新请求", "INVALID_MEMORY_PATCH")?;
    let input = repo::MemoryInput {
        id: Some(id),
        workspace_path: existing["workspacePath"].as_str().unwrap_or_default().to_string(),
        rule_summary: request
            .rule_summary
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| existing["ruleSummary"].as_str().unwrap_or_default().to_string()),
        category: memory_category(request.category).or_else(|| existing["category"].as_str().map(str::to_string)),
        pinned: request.pinned.or(existing["pinned"].as_bool()),
    };
    let (memory, memories) = state
        .db
        .call(move |conn| {
            let memory = repo::upsert_memory(conn, input)?;
            let memories = repo::list_memories(conn, memory["workspacePath"].as_str())?;
            Ok((memory, memories))
        })
        .await?;
    state.hub.broadcast(&json!({ "type": "MEMORY_ADDED", "memory": memory }));
    ok(json!({ "memory": memory, "memories": memories }))
}

async fn delete_memory(State(state): State<Shared>, Path(id): Path<String>) -> ApiResult<Response> {
    if !state.db.call(move |conn| repo::delete_memory(conn, &id)).await? {
        return Err(ApiError::not_found("记忆条目不存在", Some("MEMORY_NOT_FOUND")));
    }
    ok(json!({ "ok": true }))
}

// ---------------------------------------------------------------------------------------------
// Providers

async fn list_providers(State(state): State<Shared>) -> ApiResult<Response> {
    let secrets = state.secrets.clone();
    let (providers, custom_agents) =
        state.db.call(move |conn| Ok((repo::list_providers(conn, &secrets)?, repo::list_custom_agents(conn)?))).await?;
    ok(json!({ "providers": providers, "customAgents": custom_agents }))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ProviderRequest {
    id: Option<String>,
    name: Option<String>,
    #[serde(rename = "type")]
    kind: Option<String>,
    base_url: Option<String>,
    api_key: Option<String>,
    models: Option<Vec<String>>,
    selected_model: Option<String>,
    is_verified: Option<bool>,
}

async fn announce_providers(state: &Shared) -> ApiResult<(Vec<Value>, Vec<Value>)> {
    let secrets = state.secrets.clone();
    let (providers, custom_agents) =
        state.db.call(move |conn| Ok((repo::list_providers(conn, &secrets)?, repo::list_custom_agents(conn)?))).await?;
    state.hub.broadcast(&json!({ "type": "PROVIDERS_UPDATED", "providers": providers, "customAgents": custom_agents }));
    state.broadcast_agents().await?;
    Ok((providers, custom_agents))
}

async fn save_provider(State(state): State<Shared>, headers: HeaderMap, body: Body) -> ApiResult<Response> {
    let bytes = read_body(&headers, body, JSON_BODY_LIMIT).await?;
    let invalid = || ApiError::bad_request("服务商名称与 Base URL 不能为空", "INVALID_PROVIDER");
    let request: ProviderRequest = parse_json(&bytes, "服务商名称与 Base URL 不能为空", "INVALID_PROVIDER")?;
    let name = request.name.filter(|n| !n.trim().is_empty()).ok_or_else(invalid)?;
    let base_url = request.base_url.filter(|b| !b.trim().is_empty()).ok_or_else(invalid)?;
    let kind = request.kind.unwrap_or_else(|| "openai-compatible".into());
    if !["openai-compatible", "anthropic"].contains(&kind.as_str()) {
        return Err(ApiError::bad_request("服务商协议类型无效", "INVALID_PROVIDER"));
    }
    let input = repo::ProviderInput {
        id: request.id.filter(|i| !i.is_empty()),
        name,
        kind,
        base_url,
        api_key: request.api_key.unwrap_or_default(),
        models: request.models,
        selected_model: request.selected_model.filter(|m| !m.is_empty()),
        is_verified: request.is_verified,
    };
    let secrets = state.secrets.clone();
    let provider = state.db.call(move |conn| repo::upsert_provider(conn, &secrets, input)).await?;
    let (providers, _) = announce_providers(&state).await?;
    ok(json!({ "provider": provider, "providers": providers }))
}

async fn delete_provider(State(state): State<Shared>, Path(id): Path<String>) -> ApiResult<Response> {
    if !state.db.call(move |conn| repo::delete_provider(conn, &id)).await? {
        return Err(ApiError::not_found("服务商不存在", Some("PROVIDER_NOT_FOUND")));
    }
    let (providers, custom_agents) = announce_providers(&state).await?;
    ok(json!({ "ok": true, "providers": providers, "customAgents": custom_agents }))
}

// ---------------------------------------------------------------------------------------------
// Consent for other tools' config files

async fn external_sources(State(state): State<Shared>) -> ApiResult<Response> {
    let grants = state.db.call(|conn| repo::source_grants(conn)).await?;
    ok(json!({ "sources": sources::describe(&state.home, &grants) }))
}

#[derive(Deserialize)]
struct ConsentRequest {
    granted: Value,
}

async fn set_external_source(State(state): State<Shared>, Path(id): Path<String>, headers: HeaderMap, body: Body) -> ApiResult<Response> {
    if !sources::is_source_id(&id) {
        return Err(ApiError::not_found("没有这个来源", Some("EXTERNAL_SOURCE_NOT_FOUND")));
    }
    let bytes = read_body(&headers, body, JSON_BODY_LIMIT).await?;
    let invalid = || ApiError::bad_request("请说明是否同意", "INVALID_EXTERNAL_SOURCE_CONSENT");
    let request: ConsentRequest = serde_json::from_slice(&bytes).map_err(|_| invalid())?;
    let granted = request.granted.as_bool().ok_or_else(invalid)?;
    let grants = state
        .db
        .call(move |conn| {
            repo::set_source_granted(conn, &id, granted)?;
            repo::source_grants(conn)
        })
        .await?;
    ok(json!({ "sources": sources::describe(&state.home, &grants) }))
}
