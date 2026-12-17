//! app_settings, workbench layout, composer drafts, attachments, context packs and plan status
//! (queries-settings.ts, workbench.ts).

use rusqlite::types::ValueRef;
use rusqlite::{Connection, OptionalExtension, Row, params};
use serde_json::{Map, Value, json};

use super::{get_session, list_sessions, number, opt_text, parse_json, put_opt, require_session, text};
use crate::error::{ApiError, ApiResult};
use crate::util;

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

pub const LAYOUT_KEY: &str = "workbench:v1";

fn draft_key(id: &str) -> String {
    format!("workbench:draft:v1:{id}")
}

pub struct Layout {
    pub active: Option<Value>,
    pub tabs: Vec<String>,
    /// Project path and the last session shown in it, in first-seen order.
    pub last: Vec<(String, String)>,
}

/// `ProjectWorkbench.resolve()`: the active session and open project tabs, checked against the
/// live session list.
pub fn workbench_layout(conn: &Connection) -> ApiResult<Layout> {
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
    Ok(workbench_layout(conn)?.active)
}

/// Pins the first displayed session before anything can reorder history (`initialize()`).
pub fn initialize_layout(conn: &Connection) -> ApiResult<()> {
    if read_setting(conn, LAYOUT_KEY)?.is_some() {
        return Ok(());
    }
    let layout = workbench_layout(conn)?;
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
