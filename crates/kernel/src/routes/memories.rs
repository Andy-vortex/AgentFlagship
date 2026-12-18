//! Project memories (`/api/memories`) and the consent to read other tools' config files
//! (`/api/external-sources`).

use axum::body::Body;
use axum::extract::{Path, Query, State};
use axum::http::HeaderMap;
use axum::response::Response;
use serde::Deserialize;
use serde_json::{Value, json};

use super::{Q, ok};
use crate::error::{ApiError, ApiResult};
use crate::server::{JSON_BODY_LIMIT, Shared, parse_json, read_body};
use crate::{repo, sources};

// ---------------------------------------------------------------------------------------------
// Project memories

pub(super) async fn list(State(state): State<Shared>, Query(query): Q) -> ApiResult<Response> {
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

pub(super) async fn add(State(state): State<Shared>, headers: HeaderMap, body: Body) -> ApiResult<Response> {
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

pub(super) async fn update(State(state): State<Shared>, Path(id): Path<String>, headers: HeaderMap, body: Body) -> ApiResult<Response> {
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

pub(super) async fn delete(State(state): State<Shared>, Path(id): Path<String>) -> ApiResult<Response> {
    if !state.db.call(move |conn| repo::delete_memory(conn, &id)).await? {
        return Err(ApiError::not_found("记忆条目不存在", Some("MEMORY_NOT_FOUND")));
    }
    ok(json!({ "ok": true }))
}

// ---------------------------------------------------------------------------------------------
// Consent for other tools' config files

pub(super) async fn external_sources(State(state): State<Shared>) -> ApiResult<Response> {
    let grants = state.db.call(|conn| repo::source_grants(conn)).await?;
    ok(json!({ "sources": sources::describe(&state.home, &grants) }))
}

#[derive(Deserialize)]
struct ConsentRequest {
    granted: Value,
}

pub(super) async fn set_external_source(
    State(state): State<Shared>,
    Path(id): Path<String>,
    headers: HeaderMap,
    body: Body,
) -> ApiResult<Response> {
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
    // Nothing read under the old consent is reused (`onSourcesChanged`).
    state.relays.forget();
    crate::quota::refresh_cli(&state).await;
    ok(json!({ "sources": sources::describe(&state.home, &grants) }))
}
