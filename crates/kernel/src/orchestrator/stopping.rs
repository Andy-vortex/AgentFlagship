//! What a stop still can take back, and what it cannot any more.
//!
//! Three questions, each with one answer that is taken once and under one lock, so that no stop slips
//! in between the look and the act:
//! - a worker's task: ended by the user, or settled by the worker ([`Decision`], in its `Runtime`);
//! - a run: stopped, or merged (written back) ([`Stops`], shared by the run and its handle);
//! - work that was asked for but is not a run yet: overtaken by a stop, or registered ([`Asked`]).

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use serde_json::{Value, json};
use tokio::sync::watch;

use super::late::Click;
use crate::server::Shared;

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

/// Who is waiting for a start to succeed or be refused when a stop overtakes it.
/// Passed explicitly from each entry point rather than inferred from snapshot fields.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Caller {
    /// A synchronous caller (HTTP route or MCP tool) waits for the response and shows the refusal itself.
    Sync,
    /// A background task (e.g. `spawn_directive` after HTTP 201): nobody waits for a synchronous answer,
    /// so the conversation receives one persisted `SYSTEM_EVENT` (`NOT_STARTED`).
    #[default]
    Background,
}

/// What the user is told when a stop came before the work had begun.
pub const NOT_STARTED: &str = "开始之前你点了停止，没有派工。需要的话请重新发起。";
/// How the deterministic ids of messages begin that tell a background start was overtaken by a stop.
pub const NOT_STARTED_CLICK: &str = "msg_not_started_";
/// The `blockReason` (and the receipt's reason) of a run in which the user ended a task.
pub const TASK_ENDED: &str = "TASK_ENDED";
/// What a thread the user ended carries as its rework reason.
pub const ENDED_BY_USER: &str = "用户手动终止";

// ---- one task ----

#[derive(Clone, Copy, PartialEq, Default)]
enum Fate {
    #[default]
    Open,
    Ended,
    Settled,
}

/// Whether a worker's task was ended by the user or settled by the worker: whichever comes first.
#[derive(Default)]
pub struct Decision(Mutex<Fate>);

impl Decision {
    /// The user ends the task; `false` when the worker had settled it. `then` runs before the worker
    /// can go on.
    pub fn end(&self, then: impl FnOnce()) -> bool {
        let mut fate = lock(&self.0);
        if *fate == Fate::Settled {
            return false;
        }
        *fate = Fate::Ended;
        then();
        true
    }

    /// The worker is about to act on the result; `false` when the user had ended the task.
    pub fn settle(&self) -> bool {
        let mut fate = lock(&self.0);
        if *fate == Fate::Open {
            *fate = Fate::Settled;
        }
        *fate == Fate::Settled
    }

    pub fn ended(&self) -> bool {
        *lock(&self.0) == Fate::Ended
    }
}

// ---- one run ----

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Phase {
    /// Nothing irreversible has begun.
    Open,
    /// The merge is being recorded, which may wait for the database; `wanted`: the user asked to stop
    /// meanwhile, and there will be none.
    Recording { wanted: bool },
    /// The merge or the write-back is going on; `wanted`: the user asked to stop meanwhile.
    Landing { wanted: bool },
    /// It is in the project, or in the user's folder.
    Landed,
    /// It had begun, and nobody can say whether it went through: neither stopped nor landed.
    Unsure,
    /// Stopped by the user: nothing of this run is merged or written any more.
    Stopped,
    /// Ended without either; its result is about to be posted.
    Over,
}

/// Whether a run was stopped or has landed, and the tasks the user ended in it.
pub struct Stops {
    phase: watch::Sender<Phase>,
    ended: Mutex<Vec<String>>,
}

impl Default for Stops {
    fn default() -> Self {
        Stops { phase: watch::channel(Phase::Open).0, ended: Mutex::default() }
    }
}

impl Stops {
    /// Changes the phase in one step under the channel's lock and returns the new one.
    fn step(&self, change: impl FnOnce(Phase) -> Phase) -> Phase {
        let mut now = Phase::Open;
        self.phase.send_if_modified(|phase| {
            now = change(*phase);
            let changed = now != *phase;
            *phase = now;
            changed
        });
        now
    }

    pub fn phase(&self) -> Phase {
        *self.phase.borrow()
    }

    pub fn stopped(&self) -> bool {
        self.phase() == Phase::Stopped
    }

    /// The user stops the run. `Stopped` holds from here on; a merge that has begun is only told, and one
    /// that is being recorded does not begin.
    pub fn stop(&self) -> Phase {
        self.step(|phase| match phase {
            Phase::Open => Phase::Stopped,
            Phase::Recording { .. } => Phase::Recording { wanted: true },
            Phase::Landing { .. } => Phase::Landing { wanted: true },
            other => other,
        })
    }

    /// What became of the merge that was going on.
    pub async fn landed(&self) -> bool {
        let mut phase = self.phase.subscribe();
        let end = phase.wait_for(|p| !matches!(p, Phase::Recording { .. } | Phase::Landing { .. })).await;
        end.is_ok_and(|p| *p == Phase::Landed)
    }

    /// The last look before the merge or the write-back; `None` when the run was stopped. Until the
    /// answer is dropped, no stop is promised.
    pub fn begin_landing(self: &Arc<Self>) -> Option<Landing> {
        self.leave_open(Phase::Landing { wanted: false })
    }

    /// The merge is recorded first; [`Landing::begin`] is its last look.
    pub fn begin_recording(self: &Arc<Self>) -> Option<Landing> {
        self.leave_open(Phase::Recording { wanted: false })
    }

    fn leave_open(self: &Arc<Self>, to: Phase) -> Option<Landing> {
        let mut begun = false;
        self.step(|phase| {
            begun = phase == Phase::Open;
            if begun { to } else { phase }
        });
        begun.then(|| Landing { stops: self.clone(), landed: false })
    }

    /// The run ends without a merge; `false` when it was stopped.
    pub fn close(&self) -> bool {
        self.step(|phase| if phase == Phase::Open { Phase::Over } else { phase }) != Phase::Stopped
    }

    pub fn end_task(&self, task: &str) {
        let mut ended = lock(&self.ended);
        if !ended.iter().any(|t| t == task) {
            ended.push(task.into());
        }
    }

    pub fn ended_tasks(&self) -> Vec<String> {
        lock(&self.ended).clone()
    }
}

/// A merge or write-back that has begun. Dropped without [`Landing::done`] it counts as not landed.
pub struct Landing {
    stops: Arc<Stops>,
    landed: bool,
}

impl Landing {
    /// The last look before a recorded merge; `false` when a stop came while it was being recorded.
    pub fn begin(&self) -> bool {
        let now = self.stops.step(|phase| match phase {
            Phase::Recording { wanted: false } => Phase::Landing { wanted: false },
            other => other,
        });
        matches!(now, Phase::Landing { .. })
    }

    /// Nobody can say whether it went through: no stop is promised for this run any more.
    pub fn unsure(self) {
        self.stops.step(|_| Phase::Unsure);
    }

    /// The outcome; `true` when the run counts as stopped now.
    pub fn done(mut self, landed: bool) -> bool {
        self.landed = landed;
        let stops = self.stops.clone();
        drop(self);
        stops.stopped()
    }
}

impl Drop for Landing {
    fn drop(&mut self) {
        let landed = self.landed;
        self.stops.step(|phase| match phase {
            Phase::Landing { .. } if landed => Phase::Landed,
            Phase::Recording { wanted: true } | Phase::Landing { wanted: true } => Phase::Stopped,
            Phase::Recording { wanted: false } | Phase::Landing { wanted: false } => Phase::Open,
            other => other,
        });
    }
}

// ---- work that is no run yet ----

/// How often each session was stopped.
#[derive(Default)]
pub struct Epochs(Mutex<HashMap<String, u64>>);

impl Epochs {
    pub fn now(&self, session: &str) -> u64 {
        lock(&self.0).get(session).copied().unwrap_or(0)
    }

    pub fn stop(&self, session: &str) {
        *lock(&self.0).entry(session.into()).or_default() += 1;
    }
}

/// A request of the user (or of a tool) in a session, and how often that session was stopped by then.
#[derive(Clone)]
pub struct Asked {
    session: String,
    epoch: u64,
}

impl Asked {
    pub fn now(state: &Shared, session: &str) -> Asked {
        Asked { session: session.into(), epoch: state.orchestrator.registry().stops.now(session) }
    }

    /// Whether the session was stopped since.
    pub fn overtaken(&self, epochs: &Epochs) -> bool {
        epochs.now(&self.session) != self.epoch
    }
}

tokio::task_local! {
    static ASKED: Asked;
}

/// Carries out `work` as part of `asked`: a run it wants to begin after a stop of the session is
/// refused (`Registry::insert`). Inside of another request the outer one, which is older, counts.
pub async fn on_behalf<T>(asked: Asked, work: impl Future<Output = T>) -> T {
    if ASKED.try_with(|_| ()).is_ok() { work.await } else { ASKED.scope(asked, work).await }
}

/// The request this is part of, if any.
pub fn asked() -> Option<Asked> {
    ASKED.try_with(Clone::clone).ok()
}

/// Whether the request this is part of was overtaken by a stop.
pub fn overtaken(state: &Shared) -> bool {
    asked().is_some_and(|a| a.overtaken(&state.orchestrator.registry().stops))
}

/// What a stop could not take back, in the words the user reads.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Late {
    /// In the project already.
    Merged,
    /// In the user's own folder already.
    Written,
    /// Begun, and Git did not say how it ended.
    Unsure,
    /// Being merged or written on the user's own click.
    OnItsWay,
}

impl Late {
    pub fn of(run: &Value) -> Late {
        if run["targetKind"] == crate::local::work::LOCAL_FOLDER { Late::Written } else { Late::Merged }
    }

    pub fn told(self) -> &'static str {
        match self {
            Late::Merged => "已经合入，来不及中止。",
            Late::Written => "已经写回你的文件夹，来不及中止。不想要的话，到交付回执里看看能不能撤销这次写回。",
            Late::Unsure => "合入已经开始，来不及中止，也没能确认有没有合入。请看一下项目里的文件和交付回执。",
            Late::OnItsWay => "你确认的合入正在进行，来不及中止。结果会写在交付回执里。",
        }
    }
}

/// Marks the thread and its task as ended by the user, with the run it belongs to, in one step.
pub fn record_ended(
    conn: &mut rusqlite::Connection,
    run_id: Option<&str>,
    task: &str,
    thread: &str,
    line: &str,
) -> crate::error::ApiResult<Option<Value>> {
    let tx = conn.transaction()?;
    if let Some(run_id) = run_id
        && let Some(mut run) = super::runs::get_run(&tx, run_id)?
    {
        let mut ended = run["endedTasks"].as_array().cloned().unwrap_or_default();
        if !ended.iter().any(|t| t == task) {
            ended.push(json!(task));
            run["endedTasks"] = json!(ended);
            super::runs::save_run(&tx, run_id, &run)?;
        }
    }
    let patch = json!({"status": "FAILED", "latestLine": line, "reworkReason": ENDED_BY_USER});
    let updated = super::runs::update_thread(&tx, thread, &patch)?;
    tx.commit()?;
    Ok(updated)
}

/// Whether the user ended a task of this stored run: it is never merged, and never continued.
pub fn has_ended_task(run: &Value) -> bool {
    run["endedTasks"].as_array().is_some_and(|t| !t.is_empty())
}

/// Whether this live kernel currently has unstopped planning or run/worker work in memory for
/// `session_id`. Runs/workers already stopped by this click (or marked `aborted_by_user` /
/// `Phase::Stopped`) do not block resetting `planStatus` to `IDLE`.
/// Checked inside the SQLite write transaction (after acquiring the write lock) so it serializes
/// cleanly against every path that marks in-memory state before writing `PLANNING` / `EXECUTING`.
pub(super) fn in_memory_work(live: Option<&Shared>, session_id: &str, stopped: &[String]) -> bool {
    let Some(state) = live else { return false };
    if state.orchestrator.is_planning(session_id) {
        return true;
    }
    let registry = state.orchestrator.registry();
    let live_worker = registry
        .runtimes()
        .into_iter()
        .any(|rt| rt.session_id == session_id && !rt.aborted_by_user.load(std::sync::atomic::Ordering::SeqCst));
    if live_worker {
        return true;
    }
    registry.runs_of_session(session_id).into_iter().any(|(_, ctl)| {
        !ctl.feedback.load(std::sync::atomic::Ordering::SeqCst) && !ctl.stops.stopped() && !stopped.iter().any(|id| id == &ctl.run_id)
    })
}

/// A start nobody waits for that a stop overtook. What it had written goes back in the transaction that tells
/// the conversation of it: neither is ever there without the other, and a replay finds both or none.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Unstarted {
    /// The id of the message that tells of it (the [`Click`] it belongs to).
    pub(super) notice: String,
    /// The run this very start had recorded, or would have. `None` when it came to nothing before that: a record
    /// under the id of its run is another start's then.
    #[serde(default)]
    pub(super) run_id: Option<String>,
    /// The card whose confirmation it was, when its approval was not recorded yet (`take_back::mark_card`).
    #[serde(default)]
    pub(super) card: Option<Value>,
}

/// The id of the notice of one approval of a card. The run of a card has the same id each time the card is
/// approved, and each approval that is overtaken is told.
pub fn notice_of_approval(run_id: &str) -> String {
    format!("{NOT_STARTED_CLICK}{run_id}_{}", crate::util::uuid_prefix(10))
}

/// The run of a start that was overtaken ends as cancelled, and the card it was approved on waits again (returned).
fn settle_unstarted(conn: &rusqlite::Connection, start: &Unstarted) -> crate::error::ApiResult<Option<Value>> {
    if let Some(card) = &start.card {
        return super::take_back::mark_card(conn, card);
    }
    let Some(id) = start.run_id.as_deref() else { return Ok(None) };
    let Some(mut run) = super::runs::get_run(conn, id)? else { return Ok(None) };
    if !super::late::at_work(&run) && super::runs::truthy(&run["settled"]) {
        return Ok(None); // it has an end already
    }
    run["phase"] = json!("INTERRUPTED");
    run["cancelled"] = json!(true);
    run["settled"] = json!(true);
    run["summary"] = json!(NOT_STARTED);
    super::runs::save_run(conn, id, &run)?;
    if run[super::take_back::CARD_BEFORE].is_object() { super::take_back::put_back_at(conn, &run, NOT_STARTED) } else { Ok(None) }
}

/// Applies a `Record::Stop` inside the caller's SQLite write transaction, click by click in the order they came.
/// Returns whether anything changed, and the messages with whether they are new.
pub(super) fn write_stop_record(
    conn: &rusqlite::Connection,
    session_id: &str,
    clicks: &[Click],
    runs: &[String],
    not_started: &[Unstarted],
    live: Option<&Shared>,
) -> crate::error::ApiResult<(bool, Vec<(Value, bool)>)> {
    let mut changed = false;
    let mut besides = Vec::new();
    for (id, mut run) in super::late::not_cancelled(conn, runs)? {
        run["cancelled"] = json!(true);
        super::runs::save_run(conn, &id, &run)?;
        changed = true;
    }
    let stopped = super::late::all_stopped(runs, not_started);
    for click in super::late::new_clicks(conn, session_id, clicks, &stopped, live)? {
        let at = click.message["timestamp"].as_i64().unwrap_or_default();
        if click.is_silent() {
            if click.idle && super::late::needs_idle_reset(conn, session_id, at, &stopped, live)? {
                super::store::set_status(conn, session_id, "IDLE", None)?;
                changed = true;
            }
            continue;
        }
        let id = click.message["id"].as_str().unwrap_or_default();
        let overtaken = not_started.iter().find(|start| start.notice == id);
        if let Some(start) = overtaken {
            besides.extend(settle_unstarted(conn, start)?.map(|card| (card, false)));
        }
        crate::repo::insert_message(conn, &click.message)?;
        changed = true;
        let saved = crate::repo::get_message(conn, id)?.unwrap_or_else(|| click.message.clone());
        besides.push((saved, true));
        // A start that was overtaken had the session count as working; a click on "stop" says itself what it leaves.
        let idle = click.idle
            || overtaken.is_some() && crate::repo::get_session(conn, session_id)?.is_some_and(|s| s["planStatus"] == "EXECUTING");
        // Unless the session has gone on to something else before this could be stored.
        if idle
            && !in_memory_work(live, session_id, &stopped)
            && !super::late::spoke_since(conn, session_id, at)?
            && !super::late::works_on(conn, session_id, &stopped)?
        {
            super::store::set_status(conn, session_id, "IDLE", None)?;
        }
    }
    Ok((changed, besides))
}

/// Tells the conversation that a background start (`@member`, a plan that starts by itself, a typed
/// confirmation) was overtaken by a stop, and ends the run `run_id` it had recorded. By the one path for a free
/// and for a busy database: it is put down before this returns, and stored now or later. `notice`: the id of the
/// message; without one it is made of the run's, which only this start has.
pub fn tell_run_not_started(
    state: &Shared,
    session: &str,
    run_id: &str,
    notice: Option<String>,
) -> impl Future<Output = bool> + Send + use<> {
    let notice = notice.unwrap_or_else(|| format!("{NOT_STARTED_CLICK}{run_id}"));
    tell_unstarted(state, session, Unstarted { notice, run_id: Some(run_id.into()), card: None })
}

#[cfg(test)]
pub fn tell_not_started(state: &Shared, session: &str, run_id: &str) -> impl Future<Output = bool> + Send + use<> {
    tell_run_not_started(state, session, run_id, None)
}

/// The same for a typed confirmation that had not recorded anything yet: `card` says so (`take_back::to_mark`).
pub fn tell_card_not_started(state: &Shared, session: &str, notice: String, card: Value) -> impl Future<Output = bool> + Send + use<> {
    tell_unstarted(state, session, Unstarted { notice, run_id: None, card: Some(card) })
}

fn tell_unstarted(state: &Shared, session: &str, start: Unstarted) -> impl Future<Output = bool> + Send + use<> {
    let said = super::store::text_message(session, ("system", "系统"), "SYSTEM_EVENT", NOT_STARTED);
    let mut message = crate::repo::message_value(said);
    message["id"] = json!(start.notice);
    super::late::stop_not_started(state, session, Click { message, idle: false }, start)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_task_is_ended_or_settled_never_both() {
        let ended = Decision::default();
        let mut noted = false;
        assert!(ended.end(|| noted = true) && noted);
        assert!(!ended.settle() && ended.ended());
        assert!(ended.end(|| {}), "a second click says the same");
        let settled = Decision::default();
        assert!(settled.settle());
        assert!(!settled.end(|| panic!("nothing is noted for a task that goes on")));
        assert!(settled.settle() && !settled.ended());
    }

    #[test]
    fn a_run_is_stopped_or_lands_never_both() {
        let stops = Arc::new(Stops::default());
        assert_eq!(stops.stop(), Phase::Stopped);
        assert!(stops.begin_landing().is_none() && !stops.close() && stops.stopped());

        let stops = Arc::new(Stops::default());
        let landing = stops.begin_landing().unwrap();
        assert!(stops.begin_landing().is_none(), "only one at a time");
        assert_eq!(stops.stop(), Phase::Landing { wanted: true });
        assert!(!landing.done(true));
        assert_eq!((stops.phase(), stops.stop(), stops.close()), (Phase::Landed, Phase::Landed, true));

        // Nothing landed: the stop that waited holds, also when the work was dropped on its way.
        for wanted in [true, false] {
            let stops = Arc::new(Stops::default());
            let landing = stops.begin_landing().unwrap();
            if wanted {
                stops.stop();
            }
            drop(landing);
            assert_eq!(stops.stopped(), wanted);
        }

        // A stop that comes while the merge is being recorded: it does not begin.
        for wanted in [true, false] {
            let stops = Arc::new(Stops::default());
            let landing = stops.begin_recording().unwrap();
            assert!(stops.begin_recording().is_none() && stops.begin_landing().is_none(), "only one at a time");
            if wanted {
                assert_eq!(stops.stop(), Phase::Recording { wanted: true });
            }
            assert_eq!((landing.begin(), landing.done(!wanted)), (!wanted, wanted));
            assert_eq!(stops.phase(), if wanted { Phase::Stopped } else { Phase::Landed });
        }

        let stops = Stops::default();
        assert!(stops.close());
        assert_eq!(stops.stop(), Phase::Over, "a run that has ended is not called stopped");
    }

    #[tokio::test]
    async fn the_oldest_request_decides_and_only_its_own_session_counts() {
        let epochs = Epochs::default();
        let asked = |session: &str| Asked { session: session.into(), epoch: epochs.now(session) };
        let (one, two) = (asked("one"), asked("two"));
        epochs.stop("one");
        assert!(one.overtaken(&epochs) && !two.overtaken(&epochs) && !asked("one").overtaken(&epochs));
        let later = asked("one");
        let seen = on_behalf(one, on_behalf(later, async { super::asked().unwrap() })).await;
        assert!(seen.overtaken(&epochs), "a request inside an older one does not make it newer");
        assert!(super::asked().is_none());
    }
}
