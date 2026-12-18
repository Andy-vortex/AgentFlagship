//! Equipment: an owned item goes into one of a member's five slots (`validate::APPAREL_SLOTS`).
//! Equipping costs nothing and writes no ledger entry.

use rusqlite::Connection;
use serde_json::Value;

use crate::error::{ApiError, ApiResult};

/// Puts `owned_id` into `slot` of `agent_id` (replacing what was there) and returns the member's
/// `MemberProfile`. `known`: the member is in the current agent list.
pub fn equip(conn: &mut Connection, agent_id: &str, slot: &str, owned_id: &str, known: bool) -> ApiResult<Value> {
    let _ = (conn, agent_id, slot, owned_id, known);
    Err(ApiError::not_implemented())
}

/// Empties `slot` of `agent_id`; returns the `MemberProfile` and whether anything changed.
pub fn unequip(conn: &mut Connection, agent_id: &str, slot: &str, known: bool) -> ApiResult<(Value, bool)> {
    let _ = (conn, agent_id, slot, known);
    Err(ApiError::not_implemented())
}
