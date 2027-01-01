//! The turn a scheduled task begins (block O4c). Nobody is sent to work in it before the user in
//! person approved its plan, whatever the session's setting for plan approval says meanwhile.
//!
//! What this rests on is stored with the message, never held in memory: `messages.source_json`
//! says a task posted it and outlives the task and the kernel; `messages.planning_open` counts what
//! is planning for it right now. The MCP process reads the same two columns.
//!
//! The turn lasts until the user's next message in person. A plan revision (`修改意见：…`) belongs
//! to the turn it revises and does not end it.

use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};

use super::intent::is_revision_note;
use crate::error::{ApiError, ApiResult};
use crate::server::Shared;
use crate::{logging, repo};

/// The refusal's code, and what it says (docs/kernel-contract/README.md "Scheduled tasks").
pub const NEEDS_APPROVAL: &str = "SCHEDULED_TURN_NEEDS_APPROVAL";
pub const NEEDS_APPROVAL_TEXT: &str = "这一轮是定时任务发起的，要等你批准方案后才能派活";
/// What the run row says of a turn the end of the app cut off.
const CUT_OFF: &str = "应用在规划途中退出了";

/// `ChatMessage.source` of a message a scheduled task posted.
pub fn source(schedule_id: &str, name: &str) -> Value {
    json!({ "kind": "schedule", "scheduleId": schedule_id, "name": name })
}

/// The stored source. A text that cannot be read still counts as a scheduled task's: only a message
/// without any source is the user's own.
pub fn read_source(raw: &str) -> Value {
    let found: Option<Value> = serde_json::from_str(raw).ok();
    let text = |key: &str| found.as_ref().and_then(|v| v[key].as_str()).unwrap_or_default().to_string();
    source(&text("scheduleId"), &text("name"))
}

/// How memory and prompts name who said a scheduled message; `None` for the user's own.
pub fn speaker(message: &Value) -> Option<String> {
    let source = message.get("source").filter(|s| !s.is_null())?;
    Some(match source["name"].as_str().unwrap_or_default() {
        "" => "定时任务（由用户设定）".to_string(),
        name => format!("定时任务「{name}」（由用户设定）"),
    })
}

/// `speaker` of a stored message.
pub async fn said_by(state: &Shared, message_id: Option<&str>) -> Result<Option<String>, String> {
    let Some(id) = message_id.map(str::to_string) else { return Ok(None) };
    let message = state.db.call(move |conn| repo::get_message(conn, &id)).await.map_err(|e| e.message)?;
    Ok(message.as_ref().and_then(speaker))
}

/// Whether a scheduled task posted this message.
pub fn is_scheduled(conn: &Connection, message_id: &str) -> rusqlite::Result<bool> {
    let found = conn.query_row("SELECT source_json IS NOT NULL FROM messages WHERE id = ?", [message_id], |r| r.get(0)).optional()?;
    Ok(found.unwrap_or(false))
}

/// Planning for a scheduled message begins, in the transaction that makes it possible.
pub fn open(conn: &Connection, message_id: &str) -> rusqlite::Result<()> {
    conn.execute("UPDATE messages SET planning_open = planning_open + 1 WHERE id = ? AND source_json IS NOT NULL", [message_id])?;
    Ok(())
}

fn close(conn: &Connection, message_id: &str) -> rusqlite::Result<()> {
    conn.execute("UPDATE messages SET planning_open = max(planning_open - 1, 0) WHERE id = ?", [message_id])?;
    Ok(())
}

/// Closes what `open` opened when the planning is over, however it ends. A stopping kernel leaves it
/// open, so the next start finds the turns it cut off.
pub struct Planning {
    state: Shared,
    message_id: String,
}

impl Planning {
    pub fn new(state: &Shared, message_id: &str) -> Planning {
        Planning { state: state.clone(), message_id: message_id.to_string() }
    }
}

impl Drop for Planning {
    fn drop(&mut self) {
        if self.state.orchestrator.shutting_down() {
            return;
        }
        let (state, id) = (self.state.clone(), std::mem::take(&mut self.message_id));
        // Without a runtime the kernel is going down; the next start closes it.
        let Ok(runtime) = tokio::runtime::Handle::try_current() else { return };
        runtime.spawn(async move {
            if let Err(error) = state.db.call(move |conn| Ok(close(conn, &id)?)).await {
                logging::error("SCHEDULE", "无法记下定时任务的规划已结束", json!({ "error": error.message }));
            }
        });
    }
}

/// The session, when its supervisor may send somebody to work without a plan the user has approved; otherwise why not.
/// To be asked again after every wait and where the run is registered: the user may have changed their mind meanwhile.
pub fn may_go_unasked(conn: &Connection, session_id: &str) -> ApiResult<Value> {
    let Some(session) = repo::get_session(conn, session_id)? else { return Err(ApiError::not_found("会话不存在", None)) };
    if session["requirePlanApproval"] != false {
        return Err(ApiError::conflict("当前会话要求先提出方案并由用户确认", None));
    }
    // The session's setting says nothing about a turn the user did not begin in person.
    if waits_for_user(conn, session_id)? {
        return Err(ApiError::conflict(NEEDS_APPROVAL_TEXT, Some(NEEDS_APPROVAL)));
    }
    Ok(session)
}

/// Whether the session is in a scheduled turn whose plan the user has not approved: then nobody may
/// be sent to work, not even with plan approval switched off.
pub fn waits_for_user(conn: &Connection, session_id: &str) -> ApiResult<bool> {
    let planning: bool =
        conn.query_row("SELECT EXISTS (SELECT 1 FROM messages WHERE session_id = ? AND planning_open > 0)", [session_id], |r| r.get(0))?;
    if planning {
        return Ok(true);
    }
    // By rowid: the order they were written in, whatever the clock did.
    let mut said = conn.prepare(
        "SELECT id, source_json IS NOT NULL, content FROM messages WHERE session_id = ? AND type = 'USER_TEXT' ORDER BY rowid DESC",
    )?;
    let mut said = said.query([session_id])?;
    let message_id: String = loop {
        let Some(row) = said.next()? else { return Ok(false) };
        // What a task says begins a turn however it reads (`schedule::gate` refuses to post a note).
        if row.get(1)? {
            break row.get(0)?;
        }
        if !is_revision_note(&row.get::<_, String>(2)?) {
            return Ok(false);
        }
    };
    // The turn's newest plan: a revision or a next stage waits for the user again. A plan the kernel
    // started without asking is a SUPERVISOR_PLAN and never counts, nor does the click that only let the
    // sentence begin (`unattended::start`).
    let approved: Option<bool> = conn
        .query_row(
            "SELECT type = 'PLAN_APPROVAL_CARD' AND json_extract(plan_payload_json, '$.status') = 'APPROVED'
               AND json_extract(plan_payload_json, '$.heldTurn') IS NULL FROM messages
             WHERE session_id = ? AND plan_payload_json IS NOT NULL AND json_extract(plan_payload_json, '$.originMessageId') = ?
             ORDER BY rowid DESC LIMIT 1",
            params![session_id, message_id],
            |r| r.get::<_, Option<bool>>(0),
        )
        .optional()?
        .flatten();
    Ok(approved != Some(true))
}

/// At start: turns whose planning the last kernel took down with it. Their runs say so, and nothing
/// counts as planning any more. How many there were. Most starts find none; those only read, so another
/// process that writes for long cannot hold them up.
pub fn settle_cut_off(conn: &mut Connection) -> ApiResult<usize> {
    if !conn.query_row("SELECT EXISTS (SELECT 1 FROM messages WHERE planning_open > 0)", [], |r| r.get(0))? {
        return Ok(0);
    }
    // Everything is read again below: it may have changed while this waited for the write lock.
    let tx = conn.transaction()?;
    let open: Vec<String> = tx
        .prepare(
            "SELECT m.id FROM messages m WHERE m.planning_open > 0 AND NOT EXISTS (
               SELECT 1 FROM messages p WHERE p.session_id = m.session_id AND p.plan_payload_json IS NOT NULL
                 AND json_extract(p.plan_payload_json, '$.originMessageId') = m.id
                 AND NOT (json_extract(p.plan_payload_json, '$.heldTurn') IS NOT NULL
                          AND json_extract(p.plan_payload_json, '$.status') = 'APPROVED'))",
        )?
        .query_map([], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    let mut noted = 0;
    for id in &open {
        noted += usize::from(crate::schedule::store::mark_turn_failed(&tx, id, CUT_OFF)?.is_some());
        super::unattended::tell_cut_off(&tx, id)?;
    }
    tx.execute("UPDATE messages SET planning_open = 0 WHERE planning_open > 0", [])?;
    tx.commit()?;
    Ok(noted)
}

/// Notes on the run what a turn broke off with. After `begin_turn` handed it over: the lock keeps
/// the two announcements of the run in order.
pub async fn failed(state: &Shared, message_id: &str, error: &str) {
    let _posting = state.hub.posting.lock().await;
    let (id, detail) = (message_id.to_string(), error.to_string());
    match state.db.call(move |conn| crate::schedule::store::turn_failed(conn, &id, &detail)).await {
        Ok(Some((run, schedule))) => crate::schedule::tick::announce_run(state, &run, &schedule),
        Ok(None) => {}
        Err(error) => logging::error("SCHEDULE", "无法记下定时任务规划失败", json!({ "error": error.message })),
    }
}

#[cfg(test)]
#[path = "scheduled_turn_tests.rs"]
mod tests;
