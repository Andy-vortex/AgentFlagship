//! Who may lead a session and plan for it (P1), and whom a plan may be drafted for (P4, P5 and G1), in
//! the form the routes and the planning ask. What is allowed is decided in `effective`; here an answer
//! gets its name, its sentence and its code. While nothing is enforced nothing is refused and every list
//! stays as it is.
//!
//! The supervisor is always the session's current one. A session may name him as the user typed it
//! (`Claude`), and the orchestrator finds the member all the same, so the member found is the one asked.

use rusqlite::Connection;
use serde_json::{Map, Value};

use super::effective::{self, Applied, Way};
use super::unreadable;
use crate::error::{ApiError, ApiResult};
use crate::orchestrator::planner::find_agent;
use crate::server::AppState;

/// 409 when a plan cannot begin because no member may be given a task of it.
pub const NO_WORKERS_CODE: &str = "ORG_NO_WORKERS";
/// What the user is told then.
pub const NO_WORKERS: &str = "组织架构里没有可以接活的成员。可以在“设置 → 团队 → 组织架构”里改。";

/// 409 when a run cannot begin because the position of somebody it needs cannot be found.
pub const POSITION_LOST_CODE: &str = "ORG_POSITION_LOST";

/// Whether the organization is why nothing was begun: the user is told its sentence and its code.
pub fn is_refusal(error: &ApiError) -> bool {
    error.code.is_some_and(|code| [unreadable::CODE, unreadable::NOT_READ_CODE, POSITION_LOST_CODE].contains(&code))
}

/// The id of the member the orchestrator would use for `id`.
pub fn member<'a>(agents: &'a [Value], id: &'a str) -> &'a str {
    find_agent(agents, id).and_then(|a| a["id"].as_str()).unwrap_or(id)
}

/// P1: 409 `SUPERVISOR_NOT_PERMITTED` with the sentence for the user.
pub fn permitted(org: &Applied, agents: &[Value], supervisor: &str) -> ApiResult<()> {
    let id = member(agents, supervisor);
    org.may_supervise(id).map_err(|refusal| ApiError::conflict(refusal.message(&name_of(agents, id)), Some(refusal.code.as_str())))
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

/// Those a run that begins needs: who leads its session and reviews it, whom the user named for a task,
/// and the tasks with who may do each (`lineup`).
pub struct Needed<'a> {
    pub supervisor: &'a str,
    pub locked: &'a Map<String, Value>,
    pub tasks: &'a [Value],
    pub routes: Value,
}

/// The only way to begin a run: what its record says for good (`effective::facts_of`), and who may do each
/// task. 409 when the position of somebody the run needs cannot be found (only after an edit by hand): he
/// may do nothing, so the run would work and then be stuck. The first on the list of a task is needed; one
/// who would only take over is not, and is taken off the list instead. Nobody is looked up while nothing is
/// enforced, and the lists stay as they are.
pub fn start_facts(state: &AppState, conn: &Connection, ways: &[(String, Way)], needed: Needed) -> ApiResult<(Map<String, Value>, Value)> {
    let org = Applied::now(conn)?;
    let Needed { supervisor, locked, tasks, mut routes } = needed;
    if org.in_force() {
        let agents = state.agents_in(conn, None)?;
        let lost = |id: &str| org.is_lost(member(&agents, id));
        // A task with an empty list falls to whom the card names.
        let first = tasks.iter().filter_map(|t| {
            let listed = t["id"].as_str().and_then(|id| routes[id][0]["agentId"].as_str());
            listed.or_else(|| t["agentId"].as_str())
        });
        let named = locked.values().filter_map(Value::as_str);
        found(&org, &agents, &[supervisor].into_iter().chain(named).chain(first).collect::<Vec<_>>())?;
        for list in routes.as_object_mut().into_iter().flat_map(Map::values_mut).filter_map(Value::as_array_mut) {
            list.retain(|entry| !entry["agentId"].as_str().is_some_and(lost));
        }
    }
    Ok((effective::facts_of(&org, ways), routes))
}

/// 409 `ORG_POSITION_LOST` when the position of one of `ids`, whom a run that is about to begin needs, cannot be found.
pub fn found(org: &Applied, agents: &[Value], ids: &[&str]) -> ApiResult<()> {
    let ids: Vec<&str> = ids.iter().copied().filter(|id| org.is_lost(member(agents, id))).collect();
    let gone = names(agents, ids.iter().copied());
    if gone.is_empty() {
        return Ok(());
    }
    let twin = ids.iter().any(|id| org.is_twin(member(agents, id)));
    let mend = if twin { "看体检里说的要改哪一个" } else { "重新选一个职位" };
    let why = format!(
        "这一轮没有开始：{}的{}，不知道允许做什么。请在“设置 → 团队 → 组织架构”里{mend}，或者关掉职位限制，然后再试一次。",
        effective::quoted(&gone),
        effective::lost_words(twin)
    );
    Err(ApiError::conflict(why, Some(POSITION_LOST_CODE)))
}

/// Why a run goes no further that began while the position of one of `members` (who worked on it, or
/// reviews it) could not be found already. Mending the position does not change what the run began under,
/// so the sentence says what does help.
pub fn held_up(org: &Applied, agents: &[Value], members: &[&str]) -> Option<String> {
    let ids: Vec<&str> = members.iter().copied().filter(|id| org.began_lost(id)).collect();
    let gone = names(agents, ids.iter().copied());
    if ids.iter().any(|id| org.is_twin(id)) {
        return Some(format!(
            "这一轮开始时，{}的{}，不知道允许做什么，所以没有放行。这一轮只认开始时的规定，现在改编号也不会放开它。可以在“设置 → 团队 → 组织架构”里关掉职位限制；或者按体检说的改好，再重新规划，开新的一轮。",
            effective::quoted(&gone),
            effective::lost_words(true)
        ));
    }
    (!gone.is_empty()).then(|| {
        format!(
            "这一轮开始时，{}的职位就已经在组织架构里找不到了，不知道允许做什么，所以没有放行。这一轮只认开始时的规定，现在重新选职位也不会放开它。可以在“设置 → 团队 → 组织架构”里关掉职位限制；或者重新选好职位，再重新规划，开新的一轮。",
            effective::quoted(&gone)
        )
    })
}

/// The name the user knows the member by.
pub fn name_of(agents: &[Value], id: &str) -> String {
    find_agent(agents, id).and_then(|a| a["displayName"].as_str()).unwrap_or(id).to_string()
}

fn names<'a>(agents: &[Value], ids: impl Iterator<Item = &'a str>) -> Vec<String> {
    let mut names = Vec::new();
    for name in ids.map(|id| name_of(agents, id)) {
        if !names.contains(&name) {
            names.push(name);
        }
    }
    names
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
