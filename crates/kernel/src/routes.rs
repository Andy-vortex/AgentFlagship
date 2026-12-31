//! The /api routes this stage serves. Each handler validates its input into a typed request,
//! runs its queries on the database thread and answers with the TypeScript kernel's body.
//! Every route here must be an operation of docs/kernel-contract/openapi.yaml.

use std::collections::HashMap;

use axum::Router;
use axum::body::Body;
use axum::extract::{DefaultBodyLimit, Path, Query, Request, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::Response;
use axum::routing::{get, patch, post, put};
use rusqlite::TransactionBehavior;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::error::{ApiError, ApiResult};
use crate::orchestrator::{skill_use, unattended};
use crate::org::effective::Applied;
use crate::org::supervise;
use crate::server::{JSON_BODY_LIMIT, PROTOCOL_VERSION, Shared, json_response, parse_json, read_body, to_the_end};
use crate::worktree::{Worktrees, deleting};
use crate::{history, logging, repo, uploads, util};

pub mod confirmed;
mod memories;
mod worktree_leftovers;

use confirmed::Confirmed;

type Q = Query<HashMap<String, String>>;

pub fn api(router: Router<Shared>) -> Router<Shared> {
    let router = crate::code_index::routes::routes(crate::workspace_files::routes(crate::workbench::routes(crate::relays::routes(
        crate::provider_routes::routes(crate::settings_routes::routes(router)),
    ))));
    let router = crate::org::routes::routes(crate::local::routes::routes(crate::world::routes::routes(router)));
    let router = crate::schedule::routes::routes(router);
    crate::run_routes::routes(crate::plan_routes::routes(crate::consent::routes(router)))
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
        .route("/api/sessions/{id}/enabled-skills", get(enabled_skills))
        .route("/api/sessions/{id}/compact", post(compact))
        .route("/api/sessions/{id}/stop-all", post(stop_all))
        .route("/api/memories", get(memories::list).post(memories::add))
        .route("/api/memories/{id}", patch(memories::update).delete(memories::delete))
        .route("/api/external-sources", get(memories::external_sources))
        .route("/api/external-sources/{id}", put(memories::set_external_source))
        .route("/api/worktree-leftovers", get(worktree_leftovers::list))
        .route("/api/worktree-leftovers/inspect", post(worktree_leftovers::inspect))
        .route("/api/worktree-leftovers/remove", post(worktree_leftovers::remove))
        .route("/api/worktree-leftovers/strike-out", post(worktree_leftovers::strike_out))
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
                crate::orchestrator::store::read_policy(conn)?,
                repo::routing_providers(conn, &secrets)?,
                Applied::now(conn).ok(),
            ))
        })
        .await?;
    let (summary, mut detail, sessions, providers, custom_agents, memories, path, policy, routing_providers, org) = data;
    crate::orchestrator::exit_confirm::overlay_session(&state, &mut detail);
    let supervisor = summary["supervisorAgentId"].as_str().unwrap_or_default().to_string();
    let agents = state.agents(Some(supervisor.clone())).await?;
    let may_plan = supervise::planners(org.as_ref(), &agents, &supervisor);
    let pool = crate::orchestrator::routing::pool(&supervisor, &agents, &routing_providers, &policy, &may_plan);
    let worker = state.clone();
    let skills = tokio::task::spawn_blocking(move || worker.skills.list_json()).await.map_err(|e| ApiError::internal(e.to_string()))?;
    ok(json!({
        "activeSession": detail,
        "sessions": sessions,
        "agents": agents,
        "cliStore": state.cli_store(),
        "skills": skills,
        "providers": providers,
        "customAgents": custom_agents,
        "memories": memories,
        "workspacePath": path,
        "routingPolicy": policy,
        "routingPool": pool,
    }))
}

async fn agents(State(state): State<Shared>) -> ApiResult<Response> {
    let agents = state.agents(None).await?;
    ok(json!({ "agents": agents, "cliStore": state.cli_store() }))
}

async fn scan_agents(State(state): State<Shared>) -> ApiResult<Response> {
    let store = crate::cli::scan(&state.home).await;
    *state.cli_store.write().unwrap_or_else(|p| p.into_inner()) = store;
    crate::quota::refresh_all(&state).await?;
    tokio::spawn(crate::relays::rescan(state.clone()));
    let agents = state.announce_agents(None).await?;
    ok(json!({ "agents": agents, "cliStore": state.cli_store() }))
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
    // A title that trims to nothing still means the default title, as before; anything else must pass.
    let title = match request.title {
        Some(raw) if !repo::trim_session_title(&raw).is_empty() => Some(checked_title(&raw)?),
        _ => None,
    };
    let windowed = query.get("timeline").is_some_and(|t| t == "1");
    let workspace = state.workspace.clone();
    let first = state.first_installed_cli.clone();
    let worker = state.clone();
    let (summary, mut detail) = state
        .db
        .call(move |conn| {
            let input = repo::NewSession {
                title,
                workspace_path: request.workspace_path,
                supervisor_agent_id: request.supervisor_agent_id,
                require_plan_approval: request.require_plan_approval,
            };
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            supervise::may_take_over(&worker, &tx, None, &input.supervisor(&first))?;
            let summary = repo::create_session(&tx, input, &workspace, &first)?;
            let id = summary["id"].as_str().unwrap_or_default().to_string();
            let cursor = repo::Cursor::default();
            let detail = repo::session_detail(&tx, &id, windowed.then_some(&cursor))?
                .ok_or_else(|| ApiError::internal("created session vanished"))?;
            tx.commit()?;
            Ok((summary, detail))
        })
        .await?;
    crate::orchestrator::exit_confirm::overlay_session(&state, &mut detail);
    state.hub.broadcast(&json!({ "type": "SESSION_UPDATED", "session": summary }));
    Ok(json_response(StatusCode::CREATED, json!({ "session": detail })))
}

/// The trimmed session title, or `400 INVALID_SESSION` saying which rule it breaks.
fn checked_title(raw: &str) -> ApiResult<String> {
    repo::check_session_title(raw).map_err(|message| ApiError::bad_request(message, "INVALID_SESSION"))
}

pub(crate) async fn get_session(State(state): State<Shared>, Path(id): Path<String>, Query(query): Q) -> ApiResult<Response> {
    let windowed = query.get("timeline").is_some_and(|t| t == "1");
    let sid = id.clone();
    let found = state
        .db
        .call(move |conn| {
            let cursor = repo::Cursor::default();
            repo::session_detail(conn, &sid, windowed.then_some(&cursor))
        })
        .await?;
    let Some(mut detail) = found else { return not_there(&state, id).await };
    crate::orchestrator::exit_confirm::overlay_session(&state, &mut detail);
    // Whoever deleted it and did not get the answer must not be told that it was not deleted.
    ok(json!({ "session": detail, "deleting": state.orchestrator.registry().being_deleted(&id) }))
}

/// The conversation is not there (any more). Whoever deleted it and did not get the answer is told here what of its
/// members is there still; `leftUnsure` says why that may not be all.
async fn not_there(state: &Shared, id: String) -> ApiResult<Response> {
    let worktrees = Worktrees::new(&state.data_dir);
    let looked = tokio::task::spawn_blocking(move || worktrees.left_of(&id)).await;
    let (left, unsure) = looked.unwrap_or_else(|e| (Vec::new(), Some(e.to_string())));
    let gone = ApiError::session_not_found();
    let mut body = json!({ "error": gone.message, "code": gone.code, "left": left });
    if let Some(why) = unsure {
        body["leftUnsure"] = json!(why);
    }
    Ok(json_response(StatusCode::NOT_FOUND, body))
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
    let title = request.title.as_deref().map(checked_title).transpose()?;
    let supervisor_changed = request.supervisor_agent_id.is_some();
    let worker = state.clone();
    let updated = state
        .db
        .call(move |conn| {
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            if let Some(path) = &request.workspace_path {
                let current = repo::get_session(&tx, &id)?;
                if current.as_ref().and_then(|s| s["workspacePath"].as_str()) != Some(path.as_str()) {
                    return Err(ApiError::conflict("不可移动原会话，请打开另一个项目或新建会话", None));
                }
            }
            // Only a change of supervisor is asked about (P1): one who may not lead any more does not keep
            // the user from renaming the session.
            if let Some(new) = &request.supervisor_agent_id
                && let Some(session) = repo::get_session(&tx, &id)?
            {
                supervise::may_take_over(&worker, &tx, session["supervisorAgentId"].as_str(), new)?;
            }
            let patch = repo::SessionPatch {
                title,
                workspace_path: request.workspace_path,
                supervisor_agent_id: request.supervisor_agent_id,
                require_plan_approval: request.require_plan_approval,
            };
            let updated = repo::update_session(&tx, &id, patch)?;
            tx.commit()?;
            Ok(updated)
        })
        .await?
        .ok_or_else(ApiError::session_not_found)?;
    state.hub.broadcast(&json!({ "type": "SESSION_UPDATED", "session": updated }));
    if supervisor_changed {
        state.announce_agents_of(updated["id"].as_str().unwrap_or_default()).await?;
    }
    ok(json!({ "session": updated }))
}

/// Goes at once and for good, with the work trees of its members; the window waits before it asks for this. Refused
/// while a member is at work, while an undo of a write-back in it is not over, and when a work tree has something
/// nothing else has: that is told, and it takes the digest of what was told (`?discard=`) to delete it. The work trees
/// go first, one by one: when one that should go does not, the conversation stays too, and the answer says which it was
/// and what is gone. One request at a time: whoever asks meanwhile is told that it is being deleted, not what is there
/// still.
pub(crate) async fn delete_session(State(state): State<Shared>, Path(id): Path<String>, Query(query): Q) -> ApiResult<Response> {
    let sid = id.clone();
    let threads = state
        .db
        .call(move |conn| {
            crate::local::work::free_to_delete(conn, &sid)?;
            repo::get_session(conn, &sid)?.map(|_| repo::members_of(conn, &sid)).transpose()
        })
        .await?;
    let threads = threads.ok_or_else(ApiError::session_not_found)?;
    let Some(alone) = state.orchestrator.registry().begin_deleting(&id) else {
        return Err(ApiError::conflict("这段对话正在删，上一次还没有做完", Some("SESSION_BEING_DELETED")));
    };
    nobody_at_work(&state, &id)?;
    let worktrees = Worktrees::new(&state.data_dir);
    let blind = |why: String| {
        let dir = worktrees.base().join(&id);
        logging::warn("WORKTREE", "对话没有删，成员的文件夹看不了", json!({ "path": dir.to_string_lossy(), "why": why }));
        ApiError::conflict(deleting::cannot_tell(&dir, &why), Some("SESSION_FOLDERS_STAY"))
    };
    let left = worktrees.left_by(&id).await.map_err(blind)?;
    let (seen, discard) = (deleting::seen(&left), query.get("discard"));
    if left.iter().any(|l| l.asks()) && discard != Some(&seen) {
        return Ok(json_response(StatusCode::CONFLICT, has_work(&left, &threads, &seen, discard.is_some())));
    }
    let mut stays = deleting::still_there(&left);
    // The user said yes just now: to what was seen in each folder, and to nothing else.
    let yes = |l: deleting::Left| {
        let yes = if let deleting::Fate::Seen(seen) = &l.fate { Confirmed::to_what_was_seen(seen) } else { None };
        (l, yes)
    };
    let agreed: Vec<_> = left.into_iter().map(yes).collect();
    to_the_end(async move {
        let _alone = alone;
        // One may have begun while the folders were looked through.
        nobody_at_work(&state, &id)?;
        let sid = id.clone();
        state.db.call(move |conn| crate::local::work::free_to_delete(conn, &sid)).await?;
        let given = worktrees.give_up(&id, &agreed).await;
        if let Some(why) = given.refusal() {
            return Err(ApiError::conflict(why, Some("SESSION_FOLDERS_STAY")));
        }
        stays.extend(given.stays(worktrees.list_of_leftovers().path()));
        // A run may have begun meanwhile.
        nobody_at_work(&state, &id).map_err(|mut busy| {
            if !given.gone.is_empty() {
                busy.message.push_str(&format!("；但有 {} 个成员的工作文件夹在这之前已经删掉了", given.gone.len()));
            }
            busy
        })?;
        let (st, target) = (state.clone(), id.clone());
        let gone_count = given.gone.len();
        let (deleted, waited) = state
            .db
            .call(move |conn| {
                let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
                crate::local::work::free_to_delete(&tx, &target).map_err(|mut open| {
                    if gone_count > 0 {
                        open.message.push_str(&format!("；但有 {gone_count} 个成员的工作文件夹在这之前已经删掉了"));
                    }
                    open
                })?;
                let waited = unattended::named(&tx, Some(&target))?;
                let deleted = repo::delete_session(&tx, &target)?;
                if deleted {
                    repo::forget_draft(&tx, &target)?;
                }
                tx.commit()?;
                if deleted {
                    // The due sentences that waited in it are gone with it, and nobody waits with them any more.
                    unattended::stand(&st, conn, &waited);
                }
                Ok((deleted, waited))
            })
            .await?;
        if !deleted {
            return Err(ApiError::session_not_found());
        }
        if let Some(one) = waited.into_iter().next() {
            // It is deleted, told or not: its files go as well.
            let _ = state.announce_agents(Some(one)).await;
        }
        if !id.is_empty() && !id.contains('/') && !id.contains('\\') && !id.contains("..") {
            let dir = state.data_dir.join("uploads").join(&id);
            tokio::spawn(async move {
                if let Err(error) = tokio::fs::remove_dir_all(&dir).await
                    && error.kind() != std::io::ErrorKind::NotFound
                {
                    logging::warn("HTTP", "删除会话附件目录失败", json!({ "error": error.to_string() }));
                }
            });
        }
        ok(json!({ "ok": true, "stays": stays }))
    })
    .await?
}

/// Its work tree is not taken from under a member that writes there.
fn nobody_at_work(state: &Shared, session: &str) -> ApiResult<()> {
    if state.orchestrator.registry().at_work(session) {
        return Err(ApiError::conflict("还有成员在干活，或者这一轮还没结束，这段对话没有删", Some("SESSION_AT_WORK")));
    }
    Ok(())
}

/// What the user is asked before the conversation goes: which member left what where.
fn has_work(left: &[deleting::Left], threads: &[Value], seen: &str, changed: bool) -> Value {
    let members: Vec<Value> = left
        .iter()
        .filter(|l| l.asks())
        .map(|l| {
            let name = l.name();
            // `<thread>`, or `<thread>-r2` … when the first folder was taken.
            let of =
                |t: &&Value| t["id"].as_str().is_some_and(|id| name.strip_prefix(id).is_some_and(|r| r.is_empty() || r.starts_with("-r")));
            let thread = threads.iter().find(of).unwrap_or(&Value::Null);
            let word = |key: &str| thread[key].as_str().unwrap_or_default();
            json!({ "thread": name, "name": word("agentName"), "title": word("title"), "path": l.path.to_string_lossy(),
                "goes": l.goes, "unclear": l.unclear, "stays": l.staying(), "whole": l.whole() })
        })
        .collect();
    let error = if changed {
        "你看过以后，成员留下的东西又变了，没有删"
    } else if left.iter().any(|l| !l.whole()) {
        "有的成员文件夹没能看全，里面可能有别处没有的成果，没有删"
    } else {
        "成员的工作树里有别处没有的成果，没有删"
    };
    json!({ "error": error, "code": "SESSION_HAS_WORK", "seen": seen, "changed": changed, "members": members })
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
    shown: Option<String>,
}

/// `handleUserMessage`: stores the user's message, announces it and plans it in the background
/// (failures are `ERROR` events).
async fn send_message(State(state): State<Shared>, Path(id): Path<String>, headers: HeaderMap, body: Body) -> ApiResult<Response> {
    let bytes = read_body(&headers, body, JSON_BODY_LIMIT).await?;
    let request: SendMessageRequest = parse_json(&bytes, "消息内容不能为空", "INVALID_MESSAGE")?;
    let Some(content) = request.content.clone().filter(|c| !c.trim().is_empty()) else {
        return Err(ApiError::bad_request("消息内容不能为空", "INVALID_MESSAGE"));
    };
    to_the_end(take_message(state, id, request, content)).await?
}

async fn take_message(state: Shared, id: String, request: SendMessageRequest, content: String) -> ApiResult<Response> {
    let session = session_or_404(&state, &id, Some("SESSION_NOT_FOUND")).await?;
    let workspace = session["workspacePath"].as_str().unwrap_or_default().to_string();
    if let Some(name) = skill_use::requested_name(request.skill_name.as_deref(), &content) {
        let skills = skill_use::project_skills(&state, &workspace).await;
        if skill_use::match_skill(&skills, "", Some(&name)).is_none() {
            return Err(ApiError::conflict("本项目未启用该技能，请在 Skill / MCP 核对授权。", None));
        }
    }
    let supervisor = session["supervisorAgentId"].as_str().map(str::to_string);
    let agents = state.agents(supervisor).await?;
    let parsed = crate::orchestrator::intent::parse(
        &crate::orchestrator::intent::Request {
            content: &content,
            skill_name: request.skill_name.as_deref(),
            target_agent_id: request.target_agent_id.as_deref(),
            thinking_mode: request.thinking_mode.as_deref(),
            disable_prerequisites: request.disable_prerequisites.unwrap_or(false),
            attachment_count: request.attachment_ids.as_ref().map_or(0, Vec::len),
        },
        &agents,
    );
    let session_id = id.clone();
    let directive = crate::orchestrator::plans::UserRequest {
        content: content.clone(),
        skill_name: request.skill_name.clone(),
        target_agent_id: request.target_agent_id.clone(),
        thinking_mode: request.thinking_mode.clone(),
        disable_prerequisites: request.disable_prerequisites.unwrap_or(false),
        shown: request.shown.clone(),
        scheduled: false,
        started_by_user: false,
    };
    let skill_used = parsed.explicit_skill_name.clone();
    let (message, attachments) = state
        .db
        .call(move |conn| {
            repo::require_session(conn, &id)?;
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
                    skill_used,
                    source: None,
                },
            )?;
            Ok((message, attachments))
        })
        .await?;
    begin_turn(&state, session_id, directive, attachments, &message, !parsed.plan_only && !parsed.confirm_plan);
    Ok(json_response(StatusCode::CREATED, json!({ "message": message })))
}

/// Announces a stored user message and plans it in the background: the one way in for a message the
/// user typed and for one a scheduled task says for them (`schedule::tick`).
pub(crate) fn begin_turn(
    state: &Shared,
    session_id: String,
    directive: crate::orchestrator::plans::UserRequest,
    attachments: Vec<Value>,
    message: &Value,
    refresh_summary: bool,
) {
    state.hub.broadcast(&json!({ "type": "MESSAGE_ADDED", "message": message }));
    if refresh_summary {
        // `maybeRefreshSessionRollingSummary`: a background checkpoint refresh.
        let (state, sid, unattended) = (state.clone(), session_id.clone(), directive.scheduled);
        tokio::spawn(async move {
            crate::orchestrator::compact::compact_session(&state, &sid, false, unattended).await;
        });
    }
    let message_id = message["id"].as_str().unwrap_or_default().to_string();
    crate::orchestrator::plans::spawn_directive(state.clone(), session_id, directive, attachments, message_id);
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

/// Skills a project enabled through a plugin grant (plugin-registry.ts `allowedSkill`), with
/// their content left out.
async fn enabled_skills(State(state): State<Shared>, Path(id): Path<String>) -> ApiResult<Response> {
    let session = session_or_404(&state, &id, None).await?;
    let workspace = session["workspacePath"].as_str().unwrap_or_default().to_string();
    let skills = state.skills.list(Some(std::path::Path::new(&workspace)));
    let granted = state.db.call(move |conn| crate::orchestrator::plugins::granted_skills(conn, &workspace, skills)).await?;
    let list: Vec<Value> = granted
        .iter()
        .filter(|s| s.enabled)
        .map(|s| {
            let mut v = s.to_json();
            v["content"] = json!("");
            v
        })
        .collect();
    let mut response = json_response(StatusCode::OK, json!({ "skills": list }));
    response.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    Ok(response)
}

/// A forced compaction (`compactSessionHistory({ force: true })`).
async fn compact(State(state): State<Shared>, Path(id): Path<String>) -> ApiResult<Response> {
    to_the_end(forced_compaction(state, id)).await?
}

async fn forced_compaction(state: Shared, id: String) -> ApiResult<Response> {
    session_or_404(&state, &id, Some("SESSION_NOT_FOUND")).await?;
    ok(crate::orchestrator::compact::compact_session(&state, &id, true, false).await.to_json())
}

/// `stopAll`: cancels the session's planning and runs and stops their workers. The event and the plan
/// status are stored and announced by `late::stop`, now or as soon as the database takes them; the answer
/// says which of the two.
async fn stop_all(State(state): State<Shared>, Path(id): Path<String>) -> ApiResult<Response> {
    to_the_end(stop_session(state, id)).await?
}

async fn stop_session(state: Shared, id: String) -> ApiResult<Response> {
    let halted = crate::orchestrator::control::stop_session(&state, &id).await?;
    if let Some(told) = halted.told() {
        return Err(ApiError::conflict(told, Some("ALREADY_MERGED")));
    }
    if halted.stored || !halted.stopped {
        return ok(json!({ "ok": true }));
    }
    // Said now and not stored: what is stored later says that it was stopped.
    let told =
        "正在停止：成员已经叫停，不会再往下做，也不会合入。数据库现在写不进去，多半是正被别的程序占着；等它空出来，这里会补上停止的记录。";
    let message = repo::message_value(repo::NewMessage {
        session_id: id,
        sender_id: "system".into(),
        sender_name: Some("系统".into()),
        kind: "SYSTEM_EVENT",
        content: told.into(),
        attachments: Vec::new(),
        skill_used: None,
        source: None,
    });
    state.hub.broadcast(&json!({ "type": "MESSAGE_ADDED", "message": message }));
    ok(json!({ "ok": true, "stopping": true, "message": told }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    /// Polls `handler` once while the database stands still, drops it as axum does when the client goes
    /// away, and lets the database go on.
    async fn client_gone(state: &Shared, handler: impl Future<Output = ApiResult<Response>>) {
        let (go, wait) = mpsc::channel::<()>();
        let (standing, stands) = tokio::sync::oneshot::channel();
        let blocked = state.clone();
        let blocker = tokio::spawn(async move {
            blocked
                .db
                .call(move |_| {
                    let _ = standing.send(());
                    let _ = wait.recv();
                    Ok(())
                })
                .await
        });
        stands.await.unwrap();
        {
            let mut handler = std::pin::pin!(handler);
            let once = std::future::poll_fn(|cx| std::task::Poll::Ready(handler.as_mut().poll(cx).is_pending()));
            assert!(once.await);
        }
        go.send(()).unwrap();
        blocker.await.unwrap().unwrap();
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_message_and_a_stop_go_through_after_their_window_closed() {
        let (_data, state) = crate::orchestrator::exit_confirm::test_state("routes-client-gone");
        let session = state
            .db
            .call(|conn| {
                let new = repo::NewSession { title: None, workspace_path: None, supervisor_agent_id: None, require_plan_approval: None };
                repo::create_session(conn, new, "/work", "claude")
            })
            .await
            .unwrap();
        let id = session["id"].as_str().unwrap().to_string();
        let mut events = state.hub.tap_for_test();
        let mut told = async |text: &str| {
            let wait = async {
                while let Some(event) = events.recv().await {
                    if event["type"] == "MESSAGE_ADDED" && event["message"]["content"].as_str().is_some_and(|c| c.contains(text)) {
                        return true;
                    }
                }
                false
            };
            tokio::time::timeout(std::time::Duration::from_secs(30), wait).await.unwrap_or(false)
        };
        crate::orchestrator::control::insert_open_run_for_test(&state, &id, "run-client-gone");
        client_gone(&state, stop_all(State(state.clone()), Path(id.clone()))).await;
        assert!(told("已紧急终止").await, "the stop ended halfway");
        let body = Body::from(json!({ "content": "窗口关了也要记下" }).to_string());
        client_gone(&state, send_message(State(state.clone()), Path(id.clone()), HeaderMap::new(), body)).await;
        assert!(told("窗口关了也要记下").await, "the message was lost");
        state.orchestrator.cancel_planner(&id);
    }

    /// The database is busy: a stale working session (nothing active in memory) still does not fail,
    /// resets to IDLE once unlocked, and writes no "已紧急终止" message.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_stop_never_fails_for_a_busy_database() {
        let (data, state) = crate::orchestrator::exit_confirm::test_state("routes-stop-busy");
        let start = |conn: &mut rusqlite::Connection| {
            conn.busy_timeout(std::time::Duration::ZERO)?;
            let new = repo::NewSession { title: None, workspace_path: None, supervisor_agent_id: None, require_plan_approval: None };
            let id = repo::create_session(conn, new, "/work", "claude")?["id"].as_str().unwrap().to_string();
            conn.execute("UPDATE sessions SET plan_status = 'PLANNING' WHERE id = ?", [&id])?;
            Ok(id)
        };
        let id = state.db.call(start).await.unwrap();
        let read = async || {
            let sid = id.clone();
            state.db.call(move |conn| Ok((repo::list_messages(conn, &sid)?, repo::get_session(conn, &sid)?.unwrap()))).await.unwrap()
        };
        let mut events = state.hub.tap_for_test();
        let other = crate::db::open_database(&data).unwrap().conn;
        other.execute_batch("BEGIN IMMEDIATE").unwrap();
        let answer = stop_all(State(state.clone()), Path(id.clone())).await.unwrap_or_else(|e| panic!("{}: {}", e.status, e.message));
        let status = answer.status();
        let body: Value = serde_json::from_slice(&axum::body::to_bytes(answer.into_body(), 1 << 16).await.unwrap()).unwrap();
        assert_eq!((status.as_u16(), &body["ok"], &body["stopping"]), (200, &json!(true), &Value::Null));
        assert!(body.get("message").is_none(), "silent idle reset while busy must not emit false stopping message: {body}");
        while let Ok(ev) = events.try_recv() {
            assert_ne!(ev["type"], "MESSAGE_ADDED", "silent idle reset while busy must emit no MESSAGE_ADDED: {ev}");
        }
        assert_eq!((read().await.0.len(), &read().await.1["planStatus"]), (0, &json!("PLANNING")));
        other.execute_batch("COMMIT").unwrap();
        let reset = async {
            while let Some(ev) = events.recv().await {
                if ev["type"] == "SESSION_UPDATED" && ev["session"]["id"] == id && ev["session"]["planStatus"] == "IDLE" {
                    return;
                }
            }
        };
        tokio::time::timeout(std::time::Duration::from_secs(30), reset).await.expect("stale PLANNING was not reset to IDLE");
        let (all, session) = read().await;
        assert_eq!((all.len(), &session["planStatus"]), (0, &json!("IDLE")), "{all:?}");
    }

    /// The database is busy with an active run: the click counts, the answer says what is still missing,
    /// and both the stop message and IDLE status are stored later.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_stop_with_active_run_never_fails_for_a_busy_database() {
        let (data, state) = crate::orchestrator::exit_confirm::test_state("routes-stop-busy-run");
        let start = |conn: &mut rusqlite::Connection| {
            conn.busy_timeout(std::time::Duration::ZERO)?;
            let new = repo::NewSession { title: None, workspace_path: None, supervisor_agent_id: None, require_plan_approval: None };
            let id = repo::create_session(conn, new, "/work", "claude")?["id"].as_str().unwrap().to_string();
            conn.execute("UPDATE sessions SET plan_status = 'PLANNING' WHERE id = ?", [&id])?;
            Ok(id)
        };
        let id = state.db.call(start).await.unwrap();
        crate::orchestrator::control::insert_open_run_for_test(&state, &id, "run-stop-busy");
        let read = async || {
            let sid = id.clone();
            state.db.call(move |conn| Ok((repo::list_messages(conn, &sid)?, repo::get_session(conn, &sid)?.unwrap()))).await.unwrap()
        };
        let mut events = state.hub.tap_for_test();
        let other = crate::db::open_database(&data).unwrap().conn;
        other.execute_batch("BEGIN IMMEDIATE").unwrap();
        let answer = stop_all(State(state.clone()), Path(id.clone())).await.unwrap_or_else(|e| panic!("{}: {}", e.status, e.message));
        let status = answer.status();
        let body: Value = serde_json::from_slice(&axum::body::to_bytes(answer.into_body(), 1 << 16).await.unwrap()).unwrap();
        assert_eq!((status.as_u16(), &body["ok"], &body["stopping"]), (200, &json!(true), &json!(true)));
        assert!(body["message"].as_str().unwrap().starts_with("正在停止"), "{body}");
        let mut said = vec![];
        while let Ok(event) = events.try_recv() {
            said.push(event["message"]["content"].clone());
        }
        assert_eq!(said, [body["message"].clone()], "the window is told the same, and nothing that is not so yet");
        assert_eq!((read().await.0.len(), &read().await.1["planStatus"]), (0, &json!("PLANNING")));
        other.execute_batch("COMMIT").unwrap();
        let stored = async {
            while events.recv().await.unwrap()["message"]["content"] != "已紧急终止当前会话全部活跃执行线程。" {}
        };
        tokio::time::timeout(std::time::Duration::from_secs(30), stored).await.expect("the stop is not stored");
        let (all, session) = read().await;
        assert_eq!((all.len(), &session["planStatus"]), (1, &json!("IDLE")), "{all:?}");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_compaction_goes_through_after_its_window_closed() {
        let (_data, state) = crate::orchestrator::exit_confirm::test_state("routes-compact-gone");
        let id = state
            .db
            .call(|conn| {
                let new = repo::NewSession { title: None, workspace_path: None, supervisor_agent_id: None, require_plan_approval: None };
                let id = repo::create_session(conn, new, "/work", "nobody")?["id"].as_str().unwrap().to_string();
                for n in 0..4 {
                    crate::orchestrator::store::add_message(conn, &id, ("user", "指挥官"), "USER_TEXT", &format!("第 {n} 个要求"))?;
                }
                Ok(id)
            })
            .await
            .unwrap();
        client_gone(&state, compact(State(state.clone()), Path(id.clone()))).await;
        let kept = async {
            loop {
                let sid = id.clone();
                let session = state.db.call(move |conn| repo::get_session(conn, &sid)).await.unwrap().unwrap();
                if session["rollingSummary"].as_str().is_some_and(|text| text.contains("个要求")) {
                    return;
                }
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
        };
        tokio::time::timeout(std::time::Duration::from_secs(30), kept).await.expect("the compaction ended halfway");
    }
}
