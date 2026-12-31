//! A member who is given one task in so many words, without a plan and without a card: `@name` in a message, and
//! `dispatch_worker` of the session's supervisor. Whoever starts such a run asks here first, before anything of the
//! session is touched. The dispatcher asks again when the task's turn comes (`dispatch::pump`); this is so that a
//! refusal leaves nothing behind.

use rusqlite::Connection;
use serde_json::Value;

use crate::error::{ApiError, ApiResult};
use crate::org::effective::{Applied, Way};
use crate::org::supervise;
use crate::server::AppState;

/// 409 with the reason when positions keep `member` from `task`, given to him by `way` in a session `supervisor` leads:
/// `ORG_ASSIGNMENT_REFUSED` with `refusals`, `ORG_POSITION_LOST` when it cannot be found what one of the two may do, or
/// the code of an organization that cannot be read. Read anew each time and never kept, as the MCP process and the
/// kernel share the database. While nothing is enforced nobody is looked up.
pub fn check(state: &AppState, conn: &Connection, supervisor: &str, member: &str, task: &Value, way: Way) -> ApiResult<()> {
    check_enforced(state, conn, supervisor, member, task, way).map(|_| ())
}

/// Same as [`check`], returning `Ok(true)` when positions are in force (and allowed the assignment)
/// or `Ok(false)` when nothing is enforced.
pub fn check_enforced(state: &AppState, conn: &Connection, supervisor: &str, member: &str, task: &Value, way: Way) -> ApiResult<bool> {
    let org = Applied::now(conn)?;
    if !org.in_force() {
        return Ok(false);
    }
    let agents = state.agents_in(conn, None)?;
    supervise::found(&org, &agents, &[supervisor, member])?;
    let (lead, resolved) = (supervise::member(&agents, supervisor), supervise::member(&agents, member));
    let refused = org.refused_assignments(&[(task, resolved, way)], lead);
    if let Some((id, refusal)) = refused.first() {
        let refusal_told = refusal.for_task(id, &supervise::name_of(&agents, resolved));
        let why = format!("没有派工：{}", refusal_told["message"].as_str().unwrap_or_default());
        return Err(ApiError::conflict(why, Some(refusal.code.as_str())).with("refusals", vec![refusal_told]));
    }
    if crate::orchestrator::planner::find_agent(&agents, member).is_none() {
        let why = format!("没有派工：成员“{member}”已不在当前团队中。");
        return Err(ApiError::conflict(why, Some("MEMBER_UNAVAILABLE")));
    }
    Ok(true)
}
