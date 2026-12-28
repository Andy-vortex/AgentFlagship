//! The seven schedule routes (packages/shared/src/schedule.ts, `SCHEDULE_ROUTES`). Only the user
//! reaches them, through the interface's session token; no MCP tool does the same. Saving a task
//! runs the same checks as posting it (`gate`), so a task that would approve a plan, name a member
//! or speak in a session without plan approval cannot be saved.

use axum::Router;
use axum::body::Body;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::{get, post};
use rusqlite::{Connection, TransactionBehavior};
use serde_json::{Map, Value, json};
use std::collections::HashMap;

use super::gate::{self, Facts};
use super::model::{CONTENT_MAX_CHARS, ENABLED_TOTAL, GRACE_MAX_MINUTES, Missed, NAME_MAX_CHARS, PER_SESSION, Reason};
use super::occurrence::HostZone;
use super::spec::Spec;
use super::store::{self, CostAck, Schedule};
use super::tick::{self, Moment};
use super::words::{hidden, plain};
use crate::error::{ApiError, ApiResult};
use crate::server::{JSON_BODY_LIMIT, Shared, json_response, parse_json, read_body};
use crate::{repo, util};

const RUNS_PAGE: usize = 20;
/// How often an edit is worked out again when the task changes under its hands.
const RETRIES: usize = 5;

pub fn routes(router: Router<Shared>) -> Router<Shared> {
    router
        .route("/api/sessions/{id}/schedules", get(list).post(create))
        .route("/api/schedules/{id}", get(read).patch(update).delete(remove))
        .route("/api/schedules/{id}/run", post(run))
        .route("/api/schedules/{id}/runs", get(runs))
}

/// What an answer is made of: its status and body.
pub(super) type Answer = (StatusCode, Value);

fn send((status, body): Answer) -> ApiResult<Response> {
    Ok(json_response(status, body))
}

async fn list(State(state): State<Shared>, Path(id): Path<String>) -> ApiResult<Response> {
    let schedules = state
        .db
        .call(move |conn| {
            repo::require_session(conn, &id)?;
            Ok(store::of_session(conn, &id)?.iter().map(Schedule::view).collect::<Vec<_>>())
        })
        .await?;
    send((StatusCode::OK, json!({ "schedules": schedules })))
}

async fn create(State(state): State<Shared>, Path(id): Path<String>, headers: HeaderMap, body: Body) -> ApiResult<Response> {
    let bytes = read_body(&headers, body, JSON_BODY_LIMIT).await?;
    send(add(&state, &id, &bytes, super::clock::now_ms()).await?)
}

async fn read(State(state): State<Shared>, Path(id): Path<String>) -> ApiResult<Response> {
    let found = state.db.call(move |conn| Ok(store::get(conn, &id)?)).await?.ok_or_else(not_found)?;
    send((StatusCode::OK, json!({ "schedule": found.view() })))
}

async fn update(State(state): State<Shared>, Path(id): Path<String>, headers: HeaderMap, body: Body) -> ApiResult<Response> {
    let bytes = read_body(&headers, body, JSON_BODY_LIMIT).await?;
    send(change(&state, &id, &bytes, super::clock::now_ms()).await?)
}

async fn remove(State(state): State<Shared>, Path(id): Path<String>) -> ApiResult<Response> {
    let gone = state
        .db
        .call(move |conn| {
            let found = store::get(conn, &id)?.ok_or_else(not_found)?;
            store::delete(conn, &id)?;
            Ok(found)
        })
        .await?;
    state.hub.broadcast(&json!({ "type": "SCHEDULE_UPDATED", "sessionId": gone.session_id, "scheduleId": gone.id, "schedule": null }));
    send((StatusCode::OK, json!({ "ok": true })))
}

async fn run(State(state): State<Shared>, Path(id): Path<String>) -> ApiResult<Response> {
    let run = tick::run_now(&state, &id, &Moment::current(0)).await?.ok_or_else(not_found)?;
    send((StatusCode::OK, json!({ "run": run })))
}

async fn runs(State(state): State<Shared>, Path(id): Path<String>, Query(query): Query<HashMap<String, String>>) -> ApiResult<Response> {
    let before = match query.get("cursor").map(|c| c.parse::<i64>()) {
        None => None,
        Some(Ok(number)) if number > 0 => Some(number),
        Some(_) => return send(Problem::new("cursor", "游标无效").answer()),
    };
    let (runs, more) = state
        .db
        .call(move |conn| {
            store::get(conn, &id)?.ok_or_else(not_found)?;
            Ok(store::runs(conn, &id, before, RUNS_PAGE)?)
        })
        .await?;
    let next = runs.last().filter(|_| more).map(|r| r["runNumber"].to_string());
    send((StatusCode::OK, json!({ "runs": runs, "nextCursor": next })))
}

fn not_found() -> ApiError {
    ApiError::not_found("定时任务不存在", Some("SCHEDULE_NOT_FOUND"))
}

/// 400 `INVALID_SCHEDULE`: the refused field (`""` for the request as a whole).
#[derive(Debug, PartialEq)]
pub(super) struct Problem {
    path: String,
    message: String,
    spec_error: Option<&'static str>,
}

impl Problem {
    fn new(path: &str, message: impl Into<String>) -> Problem {
        Problem { path: path.into(), message: message.into(), spec_error: None }
    }

    fn answer(self) -> Answer {
        let mut body = json!({ "error": self.message, "code": "INVALID_SCHEDULE", "path": self.path });
        if let Some(code) = self.spec_error {
            body["specError"] = json!(code);
        }
        (StatusCode::BAD_REQUEST, body)
    }
}

/// The parts of a create or update request that are there, checked one by one.
#[derive(Default)]
struct Edit {
    name: Option<String>,
    content: Option<String>,
    spec: Option<Spec>,
    enabled: Option<bool>,
    missed: Option<Missed>,
    grace_minutes: Option<i64>,
    cost_ack: Option<bool>,
}

/// The text as it is stored, from here on the only one that is looked at.
fn words(path: &str, value: &Value, max: usize, line_breaks: bool) -> Result<String, Problem> {
    let text = plain(value.as_str().ok_or_else(|| Problem::new(path, "需要填文字"))?);
    let text = if line_breaks { text.as_str() } else { text.trim() };
    if text.trim().is_empty() {
        return Err(Problem::new(path, "不能为空"));
    }
    if text.chars().count() > max {
        return Err(Problem::new(path, format!("最多 {max} 个字")));
    }
    if !line_breaks && text.contains('\n') {
        return Err(Problem::new(path, "不能换行"));
    }
    match hidden(text) {
        Some((at, what)) => {
            Err(Problem::new(path, format!("含有看不见的字符（{what}），在第 {at} 个字的位置，看到的和发出去的可能不一样，请删掉它")))
        }
        None => Ok(text.to_string()),
    }
}

fn flag(path: &str, value: &Value) -> Result<bool, Problem> {
    value.as_bool().ok_or_else(|| Problem::new(path, "只能是是或否"))
}

fn parse(bytes: &[u8]) -> Result<Edit, Problem> {
    let fields: Map<String, Value> =
        parse_json(bytes, "定时任务参数无效", "INVALID_SCHEDULE").map_err(|_| Problem::new("", "请求内容不是有效的 JSON 对象"))?;
    let mut edit = Edit::default();
    for (key, value) in &fields {
        match key.as_str() {
            "name" => edit.name = Some(words(key, value, NAME_MAX_CHARS, false)?),
            "content" => edit.content = Some(words(key, value, CONTENT_MAX_CHARS, true)?),
            "spec" => {
                let spec = Spec::from_value(value)
                    .map_err(|e| Problem { spec_error: Some(e.code()), ..Problem::new(key, "时间表无效，请重新选择时间") })?;
                edit.spec = Some(spec);
            }
            "enabled" => edit.enabled = Some(flag(key, value)?),
            "missedPolicy" => {
                let policy = value.as_str().and_then(Missed::from_code);
                edit.missed = Some(policy.ok_or_else(|| Problem::new(key, "没有这种错过后的处理方式"))?);
            }
            "graceMinutes" => {
                let minutes = value.as_i64().filter(|m| (0..=GRACE_MAX_MINUTES).contains(m));
                edit.grace_minutes = Some(minutes.ok_or_else(|| Problem::new(key, format!("只能是 0 到 {GRACE_MAX_MINUTES} 分钟")))?);
            }
            "costAck" => edit.cost_ack = Some(flag(key, value)?),
            _ => return Err(Problem::new(key, "不认识的项")),
        }
    }
    Ok(edit)
}

/// G1–G5 when a task is saved: 409 with the reason.
fn refused(session: &Value, content: &str, facts: &Facts) -> Option<Answer> {
    if let Some(reason) = gate::approval_off(session) {
        let body = json!({ "error": format!("{}。", reason.cause()), "code": "SCHEDULE_SESSION_APPROVAL_OFF" });
        return Some((StatusCode::CONFLICT, body));
    }
    let reason: Reason = gate::refused_text(content, facts)?;
    let error = format!("{}，不能设成定时任务。", reason.cause());
    Some((StatusCode::CONFLICT, json!({ "error": error, "code": "SCHEDULE_CONTENT_REFUSED", "reasonCode": reason.code() })))
}

fn too_many_enabled(conn: &Connection, id: &str) -> ApiResult<Option<Answer>> {
    let full = store::count_enabled(conn, id)? >= ENABLED_TOTAL;
    Ok(full.then(|| limit(format!("最多同时启用 {ENABLED_TOTAL} 个定时任务，请先停用一个"))))
}

fn limit(message: String) -> Answer {
    (StatusCode::CONFLICT, json!({ "error": message, "code": "SCHEDULE_LIMIT" }))
}

/// `POST /api/sessions/{id}/schedules` (`ScheduleCreateRequest`). `now` is the clock schedules are read on.
pub(super) async fn add(state: &Shared, session_id: &str, bytes: &[u8], now: i64) -> ApiResult<Answer> {
    let edit = match parse(bytes) {
        Ok(edit) => edit,
        Err(problem) => return Ok(problem.answer()),
    };
    let missing = |path: &str| Ok(Problem::new(path, "缺少这一项").answer());
    let Some(name) = edit.name else { return missing("name") };
    let Some(content) = edit.content else { return missing("content") };
    let Some(spec) = edit.spec else { return missing("spec") };
    if edit.cost_ack != Some(true) {
        return Ok(Problem::new("costAck", "请先确认：到点后会调用模型，可能不止一次，可能产生费用").answer());
    }
    let sid = session_id.to_string();
    let session = state.db.call(move |conn| repo::require_session(conn, &sid)).await?;
    let facts = Facts::read(state, &session, &content).await?;
    // The agreement is about the supervisor the session had when the request came in.
    let supervisor = session["supervisorAgentId"].as_str().unwrap_or_default().to_string();
    let wall = util::now_ms();
    let schedule = Schedule {
        id: format!("sch_{}", util::hex(&util::random_bytes::<8>())),
        session_id: session_id.to_string(),
        name,
        content,
        next_run_at: next(&spec, now)?,
        spec,
        enabled: edit.enabled.unwrap_or(true),
        missed: edit.missed.unwrap_or(Missed::Skip),
        grace_minutes: edit.grace_minutes.unwrap_or(0),
        last_run_at: None,
        cost_ack: Some(CostAck { at: wall, agent: supervisor.clone() }),
        created_at: wall,
        updated_at: wall,
        supervisor,
    };
    let saved = state
        .db
        .call(move |conn| {
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let session = repo::require_session(&tx, &schedule.session_id)?;
            if let Some(answer) = refused(&session, &schedule.content, &facts) {
                return Ok(Err(answer));
            }
            if store::count_in_session(&tx, &schedule.session_id)? >= PER_SESSION {
                return Ok(Err(limit(format!("每个会话最多 {PER_SESSION} 个定时任务"))));
            }
            if schedule.enabled
                && let Some(answer) = too_many_enabled(&tx, &schedule.id)?
            {
                return Ok(Err(answer));
            }
            store::insert(&tx, &schedule)?;
            let saved = store::get(&tx, &schedule.id)?.ok_or_else(not_found)?;
            tx.commit()?;
            Ok(Ok(saved))
        })
        .await?;
    Ok(answer(state, StatusCode::CREATED, saved.map(|s| (s, true))))
}

fn next(spec: &Spec, now: i64) -> ApiResult<i64> {
    super::occurrence::next_after(spec, &HostZone, now).ok_or_else(|| ApiError::internal("a schedule without a next slot"))
}

/// The answer to a saved task; one that changed is announced.
fn answer(state: &Shared, status: StatusCode, saved: Result<(Schedule, bool), Answer>) -> Answer {
    match saved {
        Ok((s, changed)) => {
            if changed {
                state.hub.broadcast(&tick::updated(&s));
            }
            (status, json!({ "schedule": s.view() }))
        }
        Err(refusal) => refusal,
    }
}

/// `PATCH /api/schedules/{id}` (`ScheduleUpdateRequest`). Another sentence or schedule needs the
/// user's agreement to the cost again; saving either, or switching the task on, runs the checks again.
pub(super) async fn change(state: &Shared, id: &str, bytes: &[u8], now: i64) -> ApiResult<Answer> {
    let edit = match parse(bytes) {
        Ok(edit) => std::sync::Arc::new(edit),
        Err(problem) => return Ok(problem.answer()),
    };
    for _ in 0..RETRIES {
        let sid = id.to_string();
        let (seen, session) = state
            .db
            .call(move |conn| {
                let seen = store::get(conn, &sid)?.ok_or_else(not_found)?;
                let session = repo::require_session(conn, &seen.session_id)?;
                Ok((seen, session))
            })
            .await?;
        let content = edit.content.clone().unwrap_or_else(|| seen.content.clone());
        let facts = Facts::read(state, &session, &content).await?;
        let (edit, wall) = (edit.clone(), util::now_ms());
        let saved = state.db.call(move |conn| apply(conn, &seen, &edit, &facts, now, wall)).await?;
        if let Some(saved) = saved {
            return Ok(answer(state, StatusCode::OK, saved));
        }
    }
    Err(ApiError::internal("the scheduled task kept changing"))
}

/// `None` when the task or its session is no longer the one the facts were read for.
#[allow(clippy::type_complexity)]
fn apply(
    conn: &mut Connection,
    seen: &Schedule,
    edit: &Edit,
    facts: &Facts,
    now: i64,
    wall: i64,
) -> ApiResult<Option<Result<(Schedule, bool), Answer>>> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let old = store::get(&tx, &seen.id)?.ok_or_else(not_found)?;
    let session = repo::require_session(&tx, &old.session_id)?;
    if old.content != seen.content || !facts.fit(&session) {
        return Ok(None);
    }
    let mut s = old.clone();
    if let Some(name) = &edit.name {
        s.name.clone_from(name);
    }
    if let Some(content) = &edit.content {
        s.content.clone_from(content);
    }
    if let Some(spec) = &edit.spec {
        s.spec = spec.clone();
    }
    s.enabled = edit.enabled.unwrap_or(s.enabled);
    s.missed = edit.missed.unwrap_or(s.missed);
    s.grace_minutes = edit.grace_minutes.unwrap_or(s.grace_minutes);
    let another = s.content != old.content || s.spec != old.spec;
    match edit.cost_ack {
        Some(true) => s.cost_ack = Some(CostAck { at: wall, agent: s.supervisor.clone() }),
        Some(false) => s.cost_ack = None,
        None if another => s.cost_ack = None,
        None => {}
    }
    if (another || edit.enabled == Some(true) || edit.cost_ack == Some(true))
        && let Some(answer) = refused(&session, &s.content, facts)
    {
        return Ok(Some(Err(answer)));
    }
    let switched_on = s.enabled && !old.enabled;
    if switched_on && let Some(answer) = too_many_enabled(&tx, &s.id)? {
        return Ok(Some(Err(answer)));
    }
    if switched_on || s.spec != old.spec {
        s.next_run_at = tick::next_slot(&tx, &s.id, &s.spec, &HostZone, now)?;
    }
    let changed = s != old;
    if changed {
        s.updated_at = wall;
        store::save(&tx, &s)?;
        tx.commit()?;
    }
    Ok(Some(Ok((s, changed))))
}
