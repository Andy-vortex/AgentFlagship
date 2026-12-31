//! The background loop of scheduled tasks and "run now" (design 2.2, 2.6, 3.3–3.5). A run is the
//! user's sentence posted to the session as the user's message, then handed to the same entry a
//! typed message goes through (`routes::begin_turn`); this file starts no program, approves
//! nothing and writes nothing back. Whether a run may post, the message, the run row and the next
//! slot are settled in one transaction, so a crash leaves all of them or none.

use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use rusqlite::{Connection, TransactionBehavior};
use serde_json::{Value, json};

use super::due::{Due, Span, TICK_MS, WakeGate, due};
use super::gate::{self, Facts};
use super::model::{Reason, Trigger};
use super::occurrence::{HostZone, Zone, next_after};
use super::store::{self, Outcome, Schedule};
use crate::error::{ApiError, ApiResult};
use crate::orchestrator::plans::UserRequest;
use crate::orchestrator::scheduled_turn;
use crate::server::Shared;
use crate::{logging, repo, util};

/// How often "run now" reads the task again when it is changed under its hands.
const RETRIES: usize = 5;

/// The instant a pass works at. Everything that depends on time takes it from here.
#[derive(Clone)]
pub struct Moment {
    /// The clock schedules are read on.
    pub now: i64,
    /// How long the wake gate held this pass back.
    pub held: i64,
    /// The clock messages and sessions are stamped with.
    pub wall: i64,
    pub zone: Arc<dyn Zone + Send + Sync>,
}

impl Moment {
    pub fn current(held: i64) -> Moment {
        let wall = util::now_ms();
        Moment { now: wall + super::clock::offset_ms(), held, wall, zone: Arc::new(HostZone) }
    }
}

/// Settles what was missed or cut off while the kernel was off, before any session reset or
/// background tick runs. Returns `false` if `scheduled_turn::settle_cut_off` failed.
pub async fn settle_at_start(state: &Shared) -> bool {
    match state.db.call(|conn| Ok(store::mark_stopped_before_start(conn)?)).await {
        Ok(0) => {}
        Ok(runs) => logging::warn("SCHEDULE", "有定时任务的消息已发出但没有开始规划，不会重发", json!({ "runs": runs })),
        Err(error) => logging::error("SCHEDULE", "无法核对上次的定时任务", json!({ "error": error.message })),
    }
    match state.db.call(scheduled_turn::settle_cut_off).await {
        Ok(0) => true,
        Ok(runs) => {
            logging::warn("SCHEDULE", "有定时任务在规划途中被中断，不会重发", json!({ "runs": runs }));
            true
        }
        Err(error) => {
            logging::error("SCHEDULE", "无法核对上次的定时任务", json!({ "error": error.message }));
            false
        }
    }
}

/// Starts the background loop that checks due sentences every `TICK_MS`. It ends with the kernel.
pub fn start_loop(state: &Shared) {
    let weak = Arc::downgrade(state);
    let every = Duration::from_millis(super::clock::loop_ms(TICK_MS));
    tokio::spawn(async move {
        let mut runner = Runner::default();
        loop {
            {
                let Some(state) = weak.upgrade() else { break };
                if state.orchestrator.shutting_down() {
                    break;
                }
                runner.look(&state, Moment::current(0)).await;
            }
            tokio::time::sleep(every).await;
        }
    });
}

/// How long shutdown waits at most for a run that is being handed over (one transaction).
pub const FINISH_WAIT: Duration = Duration::from_secs(1);

/// Shutdown, after `Orchestrator::shut_down`: a run that is being handed over gets there completely
/// (waited for at most `limit`), and no other one begins.
pub async fn finish(state: &Shared, limit: Duration) {
    let _ = tokio::time::timeout(limit, state.hub.posting.lock()).await;
}

#[derive(Default)]
pub struct Runner {
    gate: WakeGate,
    /// Tasks whose failure is already in the log.
    reported: HashSet<String>,
}

impl Runner {
    /// One look at every enabled task, in id order. At most one of them is made up for per look.
    pub async fn look(&mut self, state: &Shared, mut moment: Moment) {
        let Some(held) = self.gate.admit(moment.now) else { return };
        moment.held = held;
        let ids = match state.db.call(|conn| Ok(store::enabled_ids(conn)?)).await {
            Ok(ids) => ids,
            Err(error) => return self.report("", &error),
        };
        self.reported.retain(|id| ids.contains(id));
        let mut may_make_up = true;
        for id in ids {
            match scheduled(state, &id, &moment, may_make_up).await {
                Ok(made_up) => {
                    may_make_up &= !made_up;
                    self.reported.remove(&id);
                }
                Err(_) if state.orchestrator.shutting_down() => return,
                Err(error) => self.report(&id, &error),
            }
        }
    }

    fn report(&mut self, id: &str, error: &ApiError) {
        if self.reported.insert(id.to_string()) {
            logging::error("SCHEDULE", "定时任务处理失败", json!({ "scheduleId": id, "error": format!("{error:?}") }));
        }
    }
}

/// The first slot after `after` that was not posted yet (a clock set back meets its slots again).
pub fn next_slot(conn: &Connection, id: &str, spec: &super::spec::Spec, zone: &dyn Zone, after: i64) -> ApiResult<i64> {
    let mut at = after;
    loop {
        at = next_after(spec, zone, at).ok_or_else(|| ApiError::internal("a schedule without a next slot"))?;
        if !store::slot_posted(conn, id, at)? {
            return Ok(at);
        }
    }
}

/// What one run or correction changed, for the sockets and the turn that follows.
#[derive(Default)]
struct Settled {
    runs: Vec<Value>,
    /// The task afterwards, when it changed.
    schedule: Option<Schedule>,
    posted: Option<Posted>,
    made_up: bool,
}

struct Posted {
    run_id: String,
    message: Value,
    plan_only: bool,
}

/// One enabled task at `moment`. The answer: whether a missed slot was made up for.
async fn scheduled(state: &Shared, id: &str, moment: &Moment, may_make_up: bool) -> ApiResult<bool> {
    let (sid, at) = (id.to_string(), moment.clone());
    // Most looks end here: nothing is due and nothing is written.
    let waiting = state
        .db
        .call(move |conn| match store::get(conn, &sid)?.filter(|s| s.enabled) {
            Some(s) => Ok(due_now(&s, &at).is_none() && expected(conn, &s, &at)? == s.next_run_at),
            None => Ok(true),
        })
        .await?;
    if waiting {
        return Ok(false);
    }
    match attempt(state, id, moment, Mode::Slot { may_make_up }).await {
        // Changed meanwhile: the next look settles it.
        Ok(None) => Ok(false),
        Ok(Some(settled)) => Ok(settled.made_up),
        Err(error) if state.orchestrator.shutting_down() => Err(error),
        Err(error) => {
            // The message could not be written. The slot is noted as failed and not tried again.
            let (sid, at) = (id.to_string(), moment.clone());
            let failed = state.db.call(move |conn| note_failure(conn, &sid, &at)).await?;
            announce(state, &failed);
            Err(error)
        }
    }
}

fn due_now(s: &Schedule, moment: &Moment) -> Option<Due> {
    due(&s.id, &s.spec, &*moment.zone, s.next_run_at, (s.missed, s.grace_minutes), moment.now, moment.held)
}

/// The next slot of a task with nothing due: the first one after now, or the stored one while it
/// waits for its spread. It differs from the stored one after a change of the clock or the zone.
fn expected(conn: &Connection, s: &Schedule, moment: &Moment) -> ApiResult<i64> {
    next_slot(conn, &s.id, &s.spec, &*moment.zone, moment.now.min(s.next_run_at - 1))
}

fn note_failure(conn: &mut Connection, id: &str, moment: &Moment) -> ApiResult<Settled> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let mut out = Settled::default();
    let Some(s) = store::get(&tx, id)?.filter(|s| s.enabled) else { return Ok(out) };
    let Some(Due::Run { slot, .. }) = due_now(&s, moment) else { return Ok(out) };
    out.runs.push(store::record(&tx, id, Trigger::Scheduled, slot, &Outcome::not(Reason::PostFailed, slot), moment.now)?);
    store::set_next(&tx, id, next_slot(&tx, id, &s.spec, &*moment.zone, slot)?)?;
    out.schedule = store::get(&tx, id)?;
    tx.commit()?;
    Ok(out)
}

/// "Run now": the same checks, the same way in; the task's own slots stay as they are. `None`
/// when there is no such task; otherwise the run row.
pub async fn run_now(state: &Shared, id: &str, moment: &Moment) -> ApiResult<Option<Value>> {
    for _ in 0..RETRIES {
        let sid = id.to_string();
        if state.db.call(move |conn| Ok(store::get(conn, &sid)?)).await?.is_none() {
            return Ok(None);
        }
        if let Some(settled) = attempt(state, id, moment, Mode::Click).await? {
            return Ok(settled.runs.into_iter().next_back());
        }
        if state.orchestrator.shutting_down() {
            return Err(ApiError::unavailable());
        }
    }
    Err(ApiError::internal("the scheduled task kept changing"))
}

#[derive(Clone, Copy)]
enum Mode {
    /// Its slot came. A missed one is only made up for when `may_make_up`.
    Slot { may_make_up: bool },
    /// The user clicked "run now".
    Click,
}

/// Settles one run and, when it posts, hands the message over. `None`: the task or its session
/// changed on the way, or the kernel is stopping; nothing was written.
async fn attempt(state: &Shared, id: &str, moment: &Moment, mode: Mode) -> ApiResult<Option<Settled>> {
    let sid = id.to_string();
    let read = state
        .db
        .call(move |conn| {
            let Some(s) = store::get(conn, &sid)? else { return Ok(None) };
            Ok(repo::get_session(conn, &s.session_id)?.map(|session| (s, session)))
        })
        .await?;
    let Some((seen, session)) = read else { return Ok(None) };
    let facts = Facts::read(state, &session, &seen.content).await?;

    // Shutdown waits for this lock after it said it is stopping: a run is handed over completely or
    // not posted at all.
    let _posting = state.hub.posting.lock().await;
    if state.orchestrator.shutting_down() {
        return Ok(None);
    }
    let (at, content, session_id) = (moment.clone(), seen.content.clone(), seen.session_id.clone());
    let Some(mut settled) = state.db.call(move |conn| settle(conn, &seen, &facts, &at, mode)).await? else { return Ok(None) };
    if let Some(posted) = settled.posted.take() {
        let request = UserRequest { content, scheduled: true, ..UserRequest::default() };
        crate::routes::begin_turn(state, session_id, request, Vec::new(), &posted.message, !posted.plan_only);
        let begun = util::now_ms();
        let run = state.db.call(move |conn| Ok(store::mark_started(conn, &posted.run_id, begun)?)).await;
        if let (Ok(run), Some(last)) = (run, settled.runs.last_mut()) {
            *last = run;
        }
    }
    announce(state, &settled);
    Ok(Some(settled))
}

fn announce(state: &Shared, settled: &Settled) {
    let Some(s) = &settled.schedule else { return };
    for run in &settled.runs {
        announce_run(state, run, s);
    }
    state.hub.broadcast(&updated(s));
}

/// A run row that is new or says more than before.
pub fn announce_run(state: &Shared, run: &Value, s: &Schedule) {
    state.hub.broadcast(&json!({ "type": "SCHEDULE_RUN_ADDED", "sessionId": s.session_id, "run": run }));
}

/// The `SCHEDULE_UPDATED` event of a task that exists.
pub fn updated(s: &Schedule) -> Value {
    json!({ "type": "SCHEDULE_UPDATED", "sessionId": s.session_id, "scheduleId": s.id, "schedule": s.view() })
}

/// The transaction of one run: everything is read again and decided here. `None`: the task or its
/// session changed since the facts were read.
fn settle(conn: &mut Connection, seen: &Schedule, facts: &Facts, moment: &Moment, mode: Mode) -> ApiResult<Option<Settled>> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let id = seen.id.as_str();
    let Some(s) = store::get(&tx, id)? else { return Ok(None) };
    let session = repo::require_session(&tx, &s.session_id)?;
    if s.content != seen.content || !facts.fit(&session) {
        return Ok(None);
    }
    let zone = &*moment.zone;
    let mut out = Settled::default();
    let missed = |span: Span| {
        let outcome = Outcome::Not { reason: Reason::Missed, times: span.times, last: span.last };
        store::record(&tx, id, Trigger::Scheduled, span.first, &outcome, moment.now)
    };
    match mode {
        Mode::Click => post(&tx, &s, &session, facts, moment, (Trigger::Manual, moment.now), &mut out)?,
        Mode::Slot { .. } if !s.enabled => return Ok(None),
        Mode::Slot { may_make_up } => match due_now(&s, moment) {
            // The clock or the zone changed: the stored slot is moved to where the schedule has it.
            None => store::set_next(&tx, id, expected(&tx, &s, moment)?)?,
            Some(Due::Run { late: true, .. }) if !may_make_up => return Ok(Some(out)),
            Some(Due::Missed(span)) => {
                out.runs.push(missed(span)?);
                store::set_next(&tx, id, next_slot(&tx, id, &s.spec, zone, span.last)?)?;
            }
            Some(Due::Run { slot, late, earlier }) => {
                if let Some(span) = earlier {
                    out.runs.push(missed(span)?);
                }
                if !store::slot_posted(&tx, id, slot)? {
                    post(&tx, &s, &session, facts, moment, (Trigger::Scheduled, slot), &mut out)?;
                }
                out.made_up = late && out.posted.is_some();
                store::set_next(&tx, id, next_slot(&tx, id, &s.spec, zone, slot)?)?;
            }
        },
    }
    out.schedule = store::get(&tx, id)?;
    tx.commit()?;
    Ok(Some(out))
}

/// Posts the sentence as the user's message, or notes why it may not be posted.
fn post(
    tx: &Connection,
    s: &Schedule,
    session: &Value,
    facts: &Facts,
    moment: &Moment,
    (trigger, slot): (Trigger, i64),
    out: &mut Settled,
) -> ApiResult<()> {
    let refused = if !s.cost_confirmed() {
        store::clear_cost_ack(tx, &s.id)?;
        Some(Reason::CostUnconfirmed)
    } else {
        gate::approval_off(session).or_else(|| gate::refused_text(&s.content, facts))
    };
    let refused = match refused {
        Some(reason) => Some(reason),
        None => gate::busy(tx, session, moment.wall)?,
    };
    if let Some(reason) = refused {
        out.runs.push(store::record(tx, &s.id, trigger, slot, &Outcome::not(reason, slot), moment.now)?);
        return Ok(());
    }
    let directive = facts.directive(&s.content);
    let message = repo::add_message(
        tx,
        repo::NewMessage {
            session_id: s.session_id.clone(),
            sender_id: "user".into(),
            sender_name: Some(format!("定时任务·{}", s.name)),
            kind: "USER_TEXT",
            content: s.content.clone(),
            attachments: Vec::new(),
            skill_used: directive.explicit_skill_name,
            source: Some(scheduled_turn::source(&s.id, &s.name)),
        },
    )?;
    let message_id = message["id"].as_str().unwrap_or_default().to_string();
    scheduled_turn::open(tx, &message_id)?;
    let run = store::record(tx, &s.id, trigger, slot, &Outcome::Posted { message_id }, moment.now)?;
    out.posted = Some(Posted { run_id: run["id"].as_str().unwrap_or_default().to_string(), message, plan_only: directive.plan_only });
    out.runs.push(run);
    Ok(())
}

#[cfg(test)]
#[path = "tick_tests.rs"]
mod tests;
