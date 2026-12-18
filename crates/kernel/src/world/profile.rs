//! The world's display name and the members' profiles (`WorldProfile`, `MemberProfile`).

use rusqlite::Connection;
use serde_json::Value;

use crate::error::{ApiError, ApiResult};

/// `WorldProfile` from the one `world_profile` row.
pub fn world_profile(conn: &Connection) -> ApiResult<Value> {
    let _ = conn;
    Err(ApiError::not_implemented())
}

/// `MemberProfile` of `agent_id` with its equipment; `known` says whether the member is in the
/// current agent list. `None` when the member has neither a profile nor a wallet and is unknown.
pub fn member_profile(conn: &Connection, agent_id: &str, known: bool) -> ApiResult<Option<Value>> {
    let _ = (conn, agent_id, known);
    Err(ApiError::not_implemented())
}

/// Every current member (`known_agents`) plus uninstalled members that still have a profile or a
/// wallet, as `MemberProfile[]`.
pub fn member_profiles(conn: &Connection, known_agents: &[String]) -> ApiResult<Vec<Value>> {
    let _ = (conn, known_agents);
    Err(ApiError::not_implemented())
}
