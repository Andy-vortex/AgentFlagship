//! Routes of model providers, their connectivity test, custom API agents and the quota refresh
//! (server.ts). Keys are sealed in the database and only ever leave the kernel masked; the
//! connectivity test and the balance query go only to addresses net.rs allows.

use axum::Router;
use axum::body::Body;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::{delete, get, post};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::error::{ApiError, ApiResult};
use crate::server::{JSON_BODY_LIMIT, Shared, json_response, parse_json, read_body};
use crate::{providers, quota, repo};

pub fn routes(router: Router<Shared>) -> Router<Shared> {
    router
        .route("/api/agents/quota/refresh", post(refresh_quota))
        .route("/api/providers", get(list_providers).post(save_provider))
        .route("/api/providers/{id}", delete(delete_provider))
        .route("/api/providers/test", post(test_provider))
        .route("/api/providers/balance-query", get(balance_query).put(save_balance_query))
        .route("/api/custom-agents", post(save_custom_agent))
        .route("/api/custom-agents/{id}", delete(delete_custom_agent))
}

fn ok(value: Value) -> ApiResult<Response> {
    Ok(json_response(StatusCode::OK, value))
}

/// `await c.req.json().catch(() => null)`.
async fn body_json(headers: &HeaderMap, body: Body) -> ApiResult<Value> {
    let bytes = read_body(headers, body, JSON_BODY_LIMIT).await?;
    Ok(serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

fn non_blank(body: &Value, key: &str) -> Option<String> {
    body.get(key).and_then(Value::as_str).filter(|s| !s.trim().is_empty()).map(str::to_string)
}

async fn refresh_quota(State(state): State<Shared>) -> ApiResult<Response> {
    quota::refresh_all(&state).await?;
    let agents = state.announce_agents(None).await?;
    ok(json!({ "ok": true, "agents": agents }))
}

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

/// `PROVIDERS_UPDATED` then `AGENTS_UPDATED`; `refresh` first re-reads models and balances
/// (`refreshProviders`), which every change but a custom agent's removal does.
async fn announce_providers(state: &Shared, refresh: bool) -> ApiResult<(Vec<Value>, Vec<Value>)> {
    let secrets = state.secrets.clone();
    let (providers, custom_agents) =
        state.db.call(move |conn| Ok((repo::list_providers(conn, &secrets)?, repo::list_custom_agents(conn)?))).await?;
    if refresh {
        quota::refresh_providers(state).await?;
    }
    state.hub.broadcast(&json!({ "type": "PROVIDERS_UPDATED", "providers": providers, "customAgents": custom_agents }));
    state.announce_agents(None).await?;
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
    let (providers, _) = announce_providers(&state, true).await?;
    ok(json!({ "provider": provider, "providers": providers }))
}

async fn delete_provider(State(state): State<Shared>, Path(id): Path<String>) -> ApiResult<Response> {
    if !state.db.call(move |conn| repo::delete_provider(conn, &id)).await? {
        return Err(ApiError::not_found("服务商不存在", Some("PROVIDER_NOT_FOUND")));
    }
    let (providers, custom_agents) = announce_providers(&state, true).await?;
    ok(json!({ "ok": true, "providers": providers, "customAgents": custom_agents }))
}

/// The connectivity test. A saved key is used only for the address it was saved with, and only
/// addresses net.rs allows are contacted; the key is never part of the answer.
async fn test_provider(State(state): State<Shared>, headers: HeaderMap, body: Body) -> ApiResult<Response> {
    let body = body_json(&headers, body).await?;
    let Some(base_url) = non_blank(&body, "baseUrl") else {
        return Err(ApiError::bad_request("Base URL 不能为空", "INVALID_TEST_REQUEST"));
    };
    let stored = match non_blank(&body, "providerId") {
        Some(id) => {
            let secrets = state.secrets.clone();
            state.db.call(move |conn| Ok(providers::stored_provider(conn, &secrets, &id)?)).await?
        }
        None => None,
    };
    let typed = body.get("apiKey").and_then(Value::as_str);
    let api_key = match providers::plan_test(&base_url, typed, stored) {
        providers::TestPlan::Answer(answer) => return ok(answer),
        providers::TestPlan::Run { api_key } => api_key,
    };
    let kind = body.get("type").and_then(Value::as_str).unwrap_or("openai-compatible");
    let model = body.get("modelId").and_then(Value::as_str);
    ok(providers::test_and_fetch_models(kind, &base_url, &api_key, model, providers::TEST_TIMEOUT).await)
}

/// Whether OpenRouter is asked, with the user's key, what is left on it (providers/balance.rs).
async fn balance_query(State(state): State<Shared>) -> ApiResult<Response> {
    ok(json!({ "enabled": state.db.call(|conn| repo::balance_query(conn)).await? }))
}

/// Switches the balance query. The refresh that follows asks at once when it is on; when it is off,
/// it drops the balances known so far and ends after any query still on its way.
async fn save_balance_query(State(state): State<Shared>, headers: HeaderMap, body: Body) -> ApiResult<Response> {
    let body = body_json(&headers, body).await?;
    let Some(on) = body.get("enabled").and_then(Value::as_bool) else {
        return Err(ApiError::bad_request("请选择开启或关闭余额查询", "INVALID_BALANCE_QUERY"));
    };
    state.db.call(move |conn| repo::save_balance_query(conn, on)).await?;
    quota::refresh_providers_logged(state.clone()).await;
    state.announce_agents(None).await?;
    ok(json!({ "enabled": on }))
}

async fn save_custom_agent(State(state): State<Shared>, headers: HeaderMap, body: Body) -> ApiResult<Response> {
    let body = body_json(&headers, body).await?;
    let invalid = || ApiError::bad_request("自定义成员信息不完整", "INVALID_CUSTOM_AGENT");
    let name = non_blank(&body, "name").ok_or_else(invalid)?;
    let display_name = non_blank(&body, "displayName").ok_or_else(invalid)?;
    let provider_id = body.get("providerId").and_then(Value::as_str).filter(|s| !s.is_empty()).ok_or_else(invalid)?.to_string();
    let model_id = body.get("modelId").and_then(Value::as_str).filter(|s| !s.is_empty()).ok_or_else(invalid)?.to_string();
    let input = repo::CustomAgentInput {
        id: body.get("id").and_then(Value::as_str).map(str::to_string),
        name,
        display_name,
        provider_id,
        model_id,
        system_prompt: body.get("systemPrompt").and_then(Value::as_str).map(str::to_string),
        role_tag: body.get("roleTag").and_then(Value::as_str).map(str::to_string),
    };
    let secrets = state.secrets.clone();
    let saved = state
        .db
        .call(move |conn| {
            if repo::provider_with_key(conn, &secrets, &input.provider_id)?.is_none() {
                return Ok(None);
            }
            repo::upsert_custom_agent(conn, input).map(Some)
        })
        .await?;
    let Some(custom_agent) = saved else {
        return Err(ApiError::not_found("关联的模型服务商不存在", Some("PROVIDER_NOT_FOUND")));
    };
    let (_, custom_agents) = announce_providers(&state, true).await?;
    ok(json!({ "customAgent": custom_agent, "customAgents": custom_agents }))
}

async fn delete_custom_agent(State(state): State<Shared>, Path(id): Path<String>) -> ApiResult<Response> {
    if !state.db.call(move |conn| repo::delete_custom_agent(conn, &id)).await? {
        return Err(ApiError::not_found("自定义成员不存在", Some("CUSTOM_AGENT_NOT_FOUND")));
    }
    let (_, custom_agents) = announce_providers(&state, false).await?;
    ok(json!({ "ok": true, "customAgents": custom_agents }))
}
