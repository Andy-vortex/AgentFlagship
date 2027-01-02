//! Who may lead a session and plan for it (P1), and whom a plan may be drafted for (P4, P5 and G1), in
//! the form the routes and the planning ask. What is allowed is decided in `effective`; here an answer
//! gets its name, its sentence and its code. While nothing is enforced nothing is refused and every list
//! stays as it is.
//!
//! The supervisor is always the session's current one. A session may name him as the user typed it
//! (`Claude`), and the orchestrator finds the member all the same, so the member found is the one asked.

use rusqlite::Connection;
use serde_json::{Map, Value};

use super::effective::{self, Applied, Code, Rule, Way};
use super::unreadable;
use crate::error::{ApiError, ApiResult};
use crate::orchestrator::planner::find_agent;
use crate::orchestrator::runs;
use crate::server::AppState;

/// 409 when a plan cannot begin because no member may be given a task of it.
pub const NO_WORKERS_CODE: &str = "ORG_NO_WORKERS";
/// What the user is told then.
pub const NO_WORKERS: &str = "组织架构里没有可以接活的成员。可以在“设置 → 团队 → 组织架构”里改。";

/// 409 when a run cannot begin because the position of somebody it needs cannot be found.
pub const POSITION_LOST_CODE: &str = "ORG_POSITION_LOST";

/// How a sentence begins that tells why nobody was given anything.
pub const NOT_GIVEN: &str = "没有派工：";

/// Whether the organization is why nothing was begun: the user is told its sentence and its code.
pub fn is_refusal(error: &ApiError) -> bool {
    let unfit = [Code::SupervisorNotPermitted, Code::ReviewNotPermitted, Code::ReviewRank].map(Code::as_str);
    let known = |code| [unreadable::CODE, unreadable::NOT_READ_CODE, POSITION_LOST_CODE].contains(&code) || unfit.contains(&code);
    error.code.is_some_and(known)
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

impl Needed<'_> {
    /// Whom the user named, then the first on the list of each task. A task with an empty list falls to whom the card
    /// names.
    fn workers(&self) -> Vec<String> {
        let first = self.tasks.iter().filter_map(|t| {
            let listed = t["id"].as_str().and_then(|id| self.routes[id][0]["agentId"].as_str());
            listed.or_else(|| t["agentId"].as_str())
        });
        self.locked.values().filter_map(Value::as_str).chain(first).map(str::to_string).collect()
    }

    /// The lists without those `org` keeps from going on in somebody's place: whose position cannot be found, and whom
    /// the supervisor does not rank above, as he could not review the run then.
    fn lists(self, org: &Applied, agents: &[Value]) -> Value {
        let Needed { supervisor, mut routes, .. } = self;
        let lead = member(agents, supervisor);
        let out = |id: &str| {
            let id = member(agents, id);
            org.is_lost(id) || org.may_review(lead, &[id]).is_err_and(|refusal| refusal.rule == Rule::G2)
        };
        for list in routes.as_object_mut().into_iter().flat_map(Map::values_mut).filter_map(Value::as_array_mut) {
            list.retain(|entry| !entry["agentId"].as_str().is_some_and(out));
        }
        routes
    }
}

/// The only way to begin a run: what its record says for good (`effective::facts_of`), and who may do each
/// task. 409 when the position of somebody the run needs cannot be found (only after an edit by hand): he
/// may do nothing, so the run would work and then be stuck. The first on the list of a task is needed; one
/// who would only take over is not, and is taken off the list instead. So it is with G2. 409 also when the
/// supervisor could not see the run through ([`sees_through`]). Nobody is looked up while nothing is
/// enforced, and the lists stay as they are.
pub fn start_facts(state: &AppState, conn: &Connection, ways: &[(String, Way)], needed: Needed) -> ApiResult<(Map<String, Value>, Value)> {
    let org = Applied::now(conn)?;
    if !org.in_force() {
        return Ok((effective::facts_of(&org, ways), needed.routes));
    }
    let agents = state.agents_in(conn, None)?;
    let workers = needed.workers();
    let workers: Vec<&str> = workers.iter().map(String::as_str).collect();
    found(&org, &agents, &[needed.supervisor].into_iter().chain(workers.iter().copied()).collect::<Vec<_>>())?;
    sees_through(&org, &agents, needed.supervisor, &workers)?;
    Ok((effective::facts_of(&org, ways), needed.lists(&org, &agents)))
}

/// Before starting one more member for a run that is already on record (waiting, reassigned, downstream,
/// or reworked): asks the same question as [`still_begins`] (`held_up` + [`sees_through`]) against the
/// run's `Applied::for_run`, everyone who has already worked on it, and `workers` about to be given work.
pub fn may_start_member(org: &Applied, agents: &[Value], supervisor: &str, attempts: &[Value], workers: &[&str]) -> ApiResult<()> {
    if !org.in_force() {
        return Ok(());
    }
    let mut all: Vec<&str> = attempts.iter().filter_map(|a| a["agentId"].as_str()).map(|id| member(agents, id)).collect();
    for w in workers {
        let id = member(agents, w);
        if !all.contains(&id) {
            all.push(id);
        }
    }
    let lead = member(agents, supervisor);
    let everybody: Vec<&str> = [lead].into_iter().chain(all.iter().copied()).collect();
    if let Some(why) = held_up(org, agents, &everybody) {
        return Err(ApiError::conflict(format!("{NOT_GIVEN}{why}"), Some(POSITION_LOST_CODE)));
    }
    sees_through(org, agents, lead, &all)
}

/// The same of a run that has a record, where it is registered: the organization may have changed since the record was
/// written, or since the run was cut off. Everybody who worked on it counts too, and what it began under, as the review
/// asks at its end (`batch_review`). `needed`: of the tasks that are still to be done. The lists it goes on with; `None`
/// while nothing is enforced. To be asked in the transaction that stores the start.
pub fn still_begins(state: &AppState, conn: &Connection, run_id: &str, needed: Needed) -> ApiResult<Option<Value>> {
    if !Applied::now(conn)?.in_force() {
        return Ok(None);
    }
    let run = runs::get_run(conn, run_id)?.unwrap_or(Value::Null);
    let org = Applied::for_run(conn, &run)?;
    let agents = state.agents_in(conn, None)?;
    let workers = needed.workers();
    let workers: Vec<&str> = workers.iter().map(String::as_str).collect();
    let attempts = run["attempts"].as_array().map(Vec::as_slice).unwrap_or_default();
    may_start_member(&org, &agents, needed.supervisor, attempts, &workers)?;
    Ok(Some(needed.lists(&org, &agents)))
}

/// 409 before any member is started, when `supervisor` could not review what `workers` are about to do: he may not lead
/// (P1), not review (P2), or does not rank above all of them (G2). It would be paid for and then be stuck. The review
/// asks the same again, as it may be taken from him meanwhile.
pub fn sees_through(org: &Applied, agents: &[Value], supervisor: &str, workers: &[&str]) -> ApiResult<()> {
    let lead = member(agents, supervisor);
    let workers: Vec<&str> = workers.iter().map(|id| member(agents, id)).collect();
    let Err(refusal) = org.may_review(lead, &workers) else { return Ok(()) };
    let code = match refusal.rule {
        Rule::P1 => Code::SupervisorNotPermitted,
        // Nobody works, so nothing is paid for; "not above all of them" would be no true word.
        Rule::G2 if workers.is_empty() => return Ok(()),
        _ => refusal.code,
    };
    let said = refusal.naming(|id| name_of(agents, id)).message(&name_of(agents, lead));
    Err(ApiError::conflict(format!("{NOT_GIVEN}这一轮做完要由主控复核，而{said}"), Some(code.as_str())))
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
