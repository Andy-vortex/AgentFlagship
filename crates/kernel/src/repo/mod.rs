//! Reads and writes of the tables this stage serves, ported from packages/kernel/src/db
//! (queries-timeline.ts, queries-memory.ts, queries-settings.ts, queries-runs.ts, workbench.ts,
//! consent-store.ts). Every function runs on the database thread. Answers are built as JSON in
//! the TypeScript field order, so both kernels produce the same bodies for the same rows.

use rusqlite::types::ValueRef;
use rusqlite::{Connection, OptionalExtension, Row, Transaction, TransactionBehavior, params};
use serde_json::{Map, Value, json};

use crate::error::{ApiError, ApiResult};
use crate::orchestrator::scheduled_turn;
use crate::util;

mod memories;
mod providers;
mod session_title;
mod telemetry;
mod workbench;
pub use memories::*;
pub use providers::*;
pub use session_title::*;
pub use telemetry::*;
pub use workbench::*;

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

impl NewSession {
    /// The supervisor the session begins with: the one asked for, else `default`.
    pub fn supervisor(&self, default: &str) -> String {
        self.supervisor_agent_id.as_deref().map(str::trim).filter(|s| !s.is_empty()).unwrap_or(default).to_string()
    }
}

pub fn create_session(conn: &Connection, input: NewSession, default_workspace: &str, default_supervisor: &str) -> ApiResult<Value> {
    let now = util::now_ms();
    let id = format!("sess_{}", util::uuid_prefix(8));
    let supervisor = input.supervisor(default_supervisor);
    let workspace =
        input.workspace_path.map(|w| w.trim().to_string()).filter(|w| !w.is_empty()).unwrap_or_else(|| default_workspace.to_string());
    let title = input.title.map(|t| t.trim().to_string()).filter(|t| !t.is_empty()).unwrap_or_else(|| default_session_title(&workspace));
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

/// `{ id, agentName, title }` of the threads of a session.
pub fn members_of(conn: &Connection, session: &str) -> ApiResult<Vec<Value>> {
    let mut all = conn.prepare("SELECT id, agent_name, title FROM thread_nodes WHERE session_id = ?")?;
    let read = |r: &Row| Ok(json!({ "id": text(r, "id"), "agentName": text(r, "agent_name"), "title": text(r, "title") }));
    Ok(all.query_map([session], read)?.collect::<Result<_, _>>()?)
}

pub fn ensure_default_session(conn: &Connection, workspace: &str, supervisor: &str) -> ApiResult<Value> {
    if let Some(first) = list_sessions(conn)?.into_iter().next() {
        return Ok(first);
    }
    // Looked at again with the write lock: two kernels that start on a new folder make one session, not two.
    let tx = if conn.is_autocommit() { Some(Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?) } else { None };
    if let Some(first) = list_sessions(conn)?.into_iter().next() {
        return Ok(first);
    }
    let made = create_session(
        conn,
        NewSession {
            title: Some("默认工作区".into()),
            workspace_path: Some(workspace.into()),
            supervisor_agent_id: Some(supervisor.into()),
            require_plan_approval: Some(true),
        },
        workspace,
        supervisor,
    )?;
    if let Some(tx) = tx {
        tx.commit()?;
    }
    Ok(made)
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
    put_opt(&mut m, "source", opt_text(row, "source_json").map(|raw| scheduled_turn::read_source(&raw)));
    put_opt(&mut m, "planPayload", parse_json(row, "plan_payload_json"));
    put_opt(&mut m, "linkedThreadId", opt_text(row, "linked_thread_id"));
    m.insert("timestamp".into(), number(row, "timestamp", 0));
    Value::Object(m)
}

pub fn list_messages(conn: &Connection, session_id: &str) -> ApiResult<Vec<Value>> {
    let mut stmt = conn.prepare_cached("SELECT * FROM messages WHERE session_id = ? ORDER BY timestamp ASC, rowid ASC")?;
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
    pub skill_used: Option<String>,
    /// Who said it when it was not the user in person (`scheduled_turn::source`).
    pub source: Option<Value>,
}

pub fn add_message(conn: &Connection, input: NewMessage) -> ApiResult<Value> {
    let message = message_value(input);
    insert_message(conn, &message)?;
    Ok(message)
}

pub fn new_message_id() -> String {
    format!("msg_{}", util::uuid_prefix(10))
}

/// A new message as clients see it, with its id and time; stored by [`insert_message`].
pub fn message_value(input: NewMessage) -> Value {
    let mut m = Map::new();
    m.insert("id".into(), json!(new_message_id()));
    m.insert("sessionId".into(), json!(input.session_id));
    m.insert("senderId".into(), json!(input.sender_id));
    put_opt(&mut m, "senderName", input.sender_name);
    m.insert("type".into(), json!(input.kind));
    m.insert("content".into(), json!(input.content));
    m.insert("attachments".into(), Value::Array(input.attachments));
    put_opt(&mut m, "skillUsed", input.skill_used);
    put_opt(&mut m, "source", input.source);
    m.insert("timestamp".into(), json!(util::now_ms()));
    Value::Object(m)
}

pub fn insert_message(conn: &Connection, m: &Value) -> ApiResult<()> {
    let text = |key: &str| m[key].as_str();
    conn.execute(
        "INSERT INTO messages (id, session_id, sender_id, sender_name, type, content, attachments_json, skill_used, plan_payload_json, linked_thread_id, timestamp, source_json)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, NULL, ?, ?, ?)",
        params![
            text("id"),
            text("sessionId"),
            text("senderId"),
            text("senderName"),
            text("type"),
            text("content"),
            m["attachments"].to_string(),
            text("skillUsed"),
            text("linkedThreadId"),
            m["timestamp"].as_i64(),
            m.get("source").filter(|s| !s.is_null()).map(Value::to_string)
        ],
    )?;
    conn.execute("UPDATE sessions SET updated_at = ? WHERE id = ?", params![m["timestamp"].as_i64(), text("sessionId")])?;
    Ok(())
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

    fn insert_msg(conn: &Connection, sid: &str, id: &str, kind: &str, content: &str, ts: i64, plan_payload: Option<&Value>) {
        let payload = plan_payload.map(Value::to_string);
        conn.execute(
            "INSERT INTO messages (id, session_id, sender_id, sender_name, type, content, attachments_json, skill_used, plan_payload_json, linked_thread_id, timestamp)
             VALUES (?, ?, 'user', NULL, ?, ?, '[]', NULL, ?, NULL, ?)",
            params![id, sid, kind, content, payload, ts],
        )
        .unwrap();
    }

    #[test]
    fn n12_timeline_pages_207_equal_timestamp_messages_in_both_directions() {
        let conn = util::test_conn("timeline-207");
        let sess = create_session(
            &conn,
            NewSession {
                title: None,
                workspace_path: Some("/fixture".into()),
                supervisor_agent_id: Some("lead".into()),
                require_plan_approval: None,
            },
            "/fixture",
            "lead",
        )
        .unwrap();
        let sid = sess["id"].as_str().unwrap();

        assert_eq!(timeline(&conn, sid, &Cursor::default()).unwrap().unwrap()["history"]["total"], 0);
        let mut expected = Vec::with_capacity(207);
        for i in 0..207 {
            let mid = format!("msg_{i:04}");
            insert_msg(&conn, sid, &mid, "USER_TEXT", &i.to_string(), 42, None);
            expected.push(mid);
        }
        insert_msg(&conn, sid, "noise_1", "THREAD_CARD", "内部卡片", 42, None);
        insert_msg(&conn, sid, "noise_2", "SYSTEM_EVENT", "触发第 2 次返工", 42, None);
        insert_msg(&conn, sid, "noise_3", "SYSTEM_EVENT", "未通过质检", 42, None);

        assert_eq!(session_detail(&conn, sid, None).unwrap().unwrap()["messages"].as_array().unwrap().len(), 210);
        let tail = session_detail(&conn, sid, Some(&Cursor::default())).unwrap().unwrap()["history"].clone();
        assert_eq!(tail["total"], 207);

        let tail_first = tail["ids"][0].as_str().unwrap().to_string();
        let mid = timeline(&conn, sid, &Cursor { before: Some(tail_first), ..Default::default() }).unwrap().unwrap()["history"].clone();
        let mid_first = mid["ids"][0].as_str().unwrap().to_string();
        let first = timeline(&conn, sid, &Cursor { before: Some(mid_first), ..Default::default() }).unwrap().unwrap()["history"].clone();

        assert_eq!([first["start"].as_i64(), mid["start"].as_i64(), tail["start"].as_i64()], [Some(0), Some(7), Some(107)]);
        let ids_of = |h: &Value| h["ids"].as_array().unwrap().iter().map(|v| v.as_str().unwrap().to_string()).collect::<Vec<_>>();
        let mut all = ids_of(&first);
        all.extend(ids_of(&mid));
        all.extend(ids_of(&tail));
        assert_eq!(all, expected);

        let first_last = ids_of(&first).last().unwrap().clone();
        let mid_last = ids_of(&mid).last().unwrap().clone();
        assert_eq!(timeline(&conn, sid, &Cursor { after: Some(first_last), ..Default::default() }).unwrap().unwrap()["history"], mid);
        assert_eq!(timeline(&conn, sid, &Cursor { after: Some(mid_last), ..Default::default() }).unwrap().unwrap()["history"], tail);
    }

    #[test]
    fn n12_foreign_cursor_is_rejected_and_deleted_anchor_falls_back_to_latest() {
        let conn = util::test_conn("timeline-cursor");
        let s1 = create_session(
            &conn,
            NewSession {
                title: None,
                workspace_path: Some("/a".into()),
                supervisor_agent_id: Some("lead".into()),
                require_plan_approval: None,
            },
            "/a",
            "lead",
        )
        .unwrap();
        let s2 = create_session(
            &conn,
            NewSession {
                title: None,
                workspace_path: Some("/b".into()),
                supervisor_agent_id: Some("lead".into()),
                require_plan_approval: None,
            },
            "/b",
            "lead",
        )
        .unwrap();
        let sid = s1["id"].as_str().unwrap();
        let other = s2["id"].as_str().unwrap();

        insert_msg(&conn, other, "m_foreign", "USER_TEXT", "other", 42, None);
        insert_msg(&conn, sid, "m_anchor", "USER_TEXT", "old", 42, None);
        insert_msg(&conn, sid, "m_new", "USER_TEXT", "new", 42, None);

        assert!(timeline(&conn, sid, &Cursor { before: Some("m_foreign".into()), ..Default::default() }).unwrap().is_none());
        assert!(timeline(&conn, sid, &Cursor { after: Some("m_foreign".into()), ..Default::default() }).unwrap().is_none());
        assert_eq!(
            timeline(&conn, sid, &Cursor { end: Some("m_anchor".into()), ..Default::default() }).unwrap().unwrap()["history"]["total"],
            2
        );

        conn.execute("DELETE FROM messages WHERE id = 'm_anchor'", []).unwrap();
        assert_eq!(
            timeline(&conn, sid, &Cursor { end: Some("m_anchor".into()), ..Default::default() }).unwrap(),
            timeline(&conn, sid, &Cursor::default()).unwrap()
        );
    }

    #[test]
    fn n12_pending_approval_outside_page_is_unique_released_when_resolved_and_replan_is_session_scoped() {
        let conn = util::test_conn("timeline-pending");
        let s1 = create_session(
            &conn,
            NewSession {
                title: None,
                workspace_path: Some("/a".into()),
                supervisor_agent_id: Some("lead".into()),
                require_plan_approval: None,
            },
            "/a",
            "lead",
        )
        .unwrap();
        let s2 = create_session(
            &conn,
            NewSession {
                title: None,
                workspace_path: Some("/b".into()),
                supervisor_agent_id: Some("lead".into()),
                require_plan_approval: None,
            },
            "/b",
            "lead",
        )
        .unwrap();
        let sid = s1["id"].as_str().unwrap();
        let other = s2["id"].as_str().unwrap();

        insert_msg(&conn, sid, "m_goal", "USER_TEXT", "exact original", 42, None);
        let plan = json!({
            "planId": "plan", "runId": "run", "originMessageId": "m_goal",
            "planMarkdown": "task", "status": "PENDING", "revisionCount": 0, "proposedTasks": []
        });
        insert_msg(&conn, sid, "m_card", "PLAN_APPROVAL_CARD", "task", 42, Some(&plan));
        for i in 0..101 {
            insert_msg(&conn, sid, &format!("m_{i:03}"), "USER_TEXT", "m", 42, None);
        }

        let page = timeline(&conn, sid, &Cursor::default()).unwrap().unwrap();
        assert_eq!(page["messages"].as_array().unwrap().len(), 101);
        assert_eq!(page["messages"][0]["id"], "m_card");

        let before_id = page["history"]["ids"][0].as_str().unwrap().to_string();
        let earlier = timeline(&conn, sid, &Cursor { before: Some(before_id), ..Default::default() }).unwrap().unwrap();
        let card_count = earlier["messages"].as_array().unwrap().iter().filter(|m| m["id"] == "m_card").count();
        assert_eq!(card_count, 1);

        assert_eq!(original_instruction(&conn, sid, "run").unwrap().as_deref(), Some("exact original"));
        insert_msg(&conn, other, "m_other_card", "PLAN_APPROVAL_CARD", "other", 42, Some(&plan));
        assert_eq!(original_instruction(&conn, other, "run").unwrap(), None);

        let mut approved = plan.clone();
        approved["status"] = json!("APPROVED");
        conn.execute("UPDATE messages SET plan_payload_json = ? WHERE id = 'm_card'", [approved.to_string()]).unwrap();
        assert_eq!(timeline(&conn, sid, &Cursor::default()).unwrap().unwrap()["messages"].as_array().unwrap().len(), 100);
    }

    #[test]
    fn n12_changed_text_new_rows_and_deleted_ids_update_versions() {
        let conn = util::test_conn("timeline-versions");
        let sess = create_session(
            &conn,
            NewSession {
                title: None,
                workspace_path: Some("/v".into()),
                supervisor_agent_id: Some("lead".into()),
                require_plan_approval: None,
            },
            "/v",
            "lead",
        )
        .unwrap();
        let sid = sess["id"].as_str().unwrap();

        insert_msg(&conn, sid, "m_a", "USER_TEXT", "a", 42, None);
        insert_msg(&conn, sid, "m_b", "USER_TEXT", "b", 42, None);
        insert_msg(&conn, sid, "m_c", "USER_TEXT", "c", 42, None);
        let old = timeline(&conn, sid, &Cursor::default()).unwrap().unwrap();

        conn.execute("UPDATE messages SET content = 'edited' WHERE id = 'm_a'", []).unwrap();
        conn.execute("DELETE FROM messages WHERE id = 'm_b'", []).unwrap();
        insert_msg(&conn, sid, "m_d", "USER_TEXT", "d", 42, None);
        let next = timeline(&conn, sid, &Cursor::default()).unwrap().unwrap();

        let old_v = &old["history"]["versions"];
        let next_v = &next["history"]["versions"];
        let diff: Vec<&str> = next["messages"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|m| {
                let id = m["id"].as_str().unwrap();
                old_v.get(id) != next_v.get(id)
            })
            .map(|m| m["content"].as_str().unwrap())
            .collect();
        assert_eq!(diff, ["edited", "d"]);
    }
}
