//! `/api/repo/*` (server.ts): index status and build, the project skeleton, symbol search,
//! symbol bodies, references, the blueprint and the task context pack. Every route first checks
//! that a named `workspacePath` (query, or the JSON body of a POST) is a project the kernel has
//! open, comparing real paths, as the TypeScript middleware does.

use std::collections::HashMap;

use axum::Router;
use axum::body::Body;
use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use serde_json::{Value, json};

use super::{blueprint, pack, query};
use crate::error::{ApiError, ApiResult};
use crate::repo;
use crate::server::{JSON_BODY_LIMIT, Shared, read_body};

type Params = Query<HashMap<String, String>>;

pub fn routes(router: Router<Shared>) -> Router<Shared> {
    router
        .route("/api/repo/status", get(status))
        .route("/api/repo/index", post(index))
        .route("/api/repo/map", get(map))
        .route("/api/repo/symbols/search", get(search))
        .route("/api/repo/symbol/body", get(body))
        .route("/api/repo/references", get(references))
        .route("/api/repo/blueprint", get(blueprint_route))
        .route("/api/repo/context-pack", post(context_pack))
}

/// `canonicalPath`: the real path when it exists, otherwise the lexically resolved one.
fn canonical(path: &str) -> String {
    std::fs::canonicalize(path).map(|p| p.to_string_lossy().into_owned()).unwrap_or_else(|_| super::normalize_root(path))
}

/// The `/api/repo/*` middleware: a named project must be the default one or a session's.
async fn guard(state: &Shared, requested: &[Option<&str>]) -> ApiResult<()> {
    let wanted: Vec<String> = requested.iter().flatten().map(|v| v.trim()).filter(|v| !v.is_empty()).map(str::to_string).collect();
    if wanted.is_empty() {
        return Ok(());
    }
    let sessions = state.db.call(|conn| repo::list_sessions(conn)).await?;
    let mut known: Vec<String> = vec![state.workspace.clone()];
    known.extend(sessions.iter().filter_map(|s| s["workspacePath"].as_str()).filter(|p| !p.is_empty()).map(str::to_string));
    let known: Vec<String> = known.iter().map(|k| canonical(k)).collect();
    for value in wanted {
        if !known.contains(&canonical(&value)) {
            return Err(ApiError::new(StatusCode::FORBIDDEN, "只能访问已打开的项目目录", Some("WORKSPACE_FORBIDDEN")));
        }
    }
    Ok(())
}

/// `resolveRepoTargetWorkspace` followed by the orchestrator's `resolveWorkspacePath`.
async fn target(state: &Shared, session: Option<&str>, explicit: Option<&str>) -> ApiResult<String> {
    if let Some(path) = explicit.map(str::trim).filter(|p| !p.is_empty()) {
        return Ok(super::normalize_root(path));
    }
    let (root, _) = crate::workspace_files::root_for(state, session.map(str::to_string), None).await?;
    if root.trim().is_empty() {
        let first = state.db.call(|conn| repo::list_sessions(conn)).await?.into_iter().next();
        if let Some(path) = first.as_ref().and_then(|s| s["workspacePath"].as_str()).filter(|p| !p.is_empty()) {
            return Ok(super::normalize_root(path));
        }
        return Ok(std::env::current_dir().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default());
    }
    Ok(super::normalize_root(root.trim()))
}

fn q<'a>(params: &'a HashMap<String, String>, key: &str) -> Option<&'a str> {
    params.get(key).map(String::as_str)
}

/// `Number(raw ?? fallback)`, with the fallback for anything not finite.
fn number(params: &HashMap<String, String>, key: &str, fallback: f64) -> f64 {
    match params.get(key) {
        None => fallback,
        Some(raw) => Some(repo::js_string_number(raw)).filter(|n| n.is_finite()).unwrap_or(fallback),
    }
}

/// An optional finite number (`startRaw !== undefined && Number.isFinite(Number(startRaw))`).
fn optional_number(params: &HashMap<String, String>, key: &str) -> Option<f64> {
    params.get(key).map(|raw| repo::js_string_number(raw)).filter(|n| n.is_finite())
}

fn ok(value: Value) -> Response {
    axum::Json(value).into_response()
}

async fn status(State(state): State<Shared>, Query(p): Params) -> ApiResult<Response> {
    guard(&state, &[q(&p, "workspacePath")]).await?;
    let root = target(&state, q(&p, "sessionId"), q(&p, "workspacePath")).await?;
    let (version, stats) = state
        .db
        .call(move |conn| Ok((crate::db::user_version(conn)?, super::store::stats(&super::store::View::open(conn, &root)?)?)))
        .await?;
    Ok(ok(json!({"schemaVersion": version, "stats": stats})))
}

/// JavaScript truthiness of a JSON value.
fn truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_some_and(|x| x != 0.0 && !x.is_nan()),
        Value::String(s) => !s.is_empty(),
        _ => true,
    }
}

async fn json_body(headers: &HeaderMap, body: Body) -> ApiResult<Option<Value>> {
    let raw = read_body(headers, body, JSON_BODY_LIMIT).await?;
    Ok(serde_json::from_slice::<Value>(&raw).ok())
}

fn body_str<'a>(body: &'a Option<Value>, key: &str) -> Option<&'a str> {
    body.as_ref().and_then(|b| b.get(key)).and_then(Value::as_str)
}

async fn index(State(state): State<Shared>, Query(p): Params, headers: HeaderMap, body: Body) -> ApiResult<Response> {
    let body = json_body(&headers, body).await?;
    guard(&state, &[q(&p, "workspacePath"), body_str(&body, "workspacePath")]).await?;
    let session = body_str(&body, "sessionId").or(q(&p, "sessionId"));
    let explicit = body_str(&body, "workspacePath").or(q(&p, "workspacePath"));
    let root = target(&state, session, explicit).await?;
    let force = body.as_ref().and_then(|b| b.get("force")).is_some_and(truthy);
    let result = super::index(&state, &root, force).await?;
    let version = state.db.call(|conn| Ok(crate::db::user_version(conn)?)).await?;
    let mut out = serde_json::Map::new();
    out.insert("schemaVersion".into(), json!(version));
    if let Value::Object(fields) = result {
        out.extend(fields);
    }
    Ok(ok(Value::Object(out)))
}

async fn map(State(state): State<Shared>, Query(p): Params) -> ApiResult<Response> {
    guard(&state, &[q(&p, "workspacePath")]).await?;
    let root = target(&state, q(&p, "sessionId"), q(&p, "workspacePath")).await?;
    let opts = query::MapOptions {
        focus_dir: q(&p, "focusDir").map(str::to_string),
        query: q(&p, "query").map(str::to_string),
        max_chars: number(&p, "maxChars", 6000.0),
        max_files: 45.0,
        target_files: Vec::new(),
    };
    Ok(ok(query::repo_map(&state, &root, opts).await?))
}

async fn search(State(state): State<Shared>, Query(p): Params) -> ApiResult<Response> {
    guard(&state, &[q(&p, "workspacePath")]).await?;
    let text = q(&p, "q").unwrap_or_default().trim().to_string();
    if text.is_empty() {
        return Err(ApiError::bad_request("缺少查询关键词参数 q", "MISSING_QUERY"));
    }
    let root = target(&state, q(&p, "sessionId"), q(&p, "workspacePath")).await?;
    let limit = number(&p, "limit", 15.0);
    let kind = q(&p, "kind").map(str::to_string);
    let prefix = q(&p, "filePrefix").map(str::to_string);
    Ok(ok(query::find_symbol(&state, &root, text, kind, prefix, limit).await?))
}

async fn body(State(state): State<Shared>, Query(p): Params) -> ApiResult<Response> {
    guard(&state, &[q(&p, "workspacePath")]).await?;
    let file = q(&p, "file").unwrap_or_default().trim().to_string();
    if file.is_empty() {
        return Err(ApiError::bad_request("缺少文件路径参数 file", "MISSING_FILE"));
    }
    let root = target(&state, q(&p, "sessionId"), q(&p, "workspacePath")).await?;
    let opts = query::BodyOptions {
        file,
        symbol: q(&p, "symbol").map(str::to_string),
        start_line: optional_number(&p, "startLine"),
        end_line: optional_number(&p, "endLine"),
        context_lines: optional_number(&p, "contextLines"),
    };
    let result = query::symbol_body(&state, &root, opts).await?;
    if result["found"] != json!(true) {
        let error = result["error"].as_str().filter(|e| !e.is_empty()).unwrap_or("未找到目标源码片段").to_string();
        let status = if error.contains("禁止") { StatusCode::FORBIDDEN } else { StatusCode::NOT_FOUND };
        return Err(ApiError::new(status, error, Some("SYMBOL_NOT_FOUND")));
    }
    Ok(ok(result))
}

async fn references(State(state): State<Shared>, Query(p): Params) -> ApiResult<Response> {
    guard(&state, &[q(&p, "workspacePath")]).await?;
    let symbol = q(&p, "symbol").unwrap_or_default().trim().to_string();
    if symbol.is_empty() {
        return Err(ApiError::bad_request("缺少符号名称参数 symbol", "MISSING_SYMBOL"));
    }
    let root = target(&state, q(&p, "sessionId"), q(&p, "workspacePath")).await?;
    let limit = number(&p, "limit", 30.0);
    Ok(ok(query::references(&state, &root, &symbol, limit).await?))
}

async fn blueprint_route(State(state): State<Shared>, Query(p): Params) -> ApiResult<Response> {
    guard(&state, &[q(&p, "workspacePath")]).await?;
    let root = target(&state, q(&p, "sessionId"), q(&p, "workspacePath")).await?;
    let force = q(&p, "force") == Some("true");
    Ok(ok(blueprint::get_or_build(&state, &root, force).await?))
}

fn strings(v: Option<&Value>) -> Option<Vec<String>> {
    v.and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect())
}

async fn context_pack(State(state): State<Shared>, Query(p): Params, headers: HeaderMap, body: Body) -> ApiResult<Response> {
    let body = json_body(&headers, body).await?;
    guard(&state, &[q(&p, "workspacePath"), body_str(&body, "workspacePath")]).await?;
    let title = body_str(&body, "taskTitle").map(str::trim).filter(|t| !t.is_empty()).map(str::to_string);
    let (Some(fields), Some(title)) = (body.as_ref().filter(|b| b.is_object()), title) else {
        return Err(ApiError::bad_request("缺少任务标题 taskTitle", "MISSING_TASK_TITLE"));
    };
    // `resolveActiveSession`: the named session, else the shown one, else the default one.
    let requested = fields["sessionId"].as_str().filter(|s| !s.is_empty()).map(str::to_string);
    let (workspace, first) = (state.workspace.clone(), state.first_installed_cli.clone());
    let session = state
        .db
        .call(move |conn| {
            if let Some(found) = requested.as_deref().map(|id| repo::get_session(conn, id)).transpose()?.flatten() {
                return Ok(found);
            }
            match repo::active_session(conn)? {
                Some(active) => Ok(active),
                None => repo::ensure_default_session(conn, &workspace, &first),
            }
        })
        .await?;
    let session_path = session["workspacePath"].as_str().unwrap_or_default();
    let requested_path = match fields.get("workspacePath") {
        Some(Value::String(path)) => path.clone(),
        _ => session_path.to_string(),
    };
    let workspace =
        if requested_path.trim().is_empty() { target(&state, None, None).await? } else { super::normalize_root(requested_path.trim()) };
    let input = pack::PackInput {
        session_id: session["id"].as_str().unwrap_or_default().to_string(),
        thread_id: fields["threadId"].as_str().map(str::to_string),
        workspace,
        task_title: title,
        execution_spec: fields["executionSpec"].as_str().unwrap_or_default().to_string(),
        target_files: strings(fields.get("targetFiles")).unwrap_or_default(),
        sibling_files: strings(fields.get("siblingTargetFiles")).unwrap_or_default(),
        max_chars: match &fields["maxChars"] {
            Value::Number(n) => n.as_f64(),
            Value::String(s) => Some(repo::js_string_number(s)),
            _ => None,
        },
    };
    Ok(ok(pack::build(&state, input).await?))
}
