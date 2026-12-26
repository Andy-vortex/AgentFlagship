//! Who may lead a session and plan for it (P1), and whom a plan may be drafted for (P4, P5 and G1), in
//! the form the routes and the planning ask. What is allowed is decided in `effective`; here an answer
//! gets its name, its sentence and its code. While nothing is enforced nothing is refused and every list
//! stays as it is.
//!
//! The supervisor is always the session's current one. A session may name him as the user typed it
//! (`Claude`), and the orchestrator finds the member all the same, so the member found is the one asked.

use rusqlite::Connection;
use serde_json::Value;

use super::effective::Applied;
use crate::error::{ApiError, ApiResult};
use crate::orchestrator::planner::find_agent;
use crate::server::AppState;

/// 409 when a plan cannot begin because no member may be given a task of it.
pub const NO_WORKERS_CODE: &str = "ORG_NO_WORKERS";
/// What the user is told then.
pub const NO_WORKERS: &str = "组织架构里没有可以接活的成员。可以在“设置 → 团队 → 组织架构”里改。";

/// The id of the member the orchestrator would use for `id`.
pub fn member<'a>(agents: &'a [Value], id: &'a str) -> &'a str {
    find_agent(agents, id).and_then(|a| a["id"].as_str()).unwrap_or(id)
}

/// P1: 409 `SUPERVISOR_NOT_PERMITTED` with the sentence for the user.
pub fn permitted(org: &Applied, agents: &[Value], supervisor: &str) -> ApiResult<()> {
    let id = member(agents, supervisor);
    org.may_supervise(id).map_err(|refusal| {
        let name = find_agent(agents, id).and_then(|a| a["displayName"].as_str()).unwrap_or(id);
        ApiError::conflict(refusal.message(name), Some(refusal.code.as_str()))
    })
}

/// P1 inside the write that makes `new` the supervisor in place of `old`; who stays is not asked. The
/// organization and the members are read in the transaction of `conn`, which begins as a write: read
/// before it, a switch turned on in between would meet a list of nobody. Nobody is looked up while
/// nothing is enforced.
pub fn may_take_over(state: &AppState, conn: &Connection, old: Option<&str>, new: &str) -> ApiResult<()> {
    let org = Applied::now(conn)?;
    if !org.in_force() {
        return Ok(());
    }
    let agents = state.agents_in(conn, None)?;
    if old.is_some_and(|old| member(&agents, old) == member(&agents, new)) {
        return Ok(());
    }
    permitted(&org, &agents, new)
}

/// Who may be routed to as the planner of `supervisor`'s session: nobody while he may not lead it, or
/// while the organization cannot be read (`None`), which is no permission.
pub fn planners<'a>(org: Option<&'a Applied>, agents: &[Value], supervisor: &str) -> impl Fn(&str) -> bool + use<'a> {
    let org = org.filter(|org| permitted(org, agents, supervisor).is_ok());
    move |id| org.is_some_and(|org| org.may_supervise(id).is_ok())
}

/// The candidates `supervisor` may plan for. When none of them is left, 409 `ORG_NO_WORKERS`: neither he
/// nor the whole list steps in for them.
pub fn roster(org: &Applied, agents: &[Value], supervisor: &str, candidates: Vec<Value>) -> ApiResult<Vec<Value>> {
    let (asked, supervisor) = (!candidates.is_empty(), member(agents, supervisor));
    let left: Vec<Value> = candidates.into_iter().filter(|a| org.may_plan_for(supervisor, a["id"].as_str().unwrap_or_default())).collect();
    if asked && left.is_empty() { Err(ApiError::conflict(NO_WORKERS, Some(NO_WORKERS_CODE))) } else { Ok(left) }
}
