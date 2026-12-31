//! Database steps of the orchestrator that the shared repository module does not have yet:
//! message patches (`updateMessage`), session status with progress, plan card lookups and the
//! routing policy row. Each function runs on the database thread inside `Db::call`.

use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};

use super::routing::{self, POLICY_KEY};
use crate::error::{ApiError, ApiResult};
use crate::{repo, util};

/// Fields `updateMessage` may change; `None` keeps the stored value.
#[derive(Clone, Default)]
pub struct MessagePatch {
    pub kind: Option<String>,
    pub content: Option<String>,
    pub skill_used: Option<Option<String>>,
    pub plan_payload: Option<Value>,
}

/// `updateMessage`: the message as it is afterwards, `None` when it does not exist. The
/// timestamp stays as it was.
pub fn update_message(conn: &Connection, id: &str, patch: MessagePatch) -> ApiResult<Option<Value>> {
    let Some(mut message) = repo::get_message(conn, id)? else { return Ok(None) };
    if let Some(kind) = patch.kind {
        message["type"] = json!(kind);
    }
    if let Some(content) = patch.content {
        message["content"] = json!(content);
    }
    if let (Some(skill), Value::Object(map)) = (patch.skill_used, &mut message) {
        match skill {
            Some(skill) => {
                map.insert("skillUsed".into(), json!(skill));
            }
            None => {
                map.remove("skillUsed");
            }
        }
    }
    if let (Some(plan), Value::Object(map)) = (patch.plan_payload, &mut message) {
        map.insert("planPayload".into(), plan);
    }
    conn.execute(
        "UPDATE messages SET type = ?, content = ?, skill_used = ?, plan_payload_json = ?, linked_thread_id = ? WHERE id = ?",
        params![
            message["type"].as_str().unwrap_or("USER_TEXT"),
            message["content"].as_str().unwrap_or_default(),
            message["skillUsed"].as_str(),
            message.get("planPayload").filter(|p| !p.is_null()).map(Value::to_string),
            message["linkedThreadId"].as_str(),
            id
        ],
    )?;
    Ok(Some(message))
}

/// `updateSession({ planStatus, progress })`; `progress` `None` keeps the stored value.
pub fn set_status(conn: &Connection, id: &str, status: &str, progress: Option<f64>) -> ApiResult<Option<Value>> {
    match progress {
        Some(p) => {
            let p = routing::js_round(p).clamp(0.0, 100.0) as i64;
            conn.execute(
                "UPDATE sessions SET plan_status = ?, progress = ?, updated_at = ? WHERE id = ?",
                params![status, p, util::now_ms(), id],
            )?;
        }
        None => {
            conn.execute("UPDATE sessions SET plan_status = ?, updated_at = ? WHERE id = ?", params![status, util::now_ms(), id])?;
        }
    }
    repo::get_session(conn, id)
}

/// `updateSession({ rollingSummary, summarizedCount })`.
pub fn set_checkpoint(conn: &Connection, id: &str, summary: &str, summarized: usize) -> ApiResult<Option<Value>> {
    conn.execute(
        "UPDATE sessions SET rolling_summary = ?, summarized_count = ?, updated_at = ? WHERE id = ?",
        params![summary, summarized as i64, util::now_ms(), id],
    )?;
    repo::get_session(conn, id)
}

pub fn add_message(conn: &Connection, session_id: &str, sender: (&str, &str), kind: &'static str, content: &str) -> ApiResult<Value> {
    repo::add_message(conn, text_message(session_id, sender, kind, content))
}

pub fn text_message(session_id: &str, sender: (&str, &str), kind: &'static str, content: &str) -> repo::NewMessage {
    repo::NewMessage {
        session_id: session_id.into(),
        sender_id: sender.0.into(),
        sender_name: Some(sender.1.into()),
        kind,
        content: content.into(),
        attachments: Vec::new(),
        skill_used: None,
        source: None,
    }
}

/// A card that waits for the user: a plan, or a due sentence to be started (`is_held_turn`).
pub fn is_pending_card(m: &Value) -> bool {
    m["type"] == "PLAN_APPROVAL_CARD" && m["planPayload"]["status"] == "PENDING"
}

/// Whether this card is a sentence that waits to be started (`unattended::hold`). It is no plan, and nothing
/// that counts or names plans may count or name it.
pub fn is_held_turn(card: &Value) -> bool {
    card["planPayload"]["heldTurn"].is_object()
}

/// What a session, and whoever leads it, waits for: a plan to be approved, or only a due sentence to be started.
pub const AWAITING_PLAN: &str = "AWAITING_PLAN_APPROVAL";
pub const AWAITING_START: &str = "AWAITING_TURN_START";

/// Which of the two its cards wait for; a plan is named before a sentence. `None`: no card waits.
pub fn waits_for(messages: &[Value]) -> Option<&'static str> {
    let mut cards = messages.iter().filter(|m| is_pending_card(m)).peekable();
    cards.peek()?;
    Some(if cards.all(is_held_turn) { AWAITING_START } else { AWAITING_PLAN })
}

/// [`waits_for`] of a stored session.
pub fn session_waits_for(conn: &Connection, session_id: &str) -> ApiResult<Option<&'static str>> {
    Ok(waits_for(&repo::list_messages(conn, session_id)?))
}

/// `getPlanCard`: the approval card of `plan_id`, by message id when one is given.
pub fn plan_card(conn: &Connection, session_id: &str, plan_id: &str, message_id: Option<&str>) -> ApiResult<Value> {
    let found = match message_id {
        Some(id) => repo::get_message(conn, id)?,
        None => repo::list_messages(conn, session_id)?.into_iter().find(|m| m["planPayload"]["planId"] == plan_id),
    };
    match found {
        Some(m) if m["sessionId"] == session_id && m["type"] == "PLAN_APPROVAL_CARD" && m["planPayload"]["planId"] == plan_id => Ok(m),
        _ => Err(ApiError::not_found(format!("Plan approval card not found: {plan_id}"), None)),
    }
}

/// `getModelRoutingPolicy`.
pub fn read_policy(conn: &Connection) -> ApiResult<Value> {
    let row: Option<(String, i64)> = conn
        .query_row("SELECT value_json, updated_at FROM app_settings WHERE key = ?", [POLICY_KEY], |r| {
            Ok((r.get(0)?, r.get::<_, Option<i64>>(1)?.unwrap_or(0)))
        })
        .optional()?;
    Ok(match row {
        None => routing::read_policy(None),
        Some((raw, updated_at)) => {
            let parsed = serde_json::from_str::<Value>(&raw).unwrap_or_else(|_| json!({}));
            routing::read_policy(Some((&parsed, updated_at)))
        }
    })
}

/// [`read_policy`], but a stored policy that is damaged is an error: with nothing granted in its place, a
/// grant would pass for one the user took back.
pub fn read_policy_whole(conn: &Connection) -> ApiResult<Value> {
    let raw: Option<String> = conn.query_row("SELECT value_json FROM app_settings WHERE key = ?", [POLICY_KEY], |r| r.get(0)).optional()?;
    if raw.is_some_and(|raw| !serde_json::from_str::<Value>(&raw).is_ok_and(|v| v.is_object())) {
        return Err(ApiError::conflict("保存的调度策略和授权读不出来", None));
    }
    read_policy(conn)
}

/// `saveModelRoutingPolicy`.
pub fn save_policy(conn: &Connection, patch: &Value) -> ApiResult<Value> {
    let current = read_policy(conn)?;
    let now = util::now_ms();
    let next = routing::apply_patch(&current, patch, now);
    conn.execute(
        "INSERT OR REPLACE INTO app_settings (key, value_json, updated_at) VALUES (?, ?, ?)",
        params![POLICY_KEY, next.to_string(), now],
    )?;
    Ok(next)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn db() -> util::TestConn {
        util::test_conn("orchestrator-store")
    }

    #[test]
    fn messages_are_patched_in_place() {
        let conn = db();
        let session = repo::ensure_default_session(&conn, "/w", "claude").unwrap();
        let sid = session["id"].as_str().unwrap();
        let m = add_message(&conn, sid, ("claude", "Claude"), "SUPERVISOR_PLAN", "正在规划").unwrap();
        let plan = json!({"planId": "plan_1", "status": "PENDING"});
        let patch = MessagePatch {
            kind: Some("PLAN_APPROVAL_CARD".into()),
            content: Some("## 方案".into()),
            plan_payload: Some(plan.clone()),
            ..MessagePatch::default()
        };
        let updated = update_message(&conn, m["id"].as_str().unwrap(), patch).unwrap().unwrap();
        assert_eq!(updated["timestamp"], m["timestamp"]);
        let stored = repo::get_message(&conn, m["id"].as_str().unwrap()).unwrap().unwrap();
        assert_eq!(stored, updated);
        assert_eq!(session_waits_for(&conn, sid).unwrap(), Some(AWAITING_PLAN));
        assert!(plan_card(&conn, sid, "plan_1", None).is_ok());
        assert!(plan_card(&conn, sid, "plan_2", None).is_err());
        let s = set_status(&conn, sid, "PLANNING", Some(10.4)).unwrap().unwrap();
        assert_eq!((s["planStatus"].as_str(), s["progress"].as_i64()), (Some("PLANNING"), Some(10)));
    }

    #[test]
    fn the_policy_round_trips() {
        let conn = db();
        assert_eq!(read_policy(&conn).unwrap()["updatedAt"], json!(0));
        let saved = save_policy(&conn, &json!({"enabled": false})).unwrap();
        let read = read_policy(&conn).unwrap();
        assert_eq!(read["enabled"], json!(false));
        assert_eq!(read, saved);
    }
}
