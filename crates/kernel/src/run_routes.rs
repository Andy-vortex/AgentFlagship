//! Routes of approval, dispatch, worker intervention, recovery and delivery (server.ts).

use std::collections::HashMap;

use axum::Router;
use axum::body::Body;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use serde_json::{Value, json};

use crate::error::{ApiError, ApiResult};
use crate::orchestrator::{approve, control, delivery, recovery, recovery_ops, say, shown, teams};
use crate::repo;
use crate::server::{JSON_BODY_LIMIT, Shared, json_response, read_body, to_the_end};

pub fn routes(router: Router<Shared>) -> Router<Shared> {
    router
        .route("/api/sessions/{id}/plan/approve", post(approve_plan))
        .route("/api/sessions/{id}/plan/{plan_id}/card", get(plan_card))
        .route("/api/sessions/{id}/plan/{plan_id}/teams", get(team_catalog).post(team_preview))
        .route("/api/sessions/{id}/plan/{plan_id}/dispatch-preview", get(dispatch_preview))
        .route("/api/threads/{id}/intervene", post(intervene))
        .route("/api/sessions/{id}/recoveries", get(recoveries))
        .route("/api/sessions/{id}/recoveries/{run_id}", post(confirm_recovery))
        .route("/api/sessions/{id}/recoveries/{run_id}/conflict-content", post(conflict_content))
        .route("/api/sessions/{id}/deliveries/{run_id}/check", post(check_delivery))
        .route("/api/sessions/{id}/deliveries/{run_id}/undo", post(undo_write_back))
        .route("/api/sessions/{id}/project-insights", get(project_insights))
        .route("/api/deliveries/pending", get(pending_deliveries))
}

/// `await c.req.json().catch(() => null)`.
async fn body_json(headers: &HeaderMap, body: Body) -> ApiResult<Value> {
    let bytes = read_body(headers, body, JSON_BODY_LIMIT).await?;
    Ok(serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

fn ok(value: Value) -> ApiResult<Response> {
    Ok(json_response(StatusCode::OK, value))
}

fn stored(value: Value) -> Response {
    let mut response = json_response(StatusCode::OK, value);
    response.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

fn no_store(value: Value) -> ApiResult<Response> {
    Ok(stored(value))
}

/// An error answer that also carries `Cache-Control: no-store`, as the TypeScript routes set the
/// header before they know the outcome.
fn with_no_store(error: ApiError) -> Response {
    let mut response = error.into_response();
    response.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

async fn session_or_404(state: &Shared, id: &str) -> ApiResult<Value> {
    let id = id.to_string();
    state.db.call(move |conn| repo::get_session(conn, &id)).await?.ok_or_else(|| ApiError::not_found("会话不存在", None))
}

/// A run belongs to the session's project when its workspace key (or, for old runs, its
/// workspace) is the session's folder.
fn in_workspace(run: &Value, workspace: &Value) -> bool {
    let key = if run["workspaceKey"].is_string() { &run["workspaceKey"] } else { &run["workspace"] };
    key == workspace
}

pub(crate) async fn approve_plan(
    State(state): State<Shared>,
    Path(id): Path<String>,
    headers: HeaderMap,
    body: Body,
) -> ApiResult<Response> {
    let body = body_json(&headers, body).await?;
    if !body["planId"].as_str().is_some_and(|p| !p.is_empty()) {
        return Err(ApiError::bad_request("缺少 planId", "INVALID_PLAN_REQUEST"));
    }
    to_the_end(async move { approve::approve_as(&state, &id, &body, crate::orchestrator::stopping::Caller::Sync).await })
        .await?
        .map_err(approve::Refusal::answer)?;
    ok(json!({"ok": true}))
}

/// What a plan card has to tell beside the plan, with the digest its approval brings back.
async fn plan_card(
    State(state): State<Shared>,
    Path((id, plan_id)): Path<(String, String)>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    let chosen = query.get("chosen").map_or(Ok(Value::Null), |text| serde_json::from_str::<Value>(text));
    let Ok(chosen) = chosen else {
        return with_no_store(ApiError::bad_request("卡片上的选择不是有效的 JSON", "INVALID_PLAN_REQUEST"));
    };
    match shown::plan_card(&state, &id, &plan_id, query.get("messageId").map(String::as_str), &chosen).await {
        Ok(card) => stored(card),
        Err(e) => with_no_store(e),
    }
}

async fn team_catalog(State(state): State<Shared>, Path((id, plan_id)): Path<(String, String)>) -> Response {
    match teams::context(&state, &id, &plan_id).await {
        Ok(ctx) => stored(teams::catalog(&ctx)),
        Err(m) => with_no_store(ApiError::conflict(m, None)),
    }
}

async fn team_preview(
    State(state): State<Shared>,
    Path((id, plan_id)): Path<(String, String)>,
    headers: HeaderMap,
    body: Body,
) -> ApiResult<Response> {
    let raw = read_body(&headers, body, JSON_BODY_LIMIT).await?;
    if raw.len() > 16384 {
        return Err(ApiError::new(StatusCode::BAD_REQUEST, "模板不能超过 16 KiB", None));
    }
    let bad = |m: String| ApiError::new(StatusCode::BAD_REQUEST, m, None);
    let value: Value = serde_json::from_slice(&raw).map_err(|e| bad(json_error(&e)))?;
    let ctx = teams::context(&state, &id, &plan_id).await.map_err(bad)?;
    ok(teams::team_shown(&ctx, &value)?)
}

/// The text of a JSON parse failure (the TypeScript kernel shows the parser's own message).
fn json_error(error: &serde_json::Error) -> String {
    error.to_string()
}

async fn dispatch_preview(State(state): State<Shared>, Path((id, plan_id)): Path<(String, String)>) -> Response {
    match teams::preview(&state, &id, &plan_id).await {
        Ok(preview) => stored(preview),
        Err(_) => with_no_store(ApiError::conflict("无法读取待确认方案，请刷新会话。", None)),
    }
}

async fn intervene(State(state): State<Shared>, Path(id): Path<String>, headers: HeaderMap, body: Body) -> ApiResult<Response> {
    // Before the body is read: the sender has been waiting since then.
    let received = tokio::time::Instant::now();
    let body = body_json(&headers, body).await?;
    let Some(action) = body["action"].as_str().filter(|a| !a.is_empty()) else {
        return Err(ApiError::bad_request("缺少干预动作 action", "INVALID_INTERVENE"));
    };
    let (action, input) = (action.to_string(), body["input"].as_str().map(str::to_string));
    if let ("input", Some(text)) = (action.as_str(), &input) {
        let named = |name: &str| match &body[name] {
            Value::Null => Ok(None),
            Value::String(value) => Ok(Some(value.clone())),
            _ => Err(ApiError::bad_request(format!("{name} 必须是字符串"), "INVALID_INTERVENE")),
        };
        let (line_id, run) = (named("inputId")?, named("memberRun")?);
        let text = text.clone();
        let said = to_the_end(async move {
            say::say(&state, &id, say::Line { text: &text, id: line_id.as_deref(), run: run.as_deref(), received }).await
        })
        .await??;
        // With the member's process, which is all the kernel knows; not "read" and not "done".
        let mut answer = json!({"ok": true, "thread": said.thread, "delivery": "handed-over", "memberRun": said.run});
        if said.repeated {
            answer["repeated"] = json!(true);
        }
        return ok(answer);
    }
    let thread = to_the_end(async move { control::intervene(&state, &id, &action, input.as_deref()).await }).await??;
    ok(json!({"ok": true, "thread": thread}))
}

async fn recoveries(State(state): State<Shared>, Path(id): Path<String>, headers: HeaderMap) -> ApiResult<Response> {
    let session = session_or_404(&state, &id).await?;
    let sid = id.clone();
    let runs = state.db.call(move |conn| repo::list_managed_runs(conn, Some(&sid))).await?;
    let previews = recovery::previews(&state, &session, &runs).await?;
    if headers.get("x-delivery-view").is_none_or(|v| v != "1") {
        return no_store(json!(previews));
    }
    let mine: Vec<Value> = runs.into_iter().filter(|r| in_workspace(r, &session["workspacePath"])).collect();
    let deliveries = delivery::live_all(&mine).await;
    no_store(json!({"recoveries": previews, "deliveries": deliveries}))
}

async fn confirm_recovery(
    State(state): State<Shared>,
    Path((id, run_id)): Path<(String, String)>,
    headers: HeaderMap,
    body: Body,
) -> ApiResult<Response> {
    let body = body_json(&headers, body).await?;
    if missing_recovery(&body) {
        return Err(ApiError::new(StatusCode::BAD_REQUEST, "缺少恢复操作", None));
    }
    ok(to_the_end(async move { recovery_ops::confirm(&state, &id, &run_id, &body).await }).await??)
}

pub(crate) async fn conflict_content(
    State(state): State<Shared>,
    Path((id, run_id)): Path<(String, String)>,
    headers: HeaderMap,
    body: Body,
) -> Response {
    let bytes = match read_body(&headers, body, JSON_BODY_LIMIT).await {
        Ok(b) => b,
        Err(err) => return with_no_store(err),
    };
    let path = match crate::local::conflict_view::parse_request(&bytes) {
        Ok(p) => p,
        Err(err) => return with_no_store(err),
    };
    match crate::local::conflict_view::conflict_content(&state, &id, &run_id, &path).await {
        Ok(value) => stored(value),
        Err(err) => with_no_store(err),
    }
}

/// `if (!body)` of the TypeScript route: malformed JSON (read as `null`) and every falsy JSON value
/// (`false`, `0`, `""`) are a missing request (400); anything else is checked as a request (409).
fn missing_recovery(body: &Value) -> bool {
    match body {
        Value::Null => true,
        Value::Bool(b) => !b,
        Value::Number(n) => n.as_f64().is_none_or(|f| f == 0.0),
        Value::String(s) => s.is_empty(),
        Value::Array(_) | Value::Object(_) => false,
    }
}

async fn check_delivery(
    State(state): State<Shared>,
    Path((id, run_id)): Path<(String, String)>,
    headers: HeaderMap,
    body: Body,
) -> ApiResult<Response> {
    let bytes = read_body(&headers, body, JSON_BODY_LIMIT).await?;
    let conflict = |m: String| ApiError::conflict(m, Some("DELIVERY_CONFLICT"));
    let input: Value = serde_json::from_slice(&bytes).map_err(|e| conflict(json_error(&e)))?;
    ok(to_the_end(async move { recovery_ops::check_delivery(&state, &id, &run_id, &input).await }).await?.map_err(conflict)?)
}

/// Takes a write-back into a local folder back out. The user's click only: nothing in the kernel calls it.
async fn undo_write_back(
    State(state): State<Shared>,
    Path((id, run_id)): Path<(String, String)>,
    headers: HeaderMap,
    body: Body,
) -> ApiResult<Response> {
    let input = body_json(&headers, body).await?;
    let conflict = |m: String| ApiError::conflict(m, Some("WRITEBACK_UNDO_FAILED"));
    ok(to_the_end(async move { recovery_ops::undo_write_back(&state, &id, &run_id, &input).await }).await?.map_err(conflict)?)
}

async fn project_insights(State(state): State<Shared>, Path(id): Path<String>) -> Response {
    let read = async {
        let session = session_or_404(&state, &id).await?;
        let (sessions, runs) = state.db.call(|conn| Ok((repo::list_sessions(conn)?, repo::list_managed_runs(conn, None)?))).await?;
        Ok::<_, ApiError>(delivery::insights(session["workspacePath"].as_str().unwrap_or_default(), &sessions, &runs))
    };
    match read.await {
        Ok(v) => stored(v),
        Err(e) => with_no_store(e),
    }
}

async fn pending_deliveries(State(state): State<Shared>) -> ApiResult<Response> {
    let (sessions, runs) = state.db.call(|conn| Ok((repo::list_sessions(conn)?, repo::list_managed_runs(conn, None)?))).await?;
    let mine: Vec<Value> =
        runs.into_iter().filter(|r| sessions.iter().any(|s| s["id"] == r["sessionId"] && in_workspace(r, &s["workspacePath"]))).collect();
    let receipts: Vec<Value> = delivery::live_all(&mine).await.into_iter().filter(|d| d["attention"] == true).collect();
    no_store(json!(receipts))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_malformed_or_falsy_recovery_body_is_a_missing_request() {
        let read = |raw: &str| serde_json::from_str::<Value>(raw).unwrap_or(Value::Null);
        for raw in ["", "{", "not json", "null", "false", "0", "-0", "0.0", "\"\""] {
            assert!(missing_recovery(&read(raw)), "{raw:?}");
        }
        for raw in ["{}", "[]", "true", "1", "\"end\"", r#"{"action":"end"}"#] {
            assert!(!missing_recovery(&read(raw)), "{raw:?}");
        }
    }
}
