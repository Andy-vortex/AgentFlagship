//! Routes of the skill library, token telemetry, the 3D office settings and the recent kernel
//! log (server.ts).

use std::collections::HashMap;

use axum::Router;
use axum::body::Body;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::{delete, get, post};
use serde_json::{Value, json};

use crate::error::{ApiError, ApiResult};
use crate::server::{JSON_BODY_LIMIT, Shared, json_response, read_body};
use crate::{repo, util};

pub fn routes(router: Router<Shared>) -> Router<Shared> {
    router
        .route("/api/skills", get(list_skills).post(save_skill))
        .route("/api/skills/import", post(import_skill))
        .route("/api/skills/{id}", delete(delete_skill))
        .route("/api/telemetry/token-efficiency", get(token_efficiency))
        .route("/api/office3d/diy-config", get(office3d).put(save_office3d))
        .route("/api/logs/recent", get(recent_logs))
}

fn ok(value: Value) -> ApiResult<Response> {
    Ok(json_response(StatusCode::OK, value))
}

async fn body_json(headers: &HeaderMap, body: Body) -> ApiResult<Value> {
    let bytes = read_body(headers, body, JSON_BODY_LIMIT).await?;
    Ok(serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

fn blocking_error(error: tokio::task::JoinError) -> ApiError {
    ApiError::internal(format!("blocking task: {error}"))
}

/// Runs a library change off the async threads and announces the new list.
async fn change_skills<F>(state: &Shared, change: F) -> ApiResult<Value>
where
    F: FnOnce(&crate::skills::Library) -> ApiResult<Value> + Send + 'static,
{
    let worker = state.clone();
    let (answer, skills) = tokio::task::spawn_blocking(move || {
        let answer = change(&worker.skills)?;
        Ok::<_, ApiError>((answer, worker.skills.list_json()))
    })
    .await
    .map_err(blocking_error)??;
    state.hub.broadcast(&json!({ "type": "SKILLS_UPDATED", "skills": skills }));
    let mut answer = answer;
    answer["skills"] = skills;
    Ok(answer)
}

async fn list_skills(State(state): State<Shared>) -> ApiResult<Response> {
    let worker = state.clone();
    let skills = tokio::task::spawn_blocking(move || worker.skills.list_json()).await.map_err(blocking_error)?;
    ok(json!({ "skills": skills }))
}

async fn save_skill(State(state): State<Shared>, headers: HeaderMap, body: Body) -> ApiResult<Response> {
    let body = body_json(&headers, body).await?;
    let named = body.get("name").and_then(Value::as_str).is_some_and(|n| !n.trim().is_empty());
    if !named || !body.get("content").is_some_and(Value::is_string) {
        return Err(ApiError::bad_request("技能名称和内容不能为空", "INVALID_SKILL"));
    }
    let answer = change_skills(&state, move |library| Ok(json!({ "skill": library.upsert(&body, util::now_ms())?.to_json() }))).await?;
    ok(answer)
}

async fn import_skill(State(state): State<Shared>, headers: HeaderMap, body: Body) -> ApiResult<Response> {
    let body = body_json(&headers, body).await?;
    let named = body.get("filename").and_then(Value::as_str).is_some_and(|n| !n.trim().is_empty());
    if !named || !body.get("content").is_some_and(Value::is_string) {
        return Err(ApiError::bad_request("请提供有效的 Markdown 文件名与内容", "INVALID_IMPORT_SKILL"));
    }
    let answer = change_skills(&state, move |library| Ok(json!({ "skill": library.import(&body, util::now_ms())?.to_json() }))).await?;
    ok(answer)
}

async fn delete_skill(State(state): State<Shared>, Path(id): Path<String>) -> ApiResult<Response> {
    let answer = change_skills(&state, move |library| {
        if library.delete(&id) { Ok(json!({ "ok": true })) } else { Err(ApiError::not_found("Skill 不存在", Some("SKILL_NOT_FOUND"))) }
    })
    .await?;
    ok(answer)
}

async fn token_efficiency(State(state): State<Shared>, Query(query): Query<HashMap<String, String>>) -> ApiResult<Response> {
    let session = query.get("sessionId").map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
    let summary = state.db.call(move |conn| repo::token_efficiency(conn, session.as_deref())).await?;
    ok(summary)
}

async fn office3d(State(state): State<Shared>) -> ApiResult<Response> {
    let config = state.db.call(|conn| repo::office3d_config(conn)).await?;
    ok(json!({ "config": config }))
}

async fn save_office3d(State(state): State<Shared>, headers: HeaderMap, body: Body) -> ApiResult<Response> {
    let body = body_json(&headers, body).await?;
    if !body.is_object() && !body.is_array() {
        return Err(ApiError::bad_request("无效的 3D 工作室 DIY 配置", "INVALID_OFFICE3D_DIY_CONFIG"));
    }
    let config = state.db.call(move |conn| repo::save_office3d_config(conn, &body)).await?;
    ok(json!({ "config": config }))
}

/// The last lines of `<data>/logs/kernel.log` (1..=1000, default 200).
async fn recent_logs(State(state): State<Shared>, Query(query): Query<HashMap<String, String>>) -> ApiResult<Response> {
    let raw = query.get("lines").map_or(200.0, |l| repo::js_string_number(l));
    let lines = if raw.is_finite() { raw.floor().clamp(1.0, 1000.0) as usize } else { 200 };
    let file = state.data_dir.join("logs").join("kernel.log");
    let path = file.to_string_lossy().into_owned();
    let tail = tokio::task::spawn_blocking(move || {
        let Ok(text) = std::fs::read_to_string(&file) else { return Vec::new() };
        let mut all: Vec<&str> = text.split('\n').map(|l| l.strip_suffix('\r').unwrap_or(l)).collect();
        if all.last() == Some(&"") {
            all.pop();
        }
        let start = all.len().saturating_sub(lines);
        all[start..].iter().map(|l| l.to_string()).collect::<Vec<String>>()
    })
    .await
    .map_err(blocking_error)?;
    ok(json!({ "logFile": path, "lines": tail }))
}
