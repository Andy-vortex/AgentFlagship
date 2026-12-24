//! Routes of the plan approval gate, the routing policy and the plugin grants (server.ts).
//! Approval itself and the routes of runs are in run_routes.rs.

use axum::Router;
use axum::body::Body;
use std::collections::HashMap;

use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::Response;
use axum::routing::{get, post};
use serde_json::{Value, json};

use crate::error::{ApiError, ApiResult};
use crate::orchestrator::plan_revise::{self, CardRequest};
use crate::orchestrator::{plugins, route_sim, routing, store};
use crate::org::effective::Applied;
use crate::org::supervise;
use crate::repo;
use crate::server::{JSON_BODY_LIMIT, Shared, json_response, read_body};

pub fn routes(router: Router<Shared>) -> Router<Shared> {
    router
        .route("/api/routing-policy", get(get_policy).put(put_policy))
        .route("/api/routing-policy/simulate", post(simulate))
        .route("/api/routing-policy/dispatch-logs", get(dispatch_logs).delete(clear_dispatch_logs))
        .route("/api/sessions/{id}/plugins", get(get_plugins).patch(patch_plugins))
        .route("/api/sessions/{id}/plan/revise", post(revise))
        .route("/api/sessions/{id}/plan/cancel", post(cancel))
}

/// `await c.req.json().catch(() => null)`.
async fn body_json(headers: &HeaderMap, body: Body) -> ApiResult<Value> {
    let bytes = read_body(headers, body, JSON_BODY_LIMIT).await?;
    Ok(serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

fn ok(value: Value) -> ApiResult<Response> {
    Ok(json_response(StatusCode::OK, value))
}

/// `buildCurrentRoutingPool`; `supervisor` `None` falls back like `getSupervisorIdFallback`.
pub(crate) async fn routing_state(state: &Shared, supervisor: Option<String>) -> ApiResult<(Value, Value)> {
    let fallback = state.first_installed_cli.clone();
    let secrets = state.secrets.clone();
    let (policy, providers, supervisor, org) = state
        .db
        .call(move |conn| {
            let supervisor = match supervisor {
                Some(s) => s,
                None => {
                    repo::list_sessions(conn)?.first().and_then(|s| s["supervisorAgentId"].as_str().map(str::to_string)).unwrap_or(fallback)
                }
            };
            Ok((store::read_policy(conn)?, repo::routing_providers(conn, &secrets)?, supervisor, Applied::now(conn).ok()))
        })
        .await?;
    let agents = state.agents(Some(supervisor.clone())).await?;
    // The settings stay open whoever leads: the pool then names nobody who would plan (P1).
    let pool = routing::pool(&supervisor, &agents, &providers, &policy, &supervise::planners(org.as_ref(), &agents, &supervisor));
    Ok((policy, pool))
}

async fn get_policy(State(state): State<Shared>) -> ApiResult<Response> {
    let (policy, pool) = routing_state(&state, None).await?;
    ok(json!({"policy": policy, "pool": pool}))
}

async fn put_policy(State(state): State<Shared>, headers: HeaderMap, body: Body) -> ApiResult<Response> {
    let body = body_json(&headers, body).await?;
    if !body.is_object() {
        return Err(ApiError::bad_request("无效的路由策略请求载荷", "INVALID_ROUTING_POLICY"));
    }
    let secrets = state.secrets.clone();
    state
        .db
        .call(move |conn| {
            let ids: Vec<String> =
                repo::routing_providers(conn, &secrets)?.iter().filter_map(|p| p["id"].as_str().map(str::to_string)).collect();
            if let Err((status, message, code)) = routing::check_manual_fallback(&body, |id| ids.iter().any(|p| p == id)) {
                let status = StatusCode::from_u16(status).unwrap_or(StatusCode::BAD_REQUEST);
                return Err(ApiError::new(status, message, Some(code)));
            }
            store::save_policy(conn, &body)
        })
        .await?;
    // The pool is read with the fallback supervisor, as `buildCurrentRoutingPool()` is.
    let (policy, pool) = routing_state(&state, None).await?;
    state.hub.broadcast(&json!({"type": "ROUTING_POLICY_UPDATED", "policy": policy, "pool": pool}));
    ok(json!({"policy": policy, "pool": pool}))
}

/// Three rehearsals of the worker cascade under the stored policy with the request's overrides.
async fn simulate(State(state): State<Shared>, headers: HeaderMap, body: Body) -> ApiResult<Response> {
    let body = body_json(&headers, body).await?;
    let fallback = state.first_installed_cli.clone();
    let secrets = state.secrets.clone();
    let (stored, providers, supervisor, org) = state
        .db
        .call(move |conn| {
            let supervisor =
                repo::list_sessions(conn)?.first().and_then(|s| s["supervisorAgentId"].as_str().map(str::to_string)).unwrap_or(fallback);
            Ok((store::read_policy(conn)?, repo::routing_providers(conn, &secrets)?, supervisor, Applied::now(conn)?))
        })
        .await?;
    let policy = route_sim::effective_policy(&stored, &body);
    let agents = state.agents(Some(supervisor.clone())).await?;
    supervise::permitted(&org, &agents, &supervisor)?;
    let may_plan = supervise::planners(Some(&org), &agents, &supervisor);
    let pool = routing::pool(&supervisor, &agents, &providers, &policy, &may_plan);
    let report = route_sim::simulate(&supervisor, &agents, &providers, &policy, &may_plan);
    ok(json!({"report": report, "policy": policy, "pool": pool}))
}

/// `Number(query || fallback)`, rounded and clamped to 1..=100.
fn limit_param(raw: Option<&String>) -> i64 {
    let n = raw.filter(|r| !r.is_empty()).map_or(30.0, |r| repo::js_string_number(r));
    if n.is_finite() { routing::js_round(n).clamp(1.0, 100.0) as i64 } else { 30 }
}

fn session_param(query: &HashMap<String, String>) -> Option<String> {
    query.get("sessionId").map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
}

async fn dispatch_logs(State(state): State<Shared>, Query(query): Query<HashMap<String, String>>) -> ApiResult<Response> {
    let limit = limit_param(query.get("limit"));
    let session = session_param(&query);
    let logs = state.db.call(move |conn| repo::list_dispatch_transcripts(conn, limit, session.as_deref())).await?;
    ok(json!({"logs": logs}))
}

async fn clear_dispatch_logs(State(state): State<Shared>, Query(query): Query<HashMap<String, String>>) -> ApiResult<Response> {
    let session = session_param(&query);
    let deleted = state.db.call(move |conn| repo::clear_dispatch_transcripts(conn, session.as_deref())).await?;
    ok(json!({"ok": true, "deleted": deleted}))
}

/// The skills `discover` finds for a session's project (none for an unknown session).
async fn session_skills(state: &Shared, id: &str) -> ApiResult<Vec<crate::skills::Skill>> {
    let id = id.to_string();
    let Some(workspace) = state.db.call(move |conn| plugins::session_workspace(conn, &id)).await? else { return Ok(Vec::new()) };
    Ok(state.skills.list(Some(std::path::Path::new(&workspace))))
}

async fn get_plugins(State(state): State<Shared>, Path(id): Path<String>) -> ApiResult<Response> {
    let skills = session_skills(&state, &id).await?;
    let catalog = state.db.call(move |conn| plugins::catalog(conn, &id, &skills)).await?;
    let Some(catalog) = catalog else { return Err(ApiError::not_found("会话不存在", None)) };
    let mut response = json_response(StatusCode::OK, catalog);
    response.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    Ok(response)
}

async fn patch_plugins(State(state): State<Shared>, Path(id): Path<String>, headers: HeaderMap, body: Body) -> ApiResult<Response> {
    let body = body_json(&headers, body).await?;
    let skills = session_skills(&state, &id).await.map_err(|e| ApiError::conflict(e.message, None))?;
    match state.db.call(move |conn| plugins::change(conn, &id, &body, &skills)).await {
        Ok(catalog) => ok(catalog),
        // Every failure of `change`, internal ones included, is a 409 with its message.
        Err(e) => Err(ApiError::conflict(e.message, None)),
    }
}

fn text(body: &Value, key: &str) -> Option<String> {
    body[key].as_str().map(str::to_string)
}

fn card_request(body: &Value, text_key: &str) -> CardRequest {
    CardRequest { plan_id: text(body, "planId").unwrap_or_default(), message_id: text(body, "messageId"), text: text(body, text_key) }
}

async fn revise(State(state): State<Shared>, Path(id): Path<String>, headers: HeaderMap, body: Body) -> ApiResult<Response> {
    let body = body_json(&headers, body).await?;
    let request = card_request(&body, "feedback");
    if request.plan_id.is_empty() || request.text.as_deref().is_none_or(|f| f.trim().is_empty()) {
        return Err(ApiError::bad_request("请提供有效的修改意见", "INVALID_REVISE_REQUEST"));
    }
    plan_revise::revise(&state, &id, request).await?;
    ok(json!({"ok": true}))
}

async fn cancel(State(state): State<Shared>, Path(id): Path<String>, headers: HeaderMap, body: Body) -> ApiResult<Response> {
    let body = body_json(&headers, body).await?;
    let request = card_request(&body, "reason");
    if request.plan_id.is_empty() {
        return Err(ApiError::bad_request("缺少 planId", "INVALID_CANCEL_REQUEST"));
    }
    plan_revise::cancel(&state, &id, request).await.map_err(|m| ApiError::not_found(m, None))?;
    ok(json!({"ok": true}))
}
