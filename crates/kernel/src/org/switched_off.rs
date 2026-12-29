//! What the user is told after the limits went off in spite of damage: that they are off, that he had the switch
//! mended, and which rules of the company were lost with it. Kept as one `app_settings` row, written in the
//! transaction that switches them off, so that a reload or a restart does not lose it. It is only ever shown:
//! whether limits hold is the switch's to say (`unreadable::limits_hold`), and nothing asks this row for it.

use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::unreadable;
use crate::util;

pub const SETTINGS_KEY: &str = "org:switched-off:v1";

/// A rule of the company, by its name in `OrgRules`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Rule {
    SubtreeDispatch,
    ReviewerOutranks,
}

/// `OrgSwitchedOff`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Note {
    pub at: i64,
    /// The user had the switch mended (`unreadable::repair_switch`).
    pub repaired: bool,
    /// Could not be read, and were written down as off.
    pub rules_lost: Vec<Rule>,
}

impl Note {
    pub fn new(repaired: bool, rules_lost: Vec<Rule>) -> Self {
        Note { at: util::now_ms(), repaired, rules_lost }
    }
}

pub fn write(conn: &Connection, note: &Note) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT OR REPLACE INTO app_settings (key, value_json, updated_at) VALUES (?1, ?2, ?3)",
        params![SETTINGS_KEY, serde_json::to_string(note).expect("plain data"), note.at],
    )?;
    Ok(())
}

/// The limits go on again: what is told of their being off is over.
pub fn forget(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute("DELETE FROM app_settings WHERE key = ?1", [SETTINGS_KEY])?;
    Ok(())
}

/// `None` as well where the limits do not read off now, or the row cannot be read or is none of ours.
pub fn read(conn: &Connection) -> Option<Note> {
    if !unreadable::limits_hold(conn).is_ok_and(|on| !on) {
        return None;
    }
    let row = conn.query_row("SELECT value_json FROM app_settings WHERE key = ?1", [SETTINGS_KEY], |r| r.get::<_, String>(0));
    serde_json::from_str(&row.optional().ok()??).ok()
}

/// `shown` (`OrgSnapshot`) with the note as `switchedOff`; without one it stays as it is.
pub fn told_with(conn: &Connection, mut shown: Value) -> Value {
    if let Some(note) = read(conn) {
        shown["switchedOff"] = json!(note);
    }
    shown
}
