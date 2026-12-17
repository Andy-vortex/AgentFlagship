//! Reads and writes of the tables this stage serves, ported from packages/kernel/src/db
//! (queries-timeline.ts, queries-memory.ts, queries-settings.ts, queries-runs.ts, workbench.ts,
//! consent-store.ts). Every function runs on the database thread. Answers are built as JSON in
//! the TypeScript field order, so both kernels produce the same bodies for the same rows.

use rusqlite::types::ValueRef;
use rusqlite::{Connection, OptionalExtension, Row, params};
use serde_json::{Map, Value, json};

use crate::error::{ApiError, ApiResult};
use crate::secret::{SecretBox, mask_api_key};
use crate::util;

pub const TIMELINE_SIZE: i64 = 100;
const MAX_OLD_THREAD_LOG_SNAPSHOT_CHARS: usize = 4_000;

// ---------------------------------------------------------------------------------------------
// Row helpers with the TypeScript conversions (asString, asOptionalString, asNumber, safeParseJson)

fn text(row: &Row, column: &str) -> String {
    match row.get_ref(column) {
        Ok(ValueRef::Text(bytes)) => String::from_utf8_lossy(bytes).into_owned(),
        _ => String::new(),
    }
}

fn opt_text(row: &Row, column: &str) -> Option<String> {
    Some(text(row, column)).filter(|s| !s.is_empty())
}

fn number(row: &Row, column: &str, fallback: i64) -> Value {
    match row.get_ref(column) {
        Ok(ValueRef::Integer(n)) => json!(n),
        Ok(ValueRef::Real(f)) if f.fract() == 0.0 && f.abs() < 9.0e15 => json!(f as i64),
        Ok(ValueRef::Real(f)) => json!(f),
        _ => json!(fallback),
    }
}

fn int(row: &Row, column: &str, fallback: i64) -> i64 {
    match row.get_ref(column) {
        Ok(ValueRef::Integer(n)) => n,
        Ok(ValueRef::Real(f)) => f as i64,
        _ => fallback,
    }
}

fn parse_json(row: &Row, column: &str) -> Option<Value> {
    let raw = text(row, column);
    if raw.trim().is_empty() {
        return None;
    }
    serde_json::from_str(&raw).ok()
}

fn put_opt(map: &mut Map<String, Value>, key: &str, value: Option<impl Into<Value>>) {
    if let Some(value) = value {
        map.insert(key.into(), value.into());
    }
}

// ---------------------------------------------------------------------------------------------
// Sessions

pub fn map_session(row: &Row) -> Value {
    let mut s = Map::new();
    s.insert("id".into(), json!(text(row, "id")));
    s.insert("title".into(), json!(text(row, "title")));
    s.insert("workspacePath".into(), json!(text(row, "workspace_path")));
    s.insert("supervisorAgentId".into(), json!(text(row, "supervisor_agent_id")));
    s.insert("requirePlanApproval".into(), json!(int(row, "require_plan_approval", 1) != 0));
    let status = match row.get_ref("plan_status") {
        Ok(ValueRef::Text(b)) => String::from_utf8_lossy(b).into_owned(),
        _ => "IDLE".into(),
    };
    s.insert("planStatus".into(), json!(status));
    s.insert("progress".into(), number(row, "progress", 0));
    put_opt(&mut s, "rollingSummary", opt_text(row, "rolling_summary"));
    let summarized = int(row, "summarized_count", 0);
    if summarized > 0 {
        s.insert("summarizedCount".into(), json!(summarized));
    }
    s.insert("createdAt".into(), number(row, "created_at", 0));
    s.insert("updatedAt".into(), number(row, "updated_at", 0));
    Value::Object(s)
}

pub fn list_sessions(conn: &Connection) -> ApiResult<Vec<Value>> {
    let mut stmt = conn.prepare_cached("SELECT * FROM sessions ORDER BY updated_at DESC, created_at DESC")?;
    let rows = stmt.query_map([], |row| Ok(map_session(row)))?;
    Ok(rows.collect::<Result<_, _>>()?)
}

pub fn get_session(conn: &Connection, id: &str) -> ApiResult<Option<Value>> {
    let mut stmt = conn.prepare_cached("SELECT * FROM sessions WHERE id = ?")?;
    Ok(stmt.query_row([id], |row| Ok(map_session(row))).optional()?)
}

pub fn require_session(conn: &Connection, id: &str) -> ApiResult<Value> {
    get_session(conn, id)?.ok_or_else(ApiError::session_not_found)
}

pub struct NewSession {
    pub title: Option<String>,
    pub workspace_path: Option<String>,
    pub supervisor_agent_id: Option<String>,
    pub require_plan_approval: Option<bool>,
}

fn last_path_segment(path: &str) -> Option<&str> {
    path.split(['/', '\\']).rfind(|s| !s.is_empty())
}

pub fn create_session(conn: &Connection, input: NewSession, default_workspace: &str, default_supervisor: &str) -> ApiResult<Value> {
    let now = util::now_ms();
    let id = format!("sess_{}", util::uuid_prefix(8));
    let workspace =
        input.workspace_path.map(|w| w.trim().to_string()).filter(|w| !w.is_empty()).unwrap_or_else(|| default_workspace.to_string());
    let title = input
        .title
        .map(|t| t.trim().to_string())
        .filter(|t| !t.is_empty())
        .unwrap_or_else(|| format!("工作区 · {}", last_path_segment(&workspace).unwrap_or("默认会话")));
    let supervisor =
        input.supervisor_agent_id.map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).unwrap_or_else(|| default_supervisor.to_string());
    let approval = input.require_plan_approval.unwrap_or(true);
    conn.execute(
        "INSERT INTO sessions (id, title, workspace_path, supervisor_agent_id, require_plan_approval, plan_status, progress, created_at, updated_at)
         VALUES (?, ?, ?, ?, ?, 'IDLE', 0, ?, ?)",
        params![id, title, workspace, supervisor, i64::from(approval), now, now],
    )?;
    get_session(conn, &id)?.ok_or_else(|| ApiError::internal("created session not found"))
}

pub struct SessionPatch {
    pub title: Option<String>,
    pub workspace_path: Option<String>,
    pub supervisor_agent_id: Option<String>,
    pub require_plan_approval: Option<bool>,
}

pub fn update_session(conn: &Connection, id: &str, patch: SessionPatch) -> ApiResult<Option<Value>> {
    let Some(existing) = get_session(conn, id)? else { return Ok(None) };
    let get = |k: &str| existing[k].as_str().unwrap_or_default().to_string();
    let title = patch.title.map(|t| t.trim().to_string()).filter(|t| !t.is_empty()).unwrap_or_else(|| get("title"));
    let workspace = patch.workspace_path.map(|w| w.trim().to_string()).filter(|w| !w.is_empty()).unwrap_or_else(|| get("workspacePath"));
    let supervisor = patch.supervisor_agent_id.unwrap_or_else(|| get("supervisorAgentId"));
    let approval = patch.require_plan_approval.unwrap_or(existing["requirePlanApproval"].as_bool().unwrap_or(true));
    let rolling = get("rollingSummary");
    let summarized = existing["summarizedCount"].as_i64().unwrap_or(0);
    let now = util::now_ms();
    conn.execute(
        "UPDATE sessions SET title = ?, workspace_path = ?, supervisor_agent_id = ?, require_plan_approval = ?, plan_status = ?, progress = ?,
             rolling_summary = ?, summarized_count = ?, updated_at = ? WHERE id = ?",
        params![title, workspace, supervisor, i64::from(approval), get("planStatus"), existing["progress"].as_f64().unwrap_or(0.0).round() as i64, rolling, summarized, now, id],
    )?;
    get_session(conn, id)
}

pub fn delete_session(conn: &Connection, id: &str) -> ApiResult<bool> {
    Ok(conn.execute("DELETE FROM sessions WHERE id = ?", [id])? > 0)
}

pub fn ensure_default_session(conn: &Connection, workspace: &str, supervisor: &str) -> ApiResult<Value> {
    if let Some(first) = list_sessions(conn)?.into_iter().next() {
        return Ok(first);
    }
    create_session(
        conn,
        NewSession {
            title: Some("默认工作区".into()),
            workspace_path: Some(workspace.into()),
            supervisor_agent_id: Some(supervisor.into()),
            require_plan_approval: Some(true),
        },
        workspace,
        supervisor,
    )
}

// ---------------------------------------------------------------------------------------------
// Messages and the windowed timeline

pub fn map_message(row: &Row) -> Value {
    let mut m = Map::new();
    m.insert("id".into(), json!(text(row, "id")));
    m.insert("sessionId".into(), json!(text(row, "session_id")));
    m.insert("senderId".into(), json!(text(row, "sender_id")));
    put_opt(&mut m, "senderName", opt_text(row, "sender_name"));
    let kind = match row.get_ref("type") {
        Ok(ValueRef::Text(b)) => String::from_utf8_lossy(b).into_owned(),
        _ => "USER_TEXT".into(),
    };
    m.insert("type".into(), json!(kind));
    m.insert("content".into(), json!(text(row, "content")));
    m.insert("attachments".into(), parse_json(row, "attachments_json").unwrap_or(json!([])));
    put_opt(&mut m, "skillUsed", opt_text(row, "skill_used"));
    put_opt(&mut m, "planPayload", parse_json(row, "plan_payload_json"));
    put_opt(&mut m, "linkedThreadId", opt_text(row, "linked_thread_id"));
    m.insert("timestamp".into(), number(row, "timestamp", 0));
    Value::Object(m)
}

pub fn list_messages(conn: &Connection, session_id: &str) -> ApiResult<Vec<Value>> {
    let mut stmt = conn.prepare_cached("SELECT * FROM messages WHERE session_id = ? ORDER BY timestamp ASC")?;
    let rows = stmt.query_map([session_id], |row| Ok(map_message(row)))?;
    Ok(rows.collect::<Result<_, _>>()?)
}

pub fn get_message(conn: &Connection, id: &str) -> ApiResult<Option<Value>> {
    let mut stmt = conn.prepare_cached("SELECT * FROM messages WHERE id = ?")?;
    Ok(stmt.query_row([id], |row| Ok(map_message(row))).optional()?)
}

pub struct NewMessage {
    pub session_id: String,
    pub sender_id: String,
    pub sender_name: Option<String>,
    pub kind: &'static str,
    pub content: String,
    pub attachments: Vec<Value>,
}

pub fn add_message(conn: &Connection, input: NewMessage) -> ApiResult<Value> {
    let id = format!("msg_{}", util::uuid_prefix(10));
    let timestamp = util::now_ms();
    let attachments = Value::Array(input.attachments);
    conn.execute(
        "INSERT INTO messages (id, session_id, sender_id, sender_name, type, content, attachments_json, skill_used, plan_payload_json, linked_thread_id, timestamp)
         VALUES (?, ?, ?, ?, ?, ?, ?, NULL, NULL, NULL, ?)",
        params![id, input.session_id, input.sender_id, input.sender_name, input.kind, input.content, attachments.to_string(), timestamp],
    )?;
    conn.execute("UPDATE sessions SET updated_at = ? WHERE id = ?", params![timestamp, input.session_id])?;
    let mut m = Map::new();
    m.insert("id".into(), json!(id));
    m.insert("sessionId".into(), json!(input.session_id));
    m.insert("senderId".into(), json!(input.sender_id));
    put_opt(&mut m, "senderName", input.sender_name);
    m.insert("type".into(), json!(input.kind));
    m.insert("content".into(), json!(input.content));
    m.insert("attachments".into(), attachments);
    m.insert("timestamp".into(), json!(timestamp));
    Ok(Value::Object(m))
}

#[derive(Default, Clone)]
pub struct Cursor {
    pub before: Option<String>,
    pub after: Option<String>,
    pub end: Option<String>,
}

const SCOPE: &str =
    "session_id=? AND type != 'THREAD_CARD' AND CASE WHEN type='SYSTEM_EVENT' THEN NOT af_timeline_noise(content) ELSE 1 END";

/// Version tag of a message as the client sees it: sha256 of its JSON, base64url, 22 characters.
pub fn message_version(message: &Value) -> String {
    util::sha256_base64url(message.to_string().as_bytes())[..22].to_string()
}

/// `timeline()` of queries-timeline.ts: an indexed (timestamp, rowid) seek, one window of
/// [`TIMELINE_SIZE`] messages, plus pending plan cards outside the window.
pub fn timeline(conn: &Connection, session_id: &str, cursor: &Cursor) -> ApiResult<Option<Value>> {
    if get_session(conn, session_id)?.is_none() {
        return Ok(None);
    }
    let key = cursor.before.as_ref().or(cursor.after.as_ref()).or(cursor.end.as_ref());
    let anchor: Option<(i64, i64)> = match key {
        Some(key) => conn
            .query_row("SELECT timestamp, rowid AS pos FROM messages WHERE session_id=? AND id=?", params![session_id, key], |r| {
                Ok((r.get::<_, Option<i64>>(0)?.unwrap_or(0), r.get(1)?))
            })
            .optional()?,
        None => None,
    };
    if anchor.is_none() && (cursor.before.is_some() || cursor.after.is_some()) {
        return Ok(None);
    }
    let comparison = if cursor.before.is_some() {
        "<"
    } else if cursor.after.is_some() {
        ">"
    } else {
        "<="
    };
    let direction = if cursor.after.is_some() { " ASC" } else { " DESC" };
    let seek = if anchor.is_some() { format!(" AND (timestamp,rowid) {comparison} (?,?)") } else { String::new() };
    let sql = format!("SELECT rowid AS pos,* FROM messages WHERE {SCOPE}{seek} ORDER BY timestamp{direction}, rowid{direction} LIMIT ?");
    let mut stmt = conn.prepare(&sql)?;
    let map = |row: &Row| Ok((int(row, "timestamp", 0), int(row, "pos", 0), text(row, "id"), map_message(row)));
    let mut rows: Vec<(i64, i64, String, Value)> = match anchor {
        Some((ts, pos)) => stmt.query_map(params![session_id, ts, pos, TIMELINE_SIZE], map)?.collect::<Result<_, _>>()?,
        None => stmt.query_map(params![session_id, TIMELINE_SIZE], map)?.collect::<Result<_, _>>()?,
    };
    if anchor.is_some() && rows.is_empty() {
        return if cursor.end.is_some() { timeline(conn, session_id, &Cursor::default()) } else { Ok(None) };
    }
    if cursor.after.is_none() {
        rows.reverse();
    }
    let total: i64 = conn.query_row(&format!("SELECT count(*) AS n FROM messages WHERE {SCOPE}"), [session_id], |r| r.get(0))?;
    let start: i64 = if anchor.is_none() {
        (total - rows.len() as i64).max(0)
    } else {
        conn.query_row(
            &format!("SELECT count(*) AS n FROM messages WHERE {SCOPE} AND (timestamp,rowid) < (?,?)"),
            params![session_id, rows[0].0, rows[0].1],
            |r| r.get(0),
        )?
    };
    if cursor.after.is_some() && (rows.len() as i64) < TIMELINE_SIZE {
        return timeline(conn, session_id, &Cursor::default());
    }
    let ids: Vec<String> = rows.iter().map(|r| r.2.clone()).collect();
    if total > rows.len() as i64 {
        let mut extra = conn.prepare(
            "SELECT rowid AS pos,* FROM messages WHERE session_id=? AND type IN ('SUPERVISOR_PLAN','PLAN_APPROVAL_CARD') AND
             CASE WHEN json_valid(plan_payload_json) THEN json_extract(plan_payload_json,'$.status')='PENDING' ELSE type='SUPERVISOR_PLAN' END",
        )?;
        let pending: Vec<(i64, i64, String, Value)> = extra.query_map([session_id], map)?.collect::<Result<_, _>>()?;
        for row in pending {
            if !ids.contains(&row.2) {
                rows.push(row);
            }
        }
        rows.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)));
    }
    let messages: Vec<Value> = rows.into_iter().map(|r| r.3).collect();
    let mut versions = Map::new();
    for message in &messages {
        versions.insert(message["id"].as_str().unwrap_or_default().to_string(), json!(message_version(message)));
    }
    Ok(Some(json!({
        "sessionId": session_id,
        "messages": messages,
        "history": { "ids": ids, "start": start, "total": total, "versions": versions },
    })))
}

/// `SessionDetail`; with a cursor the messages are one timeline window and `history` is present.
pub fn session_detail(conn: &Connection, session_id: &str, cursor: Option<&Cursor>) -> ApiResult<Option<Value>> {
    let Some(session) = get_session(conn, session_id)? else { return Ok(None) };
    let page = match cursor {
        Some(cursor) => match timeline(conn, session_id, cursor)? {
            Some(page) => Some(page),
            None => return Ok(None),
        },
        None => None,
    };
    let workspace = session["workspacePath"].as_str().unwrap_or_default().to_string();
    let mut detail = Map::new();
    detail.insert("session".into(), session);
    match page {
        Some(mut page) => {
            detail.insert("messages".into(), page["messages"].take());
            detail.insert("history".into(), page["history"].take());
        }
        None => {
            detail.insert("messages".into(), Value::Array(list_messages(conn, session_id)?));
        }
    }
    detail.insert("threads".into(), Value::Array(list_threads(conn, session_id)?));
    detail.insert("memories".into(), Value::Array(list_memories(conn, Some(&workspace))?));
    Ok(Some(Value::Object(detail)))
}

pub fn original_instruction(conn: &Connection, session_id: &str, run_id: &str) -> ApiResult<Option<String>> {
    let plan: Option<Value> = conn
        .query_row(
            "SELECT * FROM messages WHERE session_id=? AND CASE WHEN json_valid(plan_payload_json) THEN json_extract(plan_payload_json,'$.runId')=? ELSE 0 END ORDER BY timestamp,rowid LIMIT 1",
            params![session_id, run_id],
            |row| Ok(map_message(row)),
        )
        .optional()?
        .and_then(|m| m.get("planPayload").cloned());
    let Some(plan) = plan else { return Ok(None) };
    if let Some(origin) = plan["originMessageId"].as_str().filter(|s| !s.is_empty())
        && let Some(original) = get_message(conn, origin)?
        && original["sessionId"] == session_id
        && original["type"] == "USER_TEXT"
    {
        return Ok(original["content"].as_str().map(str::to_string));
    }
    Ok(plan["originalGoal"].as_str().map(str::to_string))
}

// ---------------------------------------------------------------------------------------------
// Threads (read only in this stage) and managed runs stored in app_settings

pub(crate) fn map_thread(row: &Row) -> Value {
    let mut t = Map::new();
    t.insert("id".into(), json!(text(row, "id")));
    t.insert("sessionId".into(), json!(text(row, "session_id")));
    t.insert("agentId".into(), json!(text(row, "agent_id")));
    t.insert("agentName".into(), json!(text(row, "agent_name")));
    t.insert("title".into(), json!(text(row, "title")));
    let status = match row.get_ref("status") {
        Ok(ValueRef::Text(b)) => String::from_utf8_lossy(b).into_owned(),
        _ => "PENDING".into(),
    };
    t.insert("status".into(), json!(status));
    t.insert("progress".into(), number(row, "progress", 0));
    t.insert("executionSpec".into(), json!(text(row, "execution_spec")));
    t.insert("targetFiles".into(), parse_json(row, "target_files_json").unwrap_or(json!([])));
    t.insert("attachments".into(), parse_json(row, "attachments_json").unwrap_or(json!([])));
    t.insert("latestLine".into(), json!(text(row, "latest_line")));
    t.insert("logSnapshot".into(), json!(text(row, "log_snapshot")));
    put_opt(&mut t, "receipt", parse_json(row, "receipt_json"));
    t.insert("attempt".into(), number(row, "attempt", 1));
    t.insert("maxAttempts".into(), number(row, "max_attempts", 3));
    put_opt(&mut t, "reworkReason", opt_text(row, "rework_reason"));
    put_opt(&mut t, "worktreePath", opt_text(row, "worktree_path"));
    t.insert("createdAt".into(), number(row, "created_at", 0));
    t.insert("updatedAt".into(), number(row, "updated_at", 0));
    Value::Object(t)
}

/// Managed runs (`orchestration_run:<id>` rows of app_settings), filtered like `listManagedRuns`.
pub fn list_managed_runs(conn: &Connection, session_id: Option<&str>) -> ApiResult<Vec<Value>> {
    let mut stmt =
        conn.prepare_cached("SELECT key, value_json FROM app_settings WHERE key GLOB 'orchestration_run:*' ORDER BY updated_at DESC, key")?;
    let rows: Vec<(String, String)> = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<Result<_, _>>()?;
    let mut runs = Vec::new();
    for (key, raw) in rows {
        let Ok(Value::Object(mut run)) = serde_json::from_str::<Value>(&raw) else { continue };
        let run_id = key["orchestration_run:".len()..].to_string();
        let declared = run.get("runId").and_then(Value::as_str).filter(|s| !s.is_empty());
        let session = run.get("sessionId").and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_string);
        if run_id.is_empty() || declared.is_some_and(|d| d != run_id) || !run.get("threadIds").is_some_and(Value::is_array) {
            continue;
        }
        let Some(session) = session else { continue };
        if session_id.is_some_and(|wanted| wanted != session) {
            continue;
        }
        run.insert("runId".into(), json!(run_id));
        runs.push(Value::Object(run));
    }
    Ok(runs)
}

pub fn list_threads(conn: &Connection, session_id: &str) -> ApiResult<Vec<Value>> {
    let mut stmt = conn.prepare_cached("SELECT * FROM thread_nodes WHERE session_id = ? ORDER BY created_at ASC")?;
    let mut threads: Vec<Value> = stmt.query_map([session_id], |row| Ok(map_thread(row)))?.collect::<Result<_, _>>()?;
    let recent = threads.len().saturating_sub(8);
    for (index, thread) in threads.iter_mut().enumerate() {
        let finished = matches!(thread["status"].as_str(), Some("DONE") | Some("FAILED"));
        if index < recent
            && finished
            && let Some(log) = thread["logSnapshot"].as_str()
            && log.chars().count() > MAX_OLD_THREAD_LOG_SNAPSHOT_CHARS
        {
            thread["logSnapshot"] = json!(util::tail_chars(log, MAX_OLD_THREAD_LOG_SNAPSHOT_CHARS));
        }
    }
    // After a restart the run map is gone; only the display is corrected, as in getSessionDetail.
    let runs = list_managed_runs(conn, Some(session_id))?;
    for thread in threads.iter_mut() {
        let id = thread["id"].as_str().unwrap_or_default().to_string();
        let Some(run) = runs.iter().find(|r| r["threadIds"].as_array().is_some_and(|ids| ids.iter().any(|t| t == &json!(id)))) else {
            continue;
        };
        thread["runId"] = run["runId"].clone();
        let latest = thread["latestLine"].as_str().unwrap_or_default();
        if thread["status"] == "FAILED"
            && thread["receipt"]["status"] == "PASSED"
            && ["验收通过，尚未合入", "已回传，本轮未通过或待验收"].contains(&latest)
        {
            thread["status"] = json!("DONE");
            thread["progress"] = json!(100);
        }
    }
    Ok(threads)
}

// ---------------------------------------------------------------------------------------------
// Project memories

fn map_memory(row: &Row) -> Value {
    let category = text(row, "category");
    let category =
        if ["preference", "architecture", "pitfall", "experience"].contains(&category.as_str()) { category } else { "experience".into() };
    json!({
        "id": text(row, "id"),
        "workspacePath": text(row, "workspace_path"),
        "ruleSummary": text(row, "rule_summary"),
        "category": category,
        "pinned": int(row, "pinned", 0) != 0,
        "updatedAt": number(row, "updated_at", 0),
    })
}

pub fn list_memories(conn: &Connection, workspace: Option<&str>) -> ApiResult<Vec<Value>> {
    let rows = match workspace {
        Some(w) => {
            let mut stmt =
                conn.prepare_cached("SELECT * FROM project_memories WHERE workspace_path = ? ORDER BY pinned DESC, updated_at DESC")?;
            stmt.query_map([w], |row| Ok(map_memory(row)))?.collect::<Result<Vec<_>, _>>()?
        }
        None => {
            let mut stmt = conn.prepare_cached("SELECT * FROM project_memories ORDER BY pinned DESC, updated_at DESC")?;
            stmt.query_map([], |row| Ok(map_memory(row)))?.collect::<Result<Vec<_>, _>>()?
        }
    };
    Ok(rows)
}

pub fn get_memory(conn: &Connection, id: &str) -> ApiResult<Option<Value>> {
    let mut stmt = conn.prepare_cached("SELECT * FROM project_memories WHERE id = ?")?;
    Ok(stmt.query_row([id], |row| Ok(map_memory(row))).optional()?)
}

/// `normalizeMemoryKey`: lower case without spaces and common punctuation.
fn memory_key(text: &str) -> String {
    text.trim().to_lowercase().chars().filter(|c| !c.is_whitespace() && !",，。、；;：:！!？?`'\"()（）".contains(*c)).collect()
}

pub struct MemoryInput {
    pub id: Option<String>,
    pub workspace_path: String,
    pub rule_summary: String,
    pub category: Option<String>,
    pub pinned: Option<bool>,
}

/// `upsertMemory` / `addMemory`, including the near-duplicate merge among the 12 newest.
pub fn upsert_memory(conn: &Connection, input: MemoryInput) -> ApiResult<Value> {
    let existing = match &input.id {
        Some(id) => get_memory(conn, id)?,
        None => None,
    };
    let now = util::now_ms();
    if let Some(existing) = existing {
        let summary = Some(input.rule_summary.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| existing["ruleSummary"].as_str().unwrap_or_default().to_string());
        let category = input.category.unwrap_or_else(|| existing["category"].as_str().unwrap_or("experience").to_string());
        let pinned = input.pinned.unwrap_or(existing["pinned"].as_bool().unwrap_or(false));
        let id = existing["id"].as_str().unwrap_or_default().to_string();
        conn.execute(
            "UPDATE project_memories SET rule_summary = ?, category = ?, pinned = ?, updated_at = ? WHERE id = ?",
            params![summary, category, i64::from(pinned), now, id],
        )?;
        return Ok(
            json!({ "id": id, "workspacePath": existing["workspacePath"], "ruleSummary": summary, "category": category, "pinned": pinned, "updatedAt": now }),
        );
    }
    let trimmed = input.rule_summary.trim().to_string();
    let key = memory_key(&trimmed);
    if !key.is_empty() {
        let recent = list_memories(conn, Some(&input.workspace_path))?;
        if let Some(duplicate) = recent.iter().take(12).find(|m| memory_key(m["ruleSummary"].as_str().unwrap_or_default()) == key) {
            return upsert_memory(
                conn,
                MemoryInput {
                    id: duplicate["id"].as_str().map(str::to_string),
                    workspace_path: input.workspace_path,
                    rule_summary: trimmed,
                    category: input.category.or_else(|| duplicate["category"].as_str().map(str::to_string)),
                    pinned: input.pinned.or(duplicate["pinned"].as_bool()),
                },
            );
        }
    }
    let id = format!("mem_{}", util::uuid_prefix(8));
    let category = input.category.unwrap_or_else(|| "experience".into());
    let pinned = input.pinned.unwrap_or(false);
    conn.execute(
        "INSERT INTO project_memories (id, workspace_path, rule_summary, category, pinned, updated_at) VALUES (?, ?, ?, ?, ?, ?)",
        params![id, input.workspace_path, trimmed, category, i64::from(pinned), now],
    )?;
    Ok(
        json!({ "id": id, "workspacePath": input.workspace_path, "ruleSummary": trimmed, "category": category, "pinned": pinned, "updatedAt": now }),
    )
}

pub fn delete_memory(conn: &Connection, id: &str) -> ApiResult<bool> {
    Ok(conn.execute("DELETE FROM project_memories WHERE id = ?", [id])? > 0)
}

// ---------------------------------------------------------------------------------------------
// Providers and custom agents

fn map_provider(row: &Row, secrets: &SecretBox, masked_only: bool) -> Value {
    let id = text(row, "id");
    let raw_key = secrets.open_or_empty(&id, &text(row, "api_key"));
    let masked = mask_api_key(&raw_key);
    let kind = match row.get_ref("type") {
        Ok(ValueRef::Text(b)) => String::from_utf8_lossy(b).into_owned(),
        _ => "openai-compatible".into(),
    };
    let mut p = Map::new();
    p.insert("id".into(), json!(id));
    p.insert("name".into(), json!(text(row, "name")));
    p.insert("type".into(), json!(kind));
    p.insert("baseUrl".into(), json!(text(row, "base_url")));
    p.insert("apiKey".into(), json!(if masked_only { masked.clone() } else { raw_key }));
    p.insert("maskedApiKey".into(), json!(masked));
    p.insert("models".into(), parse_json(row, "models_json").unwrap_or(json!([])));
    put_opt(&mut p, "selectedModel", opt_text(row, "selected_model"));
    p.insert("isVerified".into(), json!(int(row, "is_verified", 0) != 0));
    p.insert("updatedAt".into(), number(row, "updated_at", 0));
    Value::Object(p)
}

/// Providers with masked keys only (the only form that leaves the kernel).
pub fn list_providers(conn: &Connection, secrets: &SecretBox) -> ApiResult<Vec<Value>> {
    let mut stmt = conn.prepare_cached("SELECT * FROM providers ORDER BY updated_at DESC")?;
    let rows = stmt.query_map([], |row| Ok(map_provider(row, secrets, true)))?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// Whether a provider can serve an API agent (`apiKey` present or verified) and its selected model.
pub fn provider_readiness(conn: &Connection, secrets: &SecretBox) -> ApiResult<Vec<(String, bool, Option<String>)>> {
    let mut stmt = conn.prepare_cached("SELECT * FROM providers")?;
    let rows = stmt.query_map([], |row| {
        let p = map_provider(row, secrets, false);
        let ready = !p["apiKey"].as_str().unwrap_or_default().is_empty() || p["isVerified"].as_bool().unwrap_or(false);
        Ok((p["id"].as_str().unwrap_or_default().to_string(), ready, p["selectedModel"].as_str().map(str::to_string)))
    })?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// Providers as routing reads them: no key, only `hasKey` beside `isVerified`.
pub fn routing_providers(conn: &Connection, secrets: &SecretBox) -> ApiResult<Vec<Value>> {
    let mut stmt = conn.prepare_cached("SELECT * FROM providers ORDER BY updated_at DESC")?;
    let rows = stmt.query_map([], |row| {
        let mut p = map_provider(row, secrets, false);
        let has_key = !p["apiKey"].as_str().unwrap_or_default().trim().is_empty();
        if let Value::Object(map) = &mut p {
            map.remove("apiKey");
            map.remove("maskedApiKey");
            map.insert("hasKey".into(), json!(has_key));
        }
        Ok(p)
    })?;
    Ok(rows.collect::<Result<_, _>>()?)
}

pub struct ProviderInput {
    pub id: Option<String>,
    pub name: String,
    pub kind: String,
    pub base_url: String,
    pub api_key: String,
    pub models: Option<Vec<String>>,
    pub selected_model: Option<String>,
    pub is_verified: Option<bool>,
}

/// Comparable endpoint: `normalizeProviderEndpoint` without a URL parser (scheme and host lower
/// case, default port and trailing slashes dropped).
pub fn normalize_endpoint(raw: &str) -> String {
    let trimmed = raw.trim();
    let Some((scheme, rest)) = trimmed.split_once("://") else { return trimmed.trim_end_matches('/').to_string() };
    let scheme = scheme.to_ascii_lowercase();
    let (authority, tail) = match rest.find(['/', '?', '#']) {
        Some(i) => rest.split_at(i),
        None => (rest, ""),
    };
    let mut host = authority.rsplit('@').next().unwrap_or_default().to_ascii_lowercase();
    for (s, port) in [("http", ":80"), ("https", ":443")] {
        if scheme == s && host.ends_with(port) {
            host.truncate(host.len() - port.len());
        }
    }
    let tail = tail.split('#').next().unwrap_or_default();
    let (path, query) = match tail.split_once('?') {
        Some((p, q)) => (p, format!("?{q}")),
        None => (tail, String::new()),
    };
    let query = if query == "?" { String::new() } else { query };
    format!("{scheme}://{host}{}{query}", path.trim_end_matches('/'))
}

/// `upsertProvider`: a masked or empty key keeps the stored value, but only for the same endpoint.
pub fn upsert_provider(conn: &Connection, secrets: &SecretBox, input: ProviderInput) -> ApiResult<Value> {
    let now = util::now_ms();
    let existing: Option<(Value, String)> = match &input.id {
        Some(id) => conn
            .query_row("SELECT * FROM providers WHERE id = ?", [id], |row| Ok((map_provider(row, secrets, false), text(row, "api_key"))))
            .optional()?,
        None => None,
    };
    let id = match (&existing, &input.id) {
        (Some((p, _)), _) => p["id"].as_str().unwrap_or_default().to_string(),
        (None, Some(id)) => id.clone(),
        (None, None) => format!("prov_{}", util::uuid_prefix(8)),
    };
    let incoming = input.api_key.trim().to_string();
    let keep = existing.is_some() && (incoming.is_empty() || incoming.contains("****"));
    if let (true, Some((p, _))) = (keep, &existing) {
        let had_key = !p["apiKey"].as_str().unwrap_or_default().is_empty();
        if had_key && normalize_endpoint(p["baseUrl"].as_str().unwrap_or_default()) != normalize_endpoint(&input.base_url) {
            return Err(ApiError::bad_request("更改了 Base URL，请重新填写 API Key", "API_KEY_REQUIRED"));
        }
    }
    let stored_key = match (&existing, keep) {
        (Some((_, stored)), true) => stored.clone(),
        _ => secrets.seal(&incoming).map_err(|e| ApiError::internal(format!("seal: {e}")))?,
    };
    let previous_models: Vec<Value> = existing.as_ref().and_then(|(p, _)| p["models"].as_array().cloned()).unwrap_or_default();
    let models: Vec<Value> = match input.models {
        Some(m) if !m.is_empty() => m.into_iter().map(Value::from).collect(),
        _ => previous_models,
    };
    let selected = input
        .selected_model
        .or_else(|| existing.as_ref().and_then(|(p, _)| p["selectedModel"].as_str().map(str::to_string)))
        .or_else(|| models.first().and_then(Value::as_str).map(str::to_string));
    let verified = input.is_verified.or_else(|| existing.as_ref().and_then(|(p, _)| p["isVerified"].as_bool())).unwrap_or(false);
    let models_json = Value::Array(models).to_string();
    if existing.is_some() {
        conn.execute(
            "UPDATE providers SET name = ?, type = ?, base_url = ?, api_key = ?, models_json = ?, selected_model = ?, is_verified = ?, updated_at = ? WHERE id = ?",
            params![input.name.trim(), input.kind, input.base_url.trim(), stored_key, models_json, selected, i64::from(verified), now, id],
        )?;
    } else {
        conn.execute(
            "INSERT INTO providers (id, name, type, base_url, api_key, models_json, selected_model, is_verified, updated_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
            params![id, input.name.trim(), input.kind, input.base_url.trim(), stored_key, models_json, selected, i64::from(verified), now],
        )?;
    }
    let saved = conn.query_row("SELECT * FROM providers WHERE id = ?", [&id], |row| Ok(map_provider(row, secrets, true)))?;
    Ok(saved)
}

pub fn delete_provider(conn: &Connection, id: &str) -> ApiResult<bool> {
    Ok(conn.execute("DELETE FROM providers WHERE id = ?", [id])? > 0)
}

/// Seals plaintext keys left by older builds (runs on every start, like `sealLegacyProviderKeys`).
pub fn seal_legacy_keys(conn: &Connection, secrets: &SecretBox) -> ApiResult<usize> {
    let rows: Vec<(String, String)> = conn
        .prepare("SELECT id, api_key FROM providers")?
        .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?.unwrap_or_default())))?
        .collect::<Result<_, _>>()?;
    let legacy: Vec<_> = rows.into_iter().filter(|(_, key)| !key.is_empty() && !crate::secret::is_sealed(key)).collect();
    if legacy.is_empty() {
        return Ok(0);
    }
    conn.execute_batch("PRAGMA secure_delete = ON; BEGIN IMMEDIATE;")?;
    let mut changed = 0;
    for (id, key) in legacy {
        let sealed = match secrets.seal(&key) {
            Ok(sealed) => sealed,
            Err(error) => {
                let _ = conn.execute_batch("ROLLBACK;");
                return Err(ApiError::internal(format!("seal: {error}")));
            }
        };
        match conn.execute("UPDATE providers SET api_key = ? WHERE id = ? AND api_key = ?", params![sealed, id, key]) {
            Ok(n) => changed += n,
            Err(error) => {
                let _ = conn.execute_batch("ROLLBACK;");
                return Err(error.into());
            }
        }
    }
    conn.execute_batch("COMMIT;")?;
    let _ = conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);");
    Ok(changed)
}

pub fn list_custom_agents(conn: &Connection) -> ApiResult<Vec<Value>> {
    let mut stmt = conn.prepare_cached("SELECT * FROM custom_agents ORDER BY created_at ASC")?;
    let rows = stmt.query_map([], |row| {
        let mut a = Map::new();
        a.insert("id".into(), json!(text(row, "id")));
        a.insert("name".into(), json!(text(row, "name")));
        a.insert("displayName".into(), json!(text(row, "display_name")));
        a.insert("providerId".into(), json!(text(row, "provider_id")));
        a.insert("modelId".into(), json!(text(row, "model_id")));
        put_opt(&mut a, "systemPrompt", opt_text(row, "system_prompt"));
        put_opt(&mut a, "roleTag", opt_text(row, "role_tag"));
        a.insert("createdAt".into(), number(row, "created_at", 0));
        Ok(Value::Object(a))
    })?;
    Ok(rows.collect::<Result<_, _>>()?)
}

// ---------------------------------------------------------------------------------------------
// Consent for other tools' config files

pub fn source_grants(conn: &Connection) -> ApiResult<Vec<(String, i64)>> {
    let mut stmt = conn.prepare_cached("SELECT source_id, granted_at FROM external_source_consents")?;
    let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
    Ok(rows.collect::<Result<_, _>>()?)
}

pub fn set_source_granted(conn: &Connection, id: &str, granted: bool) -> ApiResult<()> {
    if granted {
        conn.execute(
            "INSERT INTO external_source_consents (source_id, granted_at) VALUES (?, ?) ON CONFLICT(source_id) DO NOTHING",
            params![id, util::now_ms()],
        )?;
    } else {
        conn.execute("DELETE FROM external_source_consents WHERE source_id = ?", [id])?;
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// app_settings: workbench layout and composer drafts

pub fn read_setting(conn: &Connection, key: &str) -> ApiResult<Option<Option<Value>>> {
    let raw: Option<String> = conn.query_row("SELECT value_json FROM app_settings WHERE key=?", [key], |r| r.get(0)).optional()?;
    Ok(raw.map(|raw| serde_json::from_str(&raw).ok()))
}

pub fn write_setting(conn: &Connection, key: &str, value: &Value) -> ApiResult<()> {
    conn.execute(
        "INSERT OR REPLACE INTO app_settings(key,value_json,updated_at) VALUES (?,?,?)",
        params![key, value.to_string(), util::now_ms()],
    )?;
    Ok(())
}

const LAYOUT_KEY: &str = "workbench:v1";

fn draft_key(id: &str) -> String {
    format!("workbench:draft:v1:{id}")
}

struct Layout {
    active: Option<Value>,
    tabs: Vec<String>,
    last: Vec<(String, String)>,
}

/// `ProjectWorkbench.resolve()`: the active session and open project tabs, checked against the
/// live session list.
fn resolve_layout(conn: &Connection) -> ApiResult<Layout> {
    let sessions = list_sessions(conn)?;
    let by_id = |id: &str| sessions.iter().find(|s| s["id"] == id).cloned();
    let mut last: Vec<(String, String)> = Vec::new();
    let set_last = |last: &mut Vec<(String, String)>, path: String, id: String| match last.iter_mut().find(|(p, _)| *p == path) {
        Some(entry) => entry.1 = id,
        None => last.push((path, id)),
    };
    for s in &sessions {
        let path = s["workspacePath"].as_str().unwrap_or_default().to_string();
        if !last.iter().any(|(p, _)| *p == path) {
            last.push((path, s["id"].as_str().unwrap_or_default().to_string()));
        }
    }
    let saved = read_setting(conn, LAYOUT_KEY)?.flatten().filter(|v| {
        v["active"].is_string()
            && v["tabs"].as_array().is_some_and(|a| a.iter().all(Value::is_string))
            && v["last"].as_array().is_some_and(|a| a.iter().all(Value::is_string))
    });
    if let Some(saved) = &saved {
        for id in saved["last"].as_array().into_iter().flatten().filter_map(Value::as_str) {
            if let Some(s) = by_id(id) {
                set_last(&mut last, s["workspacePath"].as_str().unwrap_or_default().to_string(), id.to_string());
            }
        }
    }
    let mut tabs: Vec<String> = Vec::new();
    if let Some(saved) = &saved {
        for p in saved["tabs"].as_array().into_iter().flatten().filter_map(Value::as_str) {
            if last.iter().any(|(path, _)| path == p) && !tabs.iter().any(|t| t == p) {
                tabs.push(p.to_string());
            }
        }
    }
    let saved_active = saved.as_ref().and_then(|s| s["active"].as_str()).and_then(by_id);
    let first_tab = tabs.first().and_then(|t| last.iter().find(|(p, _)| p == t)).and_then(|(_, id)| by_id(id));
    let active = saved_active.or(first_tab).or_else(|| sessions.first().cloned());
    if let Some(active) = &active {
        let path = active["workspacePath"].as_str().unwrap_or_default().to_string();
        if !tabs.contains(&path) {
            tabs.push(path.clone());
        }
        set_last(&mut last, path, active["id"].as_str().unwrap_or_default().to_string());
    }
    Ok(Layout { active, tabs, last })
}

pub fn active_session(conn: &Connection) -> ApiResult<Option<Value>> {
    Ok(resolve_layout(conn)?.active)
}

/// Pins the first displayed session before anything can reorder history (`initialize()`).
pub fn initialize_layout(conn: &Connection) -> ApiResult<()> {
    if read_setting(conn, LAYOUT_KEY)?.is_some() {
        return Ok(());
    }
    let layout = resolve_layout(conn)?;
    if let Some(active) = layout.active {
        let last: Vec<String> = layout.last.into_iter().map(|(_, id)| id).collect();
        write_setting(conn, LAYOUT_KEY, &json!({ "active": active["id"], "tabs": layout.tabs, "last": last }))?;
    }
    Ok(())
}

pub struct Draft {
    pub revision: i64,
    pub text: String,
    pub attachment_ids: Vec<String>,
}

/// Validates a stored or submitted draft: `{revision: int >= 0, text: <= 250 000 chars,
/// attachmentIds: <= 100 non-empty strings}` and nothing else.
pub fn parse_draft(value: &Value) -> Option<Draft> {
    let object = value.as_object()?;
    if object.keys().any(|k| !["revision", "text", "attachmentIds"].contains(&k.as_str())) {
        return None;
    }
    let revision = object.get("revision")?;
    let revision = revision.as_i64().filter(|r| *r >= 0 && revision.is_i64() || revision.is_u64())?;
    let text = object.get("text")?.as_str()?;
    if text.encode_utf16().count() > 250_000 {
        return None;
    }
    let ids = object.get("attachmentIds")?.as_array()?;
    if ids.len() > 100 {
        return None;
    }
    let attachment_ids = ids.iter().map(|v| v.as_str().filter(|s| !s.is_empty()).map(str::to_string)).collect::<Option<Vec<_>>>()?;
    Some(Draft { revision, text: text.to_string(), attachment_ids })
}

fn load_draft(conn: &Connection, id: &str) -> ApiResult<Draft> {
    require_session(conn, id)?;
    match read_setting(conn, &draft_key(id))? {
        None => Ok(Draft { revision: 0, text: String::new(), attachment_ids: Vec::new() }),
        Some(stored) => stored.as_ref().and_then(parse_draft).ok_or_else(|| ApiError::internal("stored draft is malformed")),
    }
}

pub fn attachments_by_ids(conn: &Connection, ids: &[String]) -> ApiResult<Vec<Value>> {
    let mut found = Vec::new();
    let mut stmt = conn.prepare_cached("SELECT * FROM attachments WHERE id = ?")?;
    for id in ids {
        if let Some(a) = stmt.query_row([id], |row| Ok(map_attachment(row))).optional()? {
            found.push(a);
        }
    }
    Ok(found)
}

pub fn map_attachment(row: &Row) -> Value {
    let mut a = Map::new();
    a.insert("id".into(), json!(text(row, "id")));
    a.insert("sessionId".into(), json!(text(row, "session_id")));
    a.insert("filename".into(), json!(text(row, "filename")));
    a.insert("originalName".into(), json!(text(row, "original_name")));
    a.insert("mimeType".into(), json!(text(row, "mime_type")));
    a.insert("size".into(), number(row, "size", 0));
    let kind = match row.get_ref("kind") {
        Ok(ValueRef::Text(b)) => String::from_utf8_lossy(b).into_owned(),
        _ => "document".into(),
    };
    a.insert("kind".into(), json!(kind));
    a.insert("localPath".into(), json!(text(row, "local_path")));
    a.insert("url".into(), json!(text(row, "url")));
    put_opt(&mut a, "previewText", opt_text(row, "preview_text"));
    a.insert("createdAt".into(), number(row, "created_at", 0));
    Value::Object(a)
}

pub fn draft(conn: &Connection, id: &str) -> ApiResult<Value> {
    let d = load_draft(conn, id)?;
    let files = attachments_by_ids(conn, &d.attachment_ids)?;
    let attachments: Vec<Value> =
        d.attachment_ids.iter().filter_map(|aid| files.iter().find(|f| f["id"] == aid.as_str() && f["sessionId"] == id).cloned()).collect();
    Ok(json!({ "revision": d.revision, "text": d.text, "attachments": attachments }))
}

/// Saves when the revision matches; `409` with the TypeScript message otherwise.
pub fn save_draft(conn: &Connection, id: &str, value: Draft) -> ApiResult<Value> {
    conn.execute_batch("BEGIN IMMEDIATE")?;
    let result = (|| {
        let current = load_draft(conn, id)?;
        if value.revision != current.revision {
            return Err(ApiError::conflict("草稿已在其他窗口更新，请保留文本并刷新", None));
        }
        let files = attachments_by_ids(conn, &value.attachment_ids)?;
        if files.len() != value.attachment_ids.len() || files.iter().any(|f| f["sessionId"] != id) {
            return Err(ApiError::conflict("附件不属于本会话", None));
        }
        let revision = current.revision + 1;
        write_setting(conn, &draft_key(id), &json!({ "revision": revision, "text": value.text, "attachmentIds": value.attachment_ids }))?;
        Ok(json!({ "revision": revision }))
    })();
    match &result {
        Ok(_) => conn.execute_batch("COMMIT")?,
        Err(_) => {
            let _ = conn.execute_batch("ROLLBACK");
        }
    }
    result
}

pub fn forget_draft(conn: &Connection, id: &str) -> ApiResult<()> {
    conn.execute("DELETE FROM app_settings WHERE key=?", [draft_key(id)])?;
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// Attachments, context packs and plan status

pub fn save_attachment(conn: &Connection, a: &Value) -> ApiResult<()> {
    conn.execute(
        "INSERT INTO attachments (id, session_id, filename, original_name, mime_type, size, kind, local_path, url, preview_text, created_at)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        params![
            a["id"].as_str(),
            a["sessionId"].as_str(),
            a["filename"].as_str(),
            a["originalName"].as_str(),
            a["mimeType"].as_str(),
            a["size"].as_i64(),
            a["kind"].as_str(),
            a["localPath"].as_str(),
            a["url"].as_str(),
            a["previewText"].as_str(),
            a["createdAt"].as_i64(),
        ],
    )?;
    Ok(())
}

/// `listContextPacksBySession`, newest first.
pub fn list_context_packs(conn: &Connection, session_id: &str, limit: i64) -> ApiResult<Vec<Value>> {
    let mut stmt = conn.prepare_cached("SELECT * FROM context_packs WHERE session_id = ? ORDER BY created_at DESC LIMIT ?")?;
    let rows = stmt.query_map(params![session_id, limit.clamp(1, 100)], |row| {
        Ok(json!({
            "id": text(row, "id"),
            "sessionId": text(row, "session_id"),
            "threadId": opt_text(row, "thread_id"),
            "workspacePath": text(row, "workspace_path"),
            "taskTitle": text(row, "task_title"),
            "targetFiles": parse_json(row, "target_files_json").unwrap_or(json!([])),
            "forbiddenFiles": parse_json(row, "forbidden_files_json").unwrap_or(json!([])),
            "dependencyFiles": parse_json(row, "dependency_files_json").unwrap_or(json!([])),
            "packText": text(row, "pack_text"),
            "estimatedTokens": number(row, "estimated_tokens", 0),
            "createdAt": number(row, "created_at", 0),
        }))
    })?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// Sets `plan_status` and `updated_at`; the session as it is afterwards.
pub fn set_plan_status(conn: &Connection, id: &str, status: &str) -> ApiResult<Option<Value>> {
    conn.execute("UPDATE sessions SET plan_status = ?, updated_at = ? WHERE id = ?", params![status, util::now_ms(), id])?;
    get_session(conn, id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn endpoints_compare_like_the_typescript_kernel() {
        assert_eq!(normalize_endpoint("HTTPS://API.Example.com:443/v1/"), "https://api.example.com/v1");
        assert_eq!(normalize_endpoint("http://127.0.0.1:8080/v1?x=1"), "http://127.0.0.1:8080/v1?x=1");
        assert_eq!(normalize_endpoint("not a url/"), "not a url");
    }

    #[test]
    fn drafts_are_validated_strictly() {
        assert!(parse_draft(&json!({"revision": 0, "text": "", "attachmentIds": []})).is_some());
        for bad in [
            json!({"revision": -1, "text": "", "attachmentIds": []}),
            json!({"revision": 1.5, "text": "", "attachmentIds": []}),
            json!({"revision": 0, "text": 3, "attachmentIds": []}),
            json!({"revision": 0, "text": "", "attachmentIds": [""]}),
            json!({"revision": 0, "text": "", "attachmentIds": [], "extra": 1}),
            json!({"revision": 0, "text": ""}),
            json!(null),
        ] {
            assert!(parse_draft(&bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn memory_keys_ignore_case_space_and_punctuation() {
        assert_eq!(memory_key(" Use pnpm，不要 npm! "), "usepnpm不要npm");
    }
}
