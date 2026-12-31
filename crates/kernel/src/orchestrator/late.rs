//! What was paid for or merged and must not be lost because another process keeps the database's write
//! lock: the end of a run, a member's delivery, the evidence of a review, plans, answers, usage.
//!
//! Every such [`Record`] goes the same way, whatever the database is doing ([`store`]):
//!
//! 1. It is put down in a file of its own under `<data>/late-verdicts`, before anything is waited for.
//!    That needs no lock. A caller that is cancelled, a kernel that ends or is killed from here on leaves
//!    the file behind.
//! 2. A task of its own, which no caller can cancel, stores it. While the write lock is taken it tries for
//!    some seconds, tells the caller, and goes on trying with growing pauses, and at once after any write
//!    of this process that got through (`Db::written`). A try waits a moment only, so the other jobs of
//!    the database thread are not held up.
//! 3. The file goes when the database has the record. Nothing depends on that: the file may stay for ever,
//!    and be read by any number of later kernels.
//!
//! What a kernel leaves is stored at the next start ([`at_start`]), before `runs::recover`, which would
//! take the run for an interrupted one. Is the lock taken then too, the kernel starts all the same, leaves
//! those runs alone and goes on trying.
//!
//! Stored late never means stored twice, nor over something newer ([`check`]). What says that a record is in
//! the database is written there in the same transaction: a message, a plan and a usage row are known by
//! their own id, and of a run there are [`Marks`]. A run's revision says nothing about it, since the run's
//! own next step raises it. A record that is not stored yet only ever adds to a run that has gone further
//! ([`behind`]). What is dropped for something newer is logged with the reason, and a plan's place in the
//! conversation says so.
//!
//! The user's stop is such a record too ([`stop`]): it counts from the click, whether or not the database
//! takes it, and is stored before any plan of its session ([`in_order`]), which then comes after it.

use futures_util::FutureExt as _;
use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::sync::atomic::{AtomicI64, Ordering};
use std::time::Duration;

use rusqlite::{Connection, Transaction};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::carry_on;
use super::managed::{Run, emit};
use super::stopping::Unstarted;
use super::{runs, store as tables};
use crate::db::Db;
use crate::db::busy::NotStored;
use crate::error::{ApiError, ApiResult};
use crate::repo::TelemetryRow;
use crate::server::Shared;
use crate::{logging, repo, util};

const DIR: &str = "late-verdicts";
/// The pause before the next try grows from the first to the second: once the lock is free, a record is
/// stored within seconds, though nothing else is written.
const PAUSE: Duration = Duration::from_secs(1);
const LONGEST_PAUSE: Duration = Duration::from_secs(5);
/// For a record that the database itself refuses (a full disk, say).
const LONGEST_REFUSED: Duration = Duration::from_secs(300);
/// What stands where a plan would have been that came too late.
const VOID_PLAN: &str = "这份方案因为你之后又发了一句话而作废，没有派工；花掉的用量已经记下。还需要的话，请再说一次要求。";
/// What a plan's own place says when the plan came after a stop, and what stands above its card then.
const PLACE_OF_LATE_PLAN: &str = "这份方案在你点停止之后才到，放在停止记录的下面，没有派工。";
const LATE_PLAN: &str = "下面这份方案在你点停止之后才到。它不会自动执行：要做就点批准，不做可以不管。";
/// How the ids of the messages begin that tell a stop: a plan asks for them.
pub const CLICK: &str = "msg_stop_";
/// How the synthetic id of a silent stop click begins (resets a stale working `planStatus` to `IDLE`
/// without inserting a conversation message or emitting `MESSAGE_ADDED`).
const SILENT_CLICK: &str = "silent_stop_";
/// The lists of a run's paid work, and what else of a snapshot was paid for: it is added also to a run that
/// has ended meanwhile.
const PAID: [&str; 2] = ["attempts", "calls"];
const EVIDENCE: [&str; 8] = ["attempts", "calls", "quality", "review", "candidateBranch", "candidatePath", "candidateSha", "originalSha"];

/// Something to be stored, as it is in a file.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum Record {
    /// A run and what belongs to it. There is one file for a run: the snapshot is the newest one, the
    /// threads are those of all.
    Run {
        run_id: String,
        /// What `save_run` gets.
        snapshot: Value,
        /// The message that ends the run.
        message: Option<Value>,
        /// Delivered tasks: thread and patch.
        #[serde(default)]
        threads: Vec<(String, Value)>,
    },
    Usage {
        id: String,
        at: i64,
        row: TelemetryRow,
    },
    /// The supervisor's answer, for the message that waits for it.
    Answer {
        message_id: String,
        content: String,
        at: i64,
    },
    /// A plan, always as a card to approve: it does not start by itself long after it was asked for.
    Plan {
        session_id: String,
        /// The waiting message, or the id of a new one (`message` then).
        message_id: String,
        message: Option<Value>,
        payload: Value,
        skill: Option<String>,
        at: i64,
        /// The user had stopped the session before the plan was there.
        #[serde(default)]
        stopped: bool,
    },
    /// What a planning that was stopped leaves in the place of its plan.
    Closed {
        message_id: String,
        content: String,
    },
    /// The user stopped a session. There is one file for a session, with the clicks and runs of all.
    Stop {
        session_id: String,
        clicks: Vec<Click>,
        /// The runs that were stopped.
        runs: Vec<String>,
        /// The starts it overtook that nobody waited for; each has a click that tells of it.
        #[serde(default)]
        not_started: Vec<Unstarted>,
    },
}

/// One click on "stop", as the conversation tells it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Click {
    /// The message, with its id ([`CLICK`]) and time. For a silent click ([`Click::silent_idle`]),
    /// it is not inserted into `messages`; its `id` still deduplicates the click in a pending
    /// `Record::Stop` file, and its `timestamp` is the click time for `spoke_since`.
    pub message: Value,
    /// Whether the session is idle after it.
    pub idle: bool,
}

impl Click {
    /// A stop click that only clears a stale working `planStatus` (`PLANNING` / `EXECUTING`) to
    /// `IDLE` without writing a conversation message or emitting `MESSAGE_ADDED`.
    pub fn silent_idle(session_id: &str, clicked: i64) -> Self {
        Self {
            message: json!({
                "id": format!("{SILENT_CLICK}{}", util::uuid_prefix(10)),
                "sessionId": session_id,
                "timestamp": clicked,
            }),
            idle: true,
        }
    }

    pub(super) fn is_silent(&self) -> bool {
        self.message["id"].as_str().is_some_and(|id| id.starts_with(SILENT_CLICK))
    }
}

/// What became of a record in the database.
#[derive(Debug, Default, PartialEq)]
pub struct Put {
    /// Its message, if it has one, and whether that is new to the clients.
    message: Option<(Value, bool)>,
    /// Whether anything was written; else all of it was there.
    new: bool,
    /// Why it, or a part of it, was not stored: something newer is there.
    dropped: Option<&'static str>,
    /// Other messages it changed, told before its own.
    besides: Vec<(Value, bool)>,
}

#[derive(Debug, PartialEq)]
enum Check {
    Go,
    Stored,
    Outdated(&'static str),
}

/// Where a snapshot says which of its kernel it is; `runs::save_run` keeps it in the run's [`Marks`] and
/// not with the run.
pub const STAMP: &str = "stamp";
static PROCESS: LazyLock<String> = LazyLock::new(|| util::uuid_prefix(12));

#[cfg(test)]
thread_local! {
    /// The kernel a test plays on this thread.
    static PLAYED: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) };
}

fn this_kernel() -> String {
    #[cfg(test)]
    if let Some(played) = PLAYED.with(|p| p.borrow().clone()) {
        return played;
    }
    PROCESS.clone()
}

/// What tells which of two snapshots of a run at work is the later one: this kernel, and a number that
/// grows with each. A later one holds all that an earlier one of the same kernel does.
pub fn stamp() -> Value {
    static TAKEN: AtomicI64 = AtomicI64::new(0);
    json!([this_kernel(), TAKEN.fetch_add(1, Ordering::SeqCst)])
}

fn stamp_of(snapshot: &Value) -> Option<(&str, i64)> {
    Some((snapshot[STAMP][0].as_str()?, snapshot[STAMP][1].as_i64()?))
}

/// What of a run's records is in the database, as the database itself says: written in the transaction that
/// stores them, beside the run (whose own record every client and golden file sees).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Marks {
    /// For every kernel that worked on the run, the number of the last snapshot the run was stored from.
    snapshots: BTreeMap<String, i64>,
    /// The last of those kernels.
    last: String,
    /// The deliveries and ends that were stored ([`delivery_mark`], a message's id).
    parts: Vec<String>,
}

fn marks_key(run_id: &str) -> String {
    format!("late_marks:{run_id}")
}

impl Marks {
    fn read(conn: &Connection, run_id: &str) -> ApiResult<Marks> {
        let there = repo::read_setting(conn, &marks_key(run_id))?.flatten();
        Ok(there.and_then(|v| serde_json::from_value(v).ok()).unwrap_or_default())
    }

    fn change(conn: &Connection, run_id: &str, change: impl FnOnce(&mut Marks)) -> ApiResult<()> {
        let there = Marks::read(conn, run_id)?;
        let mut marks = there.clone();
        change(&mut marks);
        if marks != there {
            repo::write_setting(conn, &marks_key(run_id), &serde_json::to_value(marks).unwrap_or_default())?;
        }
        Ok(())
    }

    /// Whether the run was stored from `snapshot` or a later one of the same kernel.
    fn hold(&self, snapshot: &Value) -> bool {
        stamp_of(snapshot).is_some_and(|(kernel, n)| self.snapshots.get(kernel).is_some_and(|stored| *stored >= n))
    }

    fn has(&self, part: &str) -> bool {
        self.parts.iter().any(|p| p == part)
    }
}

/// Notes that the run is stored from `snapshot`, in the transaction that does so. Something without a stamp
/// changes nothing here.
pub fn note_stored(conn: &Connection, run_id: &str, snapshot: &Value) -> ApiResult<()> {
    let Some((kernel, n)) = stamp_of(snapshot) else { return Ok(()) };
    Marks::change(conn, run_id, |marks| {
        let stored = marks.snapshots.entry(kernel.into()).or_insert(n);
        *stored = n.max(*stored);
        marks.last = kernel.into();
    })
}

fn delivery_mark(thread: &str, patch: &Value) -> String {
    format!("{thread}:{}", &util::hex(&Sha256::digest(patch.to_string().as_bytes()))[..16])
}

/// The entries of a list in a run, by their id.
fn entries<'a>(run: &'a Value, list: &str) -> impl Iterator<Item = (&'a str, &'a Value)> {
    run[list].as_array().into_iter().flatten().filter_map(|e| Some((e["id"].as_str()?, e)))
}

/// Whether `theirs` has an entry in one of the lists of paid work that `ours` has not.
fn has_more(theirs: &Value, ours: &Value) -> bool {
    PAID.iter().any(|list| {
        let known: Vec<&str> = entries(ours, list).map(|(id, _)| id).collect();
        entries(theirs, list).any(|(id, _)| !known.contains(&id))
    })
}

/// Whether the stored run has gone further than a `snapshot` it was not stored from. Then the snapshot may
/// add what was paid for, and change nothing.
fn behind(marks: &Marks, now: &Value, snapshot: &Value) -> bool {
    match stamp_of(snapshot) {
        // The kernel that stored the run last: its numbers tell.
        Some((kernel, _)) if marks.last == kernel => false,
        // Another kernel has gone on with the run since this one, or shows by what it did that it has.
        Some((kernel, _)) => marks.snapshots.contains_key(kernel) || has_more(now, snapshot),
        // Nobody knows: another commit with nothing to show for it is no newer one.
        None => {
            let sha = now["candidateSha"].as_str().unwrap_or_default();
            let other = !sha.is_empty() && now["candidateSha"] != snapshot["candidateSha"];
            has_more(now, snapshot) || (other && !has_more(snapshot, now))
        }
    }
}

/// The stored run with the paid work of `snapshot` that it lacks.
fn with_paid(now: &Value, snapshot: &Value) -> Value {
    let mut next = now.clone();
    for list in PAID {
        let known: Vec<&str> = entries(now, list).map(|(id, _)| id).collect();
        let lacks: Vec<Value> = entries(snapshot, list).filter(|(id, _)| !known.contains(id)).map(|(_, e)| e.clone()).collect();
        if !lacks.is_empty() {
            let mut all = now[list].as_array().cloned().unwrap_or_default();
            all.extend(lacks);
            next[list] = json!(all);
        }
    }
    next
}

/// What of a record of a run is not in the database yet.
#[derive(Default)]
struct Missing {
    threads: Vec<(String, Value)>,
    run: Option<Value>,
    message: Option<Value>,
    dropped: Option<&'static str>,
}

fn missing(conn: &Connection, run_id: &str, snapshot: &Value, message: Option<&Value>, threads: &[(String, Value)]) -> ApiResult<Missing> {
    let mut out = Missing::default();
    let Some(now) = runs::get_run(conn, run_id)? else { return Ok(Missing { dropped: Some("运行已经不在了"), ..out }) };
    if repo::get_session(conn, snapshot["sessionId"].as_str().unwrap_or_default())?.is_none() {
        return Ok(Missing { dropped: Some("会话已经不在了"), ..out });
    }
    let marks = Marks::read(conn, run_id)?;
    for (id, patch) in threads {
        let Some(thread) = runs::get_thread(conn, id)? else {
            out.dropped = Some("任务已经不在了");
            continue;
        };
        if thread["receipt"] == patch["receipt"] || marks.has(&delivery_mark(id, patch)) {
            continue;
        }
        if thread["attempt"].as_i64() > patch["attempt"].as_i64().or(thread["attempt"].as_i64()) {
            out.dropped = Some("这个任务后来又重新做了");
            continue;
        }
        // What the user ended stays ended.
        let task = now["taskThreads"].as_object().and_then(|m| m.iter().find(|(_, th)| *th == id.as_str())).map(|(task, _)| task);
        let ended = thread["reworkReason"] == super::stopping::ENDED_BY_USER
            || task.is_some_and(|task| now["endedTasks"].as_array().is_some_and(|ended| ended.iter().any(|t| t == task.as_str())));
        out.threads.push((id.clone(), if ended { json!({"receipt": patch["receipt"]}) } else { patch.clone() }));
    }
    let at_work = at_work(&now);
    let (held, behind) = (marks.hold(snapshot), behind(&marks, &now, snapshot));
    // An end that is stored already says nothing of the rest: when its file stayed, what the run has done
    // and paid for since came into the same one.
    let end = match message.filter(|end| now["feedbackId"] != end["id"] && !end["id"].as_str().is_some_and(|id| marks.has(id))) {
        Some(_) if !at_work => {
            out.dropped = Some("运行已经结束了");
            None
        }
        Some(_) if behind => {
            out.dropped = Some("运行后来又往前走了");
            None
        }
        end => end,
    };
    if carry_on::undone(&now) > carry_on::undone(snapshot) {
        // Of a "go on" that came to nothing: the run was made what it was before.
        let mut paid = snapshot.clone();
        paid["attempts"] = Value::Null;
        let mut next = with_paid(&now, &paid);
        carry_on::add_tries(&mut next, snapshot);
        out.run = (!held && next != now).then_some(next);
    } else if behind {
        let next = with_paid(&now, snapshot);
        out.run = (!held && next != now).then_some(next);
    } else if at_work && (end.is_some() || !held) {
        let mut next = snapshot.clone();
        // A task the user ended meanwhile stays ended. (`save_run` keeps a cancellation.)
        let mut ended = now["endedTasks"].as_array().cloned().unwrap_or_default();
        ended.extend(snapshot["endedTasks"].as_array().into_iter().flatten().filter(|t| !ended.contains(t)).cloned().collect::<Vec<_>>());
        if !ended.is_empty() {
            next["endedTasks"] = json!(ended);
        }
        out.run = Some(next);
    } else if !at_work && !held {
        let mut next = now.clone();
        for key in EVIDENCE {
            if let Some(value) = snapshot.get(key) {
                next[key] = value.clone();
            }
        }
        if next != now {
            next[STAMP] = snapshot[STAMP].clone();
            out.run = Some(next);
        }
    }
    out.message = end.cloned();
    Ok(out)
}

/// Whether `record` still belongs into the database. Reads only.
fn check(conn: &Connection, record: &Record) -> ApiResult<Check> {
    check_with(conn, record, None)
}

fn check_with(conn: &Connection, record: &Record, live: Option<&Shared>) -> ApiResult<Check> {
    let outdated = |why| Ok(Check::Outdated(why));
    match record {
        Record::Run { run_id, snapshot, message, threads } => {
            let left = missing(conn, run_id, snapshot, message.as_ref(), threads)?;
            return Ok(match left.dropped {
                _ if !left.threads.is_empty() || left.run.is_some() || left.message.is_some() => Check::Go,
                Some(why) => Check::Outdated(why),
                None => Check::Stored,
            });
        }
        Record::Usage { id, .. } => {
            let known: i64 = conn.query_row("SELECT count(*) FROM task_token_telemetry WHERE id = ?", [id], |r| r.get(0))?;
            if known > 0 {
                return Ok(Check::Stored);
            }
        }
        Record::Answer { message_id, content, .. } => {
            let Some(message) = repo::get_message(conn, message_id)? else { return outdated("等回答的消息已经不在了") };
            if message["content"] == content.as_str() {
                return Ok(Check::Stored);
            }
            if message["type"] != "EXECUTION_FEEDBACK" {
                return outdated("等回答的消息已经改作别用");
            }
        }
        Record::Plan { session_id, message_id, message, payload, .. } => {
            if repo::get_session(conn, session_id)?.is_none() {
                return outdated("会话已经不在了");
            }
            if repo::get_message(conn, &below(message_id))?.is_some_and(|m| m["planPayload"]["planId"] == payload["planId"]) {
                return Ok(Check::Stored);
            }
            match repo::get_message(conn, message_id)? {
                Some(m) if m["planPayload"]["planId"] == payload["planId"] || m["content"] == VOID_PLAN => return Ok(Check::Stored),
                Some(m) if m["planPayload"].is_object() => return outdated("那条消息已经有别的方案"),
                None if message.is_none() => return outdated("等方案的消息已经不在了"),
                _ => {}
            }
        }
        Record::Closed { message_id, content } => match repo::get_message(conn, message_id)? {
            None => return outdated("等方案的消息已经不在了"),
            Some(m) if m["content"] == content.as_str() => return Ok(Check::Stored),
            Some(m) if m["planPayload"].is_object() => return outdated("那条消息已经有方案"),
            _ => {}
        },
        Record::Stop { session_id, clicks, runs, not_started } => {
            if repo::get_session(conn, session_id)?.is_none() {
                return outdated("会话已经不在了");
            }
            let stopped = all_stopped(runs, not_started);
            if new_clicks(conn, session_id, clicks, &stopped, live)?.is_empty() && not_cancelled(conn, runs)?.is_empty() {
                return Ok(Check::Stored);
            }
        }
    }
    Ok(Check::Go)
}

/// Whether `status` is one of the session statuses that claim someone is working (`PLANNING` / `EXECUTING`).
pub(super) fn is_working_status(status: &str) -> bool {
    matches!(status, "PLANNING" | "EXECUTING")
}

/// Whether a silent stop click still needs to reset a stale working `planStatus` back to `IDLE`.
pub(super) fn needs_idle_reset(conn: &Connection, session_id: &str, at: i64, stopped: &[String], live: Option<&Shared>) -> ApiResult<bool> {
    if super::stopping::in_memory_work(live, session_id, stopped) {
        return Ok(false);
    }
    let working = repo::get_session(conn, session_id)?.and_then(|s| s["planStatus"].as_str().map(is_working_status)).unwrap_or(false);
    Ok(working && !spoke_since(conn, session_id, at)? && !works_on(conn, session_id, stopped)?)
}

/// The clicks the conversation does not tell yet (or silent clicks that still need to reset a stale working status).
pub(super) fn new_clicks<'a>(
    conn: &Connection,
    session_id: &str,
    clicks: &'a [Click],
    stopped: &[String],
    live: Option<&Shared>,
) -> ApiResult<Vec<&'a Click>> {
    let mut new = Vec::new();
    for click in clicks {
        if click.is_silent() {
            let at = click.message["timestamp"].as_i64().unwrap_or_default();
            if click.idle && needs_idle_reset(conn, session_id, at, stopped, live)? {
                new.push(click);
            }
        } else if repo::get_message(conn, click.message["id"].as_str().unwrap_or_default())?.is_none() {
            new.push(click);
        }
    }
    Ok(new)
}

/// Those of the stopped `runs` that are not stored as such.
pub(super) fn not_cancelled(conn: &Connection, stopped: &[String]) -> ApiResult<Vec<(String, Value)>> {
    let mut open = Vec::new();
    for id in stopped {
        if let Some(run) = runs::get_run(conn, id)?.filter(|run| !runs::truthy(&run["cancelled"])) {
            open.push((id.clone(), run));
        }
    }
    Ok(open)
}

/// When the user last stopped the session, if that was at or after `at`.
fn stopped_since(conn: &Connection, session_id: &str, at: i64) -> ApiResult<Option<i64>> {
    let stops = repo::list_messages(conn, session_id)?.into_iter().filter(|m| m["id"].as_str().is_some_and(|id| id.starts_with(CLICK)));
    Ok(stops.filter_map(|m| m["timestamp"].as_i64()).filter(|t| *t >= at).max())
}

/// Whether a plan is one the user stopped: it is stored as a card below the stop, whatever its session says
/// about approvals.
pub fn after_a_stop(conn: &Connection, record: &Record) -> ApiResult<bool> {
    let Record::Plan { session_id, at, stopped, .. } = record else { return Ok(false) };
    Ok(*stopped || stopped_since(conn, session_id, *at)?.is_some())
}

pub(super) fn spoke_since(conn: &Connection, session_id: &str, at: i64) -> ApiResult<bool> {
    Ok(repo::list_messages(conn, session_id)?.iter().any(|m| m["type"] == "USER_TEXT" && m["timestamp"].as_i64() > Some(at)))
}

/// Stores what [`check`] let through.
#[cfg(test)]
fn write(conn: &Connection, record: &Record) -> ApiResult<Put> {
    write_with(conn, record, None)
}

/// Stores what [`check_with`] let through.
fn write_with(conn: &Connection, record: &Record, live: Option<&Shared>) -> ApiResult<Put> {
    let mut put = Put { new: true, ..Put::default() };
    match record {
        Record::Run { run_id, snapshot, message, threads } => {
            let left = missing(conn, run_id, snapshot, message.as_ref(), threads)?;
            for (id, patch) in &left.threads {
                runs::update_thread(conn, id, patch)?;
            }
            // In this transaction, with what they stand for.
            let deliveries = threads.iter().filter(|(id, _)| left.threads.iter().any(|(l, _)| l == id));
            let mut parts: Vec<String> = deliveries.map(|(id, patch)| delivery_mark(id, patch)).collect();
            parts.extend(left.message.iter().filter_map(|m| m["id"].as_str().map(str::to_string)));
            Marks::change(conn, run_id, |marks| marks.parts.extend(parts))?;
            if let Some(message) = &left.message {
                repo::insert_message(conn, message)?;
            }
            if let Some(run) = &left.run {
                runs::save_run(conn, run_id, run)?;
            }
            put.message = left.message.map(|m| (m, true));
            put.dropped = left.dropped;
        }
        Record::Usage { id, at, row } => repo::record_telemetry_as(conn, id, *at, row)?,
        Record::Answer { message_id, content, at } => {
            let patch = tables::MessagePatch { content: Some(content.clone()), ..Default::default() };
            let message = tables::update_message(conn, message_id, patch)?;
            // The session waited for this answer when the program ended.
            if let Some(sid) = message.as_ref().and_then(|m| m["sessionId"].as_str())
                && repo::get_session(conn, sid)?.is_some_and(|s| s["planStatus"] == "PLANNING")
                && !spoke_since(conn, sid, *at)?
            {
                let waits = tables::session_waits_for(conn, sid)?;
                let (status, progress) = waits.map_or(("COMPLETED", Some(100.0)), |waits| (waits, None));
                tables::set_status(conn, sid, status, progress)?;
            }
            put.message = message.map(|m| (m, false));
        }
        Record::Plan { session_id, message_id, message, payload, skill, at, stopped } => {
            let void = spoke_since(conn, session_id, *at)?;
            let stop = stopped_since(conn, session_id, if *stopped { 0 } else { *at })?.or(stopped.then_some(*at));
            if let Some(stop) = stop.filter(|_| !void) {
                return late_plan(conn, record, stop);
            }
            if let Some(message) = message {
                let mut message = message.clone();
                if void {
                    message["type"] = json!("SYSTEM_EVENT");
                }
                repo::insert_message(conn, &message)?;
            }
            let patch = if void {
                put.dropped = Some("用户后来又发了消息");
                tables::MessagePatch { content: Some(VOID_PLAN.into()), ..Default::default() }
            } else {
                tables::set_status(conn, session_id, "AWAITING_PLAN_APPROVAL", None)?;
                tables::MessagePatch {
                    kind: Some("PLAN_APPROVAL_CARD".into()),
                    content: Some(payload["planMarkdown"].as_str().unwrap_or_default().into()),
                    skill_used: skill.clone().map(Some),
                    plan_payload: Some(payload.clone()),
                }
            };
            put.message = tables::update_message(conn, message_id, patch)?.map(|m| (m, message.is_some()));
        }
        Record::Closed { message_id, content } => {
            let patch = tables::MessagePatch { content: Some(content.clone()), ..Default::default() };
            put.message = tables::update_message(conn, message_id, patch)?.map(|m| (m, false));
        }
        Record::Stop { session_id, clicks, runs: stopped, not_started } => {
            let (changed, besides) = super::stopping::write_stop_record(conn, session_id, clicks, stopped, not_started, live)?;
            put.besides.extend(besides);
            put.new = changed;
        }
    }
    Ok(put)
}

/// Stores `record`; with the end of a run also, in the same transaction, that its session does not count as
/// working any longer. Nobody reads the one without the other, and a kernel killed right after it leaves no
/// session that works for ever: a start looks only at runs that have no end.
fn put_with_rest_live(conn: &Connection, record: &Record, live: Option<&Shared>) -> ApiResult<Put> {
    let done = put_with(conn, record, live)?;
    if let Record::Run { snapshot, .. } = record
        && let Some(session) = to_rest(conn, &done)?
    {
        let threads: Vec<String> =
            snapshot["threadIds"].as_array().into_iter().flatten().filter_map(|t| t.as_str().map(str::to_string)).collect();
        let success = ["PUBLISHED", "NO_CHANGES"].contains(&snapshot["phase"].as_str().unwrap_or_default());
        let (progress, status) = super::finish::at_rest(conn, &threads, success)?;
        tables::set_status(conn, &session, status, Some(progress))?;
    }
    Ok(done)
}

/// The same for a run that no kernel works for any more. Its session is idle, as at a start for an interrupted
/// run: whether it is completed is told when the result is wrapped up (`recovery_ops::settle`).
fn put_left_alone(conn: &Connection, record: &Record) -> ApiResult<Put> {
    let done = put(conn, record)?;
    if let (Record::Run { .. }, Some(session)) = (record, to_rest(conn, &done)?) {
        tables::set_status(conn, &session, "IDLE", None)?;
    }
    Ok(done)
}

/// The session that still counts as working though the end that was stored just now is that of its last run at work.
fn to_rest(conn: &Connection, done: &Put) -> ApiResult<Option<String>> {
    let Some((message, true)) = &done.message else { return Ok(None) };
    let session = message["sessionId"].as_str().unwrap_or_default();
    let working = repo::get_session(conn, session)?.is_some_and(|s| s["planStatus"] == "EXECUTING");
    Ok((working && !works_on(conn, session, &[])?).then(|| session.to_string()))
}

/// Whether a run of the session is at work that is not one of the `stopped`.
pub(super) fn works_on(conn: &Connection, session_id: &str, stopped: &[String]) -> ApiResult<bool> {
    Ok(repo::list_managed_runs(conn, Some(session_id))?
        .iter()
        .any(|run| at_work(run) && !runs::truthy(&run["cancelled"]) && !stopped.iter().any(|id| run["runId"] == id.as_str())))
}

pub(super) fn at_work(run: &Value) -> bool {
    ["PREPARING", "RUNNING", "REVIEWING", "PUBLISHING"].contains(&run["phase"].as_str().unwrap_or_default())
}

/// The id of the card that cannot stand where the message `id` does, above the stop it came after.
fn below(id: &str) -> String {
    format!("{id}_late")
}

/// A plan that came after the stop of its session, at `stop`: a card below it, and above the card what it is.
fn late_plan(conn: &Connection, record: &Record, stop: i64) -> ApiResult<Put> {
    let Record::Plan { session_id, message_id, message, payload, skill, .. } = record else { return Ok(Put::default()) };
    let mut put = Put { new: true, ..Put::default() };
    // Whoever tells of the plan tells of the stop first: the one who does so for the stop may come later.
    let clicks = repo::list_messages(conn, session_id)?.into_iter().filter(|m| m["id"].as_str().is_some_and(|id| id.starts_with(CLICK)));
    put.besides.extend(clicks.filter(|m| m["timestamp"] == stop).map(|m| (m, true)));
    let mut card = match message {
        Some(message) => message.clone(),
        None => {
            let place = tables::MessagePatch { content: Some(PLACE_OF_LATE_PLAN.into()), ..Default::default() };
            let Some(place) = tables::update_message(conn, message_id, place)? else { return Ok(Put::default()) };
            let sender = (place["senderId"].as_str().unwrap_or_default(), place["senderName"].as_str().unwrap_or_default());
            let mut card = repo::message_value(tables::text_message(session_id, sender, "PLAN_APPROVAL_CARD", ""));
            card["id"] = json!(below(message_id));
            put.besides.push((place, false));
            card
        }
    };
    // The conversation is in the order of these times, and of the insertions within one.
    let now = json!(util::now_ms().max(stop));
    let mut note = repo::message_value(tables::text_message(session_id, ("system", "系统"), "SYSTEM_EVENT", LATE_PLAN));
    note["timestamp"] = now.clone();
    repo::insert_message(conn, &note)?;
    put.besides.push((note, true));
    card["timestamp"] = now;
    repo::insert_message(conn, &card)?;
    let patch = tables::MessagePatch {
        content: Some(payload["planMarkdown"].as_str().unwrap_or_default().into()),
        skill_used: skill.clone().map(Some),
        plan_payload: Some(payload.clone()),
        ..Default::default()
    };
    put.message = tables::update_message(conn, card["id"].as_str().unwrap_or_default(), patch)?.map(|m| (m, true));
    tables::set_status(conn, session_id, "AWAITING_PLAN_APPROVAL", None)?;
    Ok(put)
}

/// Stores `record` in the caller's transaction, once, unless something newer is there.
pub fn put(conn: &Connection, record: &Record) -> ApiResult<Put> {
    put_with(conn, record, None)
}

/// Same as [`put`], checking live in-memory planning/run state while holding the SQLite write lock.
pub(super) fn put_live(conn: &Connection, record: &Record, state: &Shared) -> ApiResult<Put> {
    put_with(conn, record, Some(state))
}

fn put_with(conn: &Connection, record: &Record, live: Option<&Shared>) -> ApiResult<Put> {
    match check_with(conn, record, live)? {
        Check::Go => write_with(conn, record, live),
        Check::Outdated(why) => Ok(Put { dropped: Some(why), ..Put::default() }),
        Check::Stored => Ok(Put::default()),
    }
}

/// What a `Record::Stop` actually wrote in this transaction (empty when `Check::Stored` / no-op).
struct StoredStop {
    session_id: String,
    messages: Vec<(Value, bool)>,
}

impl StoredStop {
    fn from_put(record: &Record, done: &Put) -> Option<Self> {
        let Record::Stop { session_id, .. } = record else { return None };
        done.new.then(|| Self { session_id: session_id.clone(), messages: done.besides.clone() })
    }
}

/// Does `job` for `record`, after storing the stop of its session that still waits, if there is one: what
/// the user stopped does not come before the stop. Also returns that stop when it actually wrote changes, to be told first.
fn in_order<T>(
    tx: &Transaction,
    dir: &Path,
    record: &Record,
    live: Option<&Shared>,
    job: impl FnOnce() -> ApiResult<T>,
) -> ApiResult<(Option<StoredStop>, T)> {
    let stop = match record {
        Record::Plan { session_id, .. } => read(&stop_file(dir, session_id)),
        _ => None,
    };
    let stored = match &stop {
        Some(stop) => StoredStop::from_put(stop, &put_with(tx, stop, live)?),
        None => None,
    };
    Ok((stored, job()?))
}

// ---- the files ----

fn file_of(data_dir: &Path, record: &Record) -> PathBuf {
    match record {
        Record::Run { run_id, .. } => file_named(data_dir, run_id),
        Record::Usage { id, .. } => file_named(data_dir, &format!("usage:{id}")),
        Record::Answer { message_id, .. } => file_named(data_dir, &format!("answer:{message_id}")),
        Record::Plan { message_id, .. } | Record::Closed { message_id, .. } => file_named(data_dir, &format!("plan:{message_id}")),
        Record::Stop { session_id, .. } => stop_file(data_dir, session_id),
    }
}

fn stop_file(data_dir: &Path, session_id: &str) -> PathBuf {
    file_named(data_dir, &format!("stop:{session_id}"))
}

pub(super) fn file_named(data_dir: &Path, name: &str) -> PathBuf {
    let hash = util::hex(&Sha256::digest(name.as_bytes()));
    data_dir.join(DIR).join(format!("{}.json", &hash[..32]))
}

/// Held to replace or remove a file, so that a newer record never goes with an older one.
static FILES: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Whether `there` on disk has no newer content than `record` and can be removed after `record` is stored.
/// Flipping `stopped: false -> true` on a `Record::Plan` only marks it as claimed by a stop and does not
/// carry newer plan payload that must be re-stored once the plan is already in the database.
fn same_for_remove(there: &Record, record: &Record) -> bool {
    if there == record {
        return true;
    }
    match (there, record) {
        (
            Record::Plan { session_id: s1, message_id: m1, message: msg1, payload: p1, skill: sk1, at: a1, .. },
            Record::Plan { session_id: s2, message_id: m2, message: msg2, payload: p2, skill: sk2, at: a2, .. },
        ) => s1 == s2 && m1 == m2 && msg1 == msg2 && p1 == p2 && sk1 == sk2 && a1 == a2,
        _ => false,
    }
}

/// Removes the file of a record that is dealt with, unless a newer one took its place.
fn remove(path: &Path, record: &Record) -> bool {
    let _turn = FILES.lock().unwrap_or_else(|p| p.into_inner());
    let newer = read(path).is_some_and(|there| !same_for_remove(&there, record));
    if !newer {
        let _ = fs::remove_file(path);
    }
    !newer
}

/// Whether a pending `Record::Stop` file on disk for `session_id` already carries an `idle: true` click.
pub(super) fn has_pending_idle_stop(data_dir: &Path, session_id: &str) -> bool {
    matches!(read(&stop_file(data_dir, session_id)), Some(Record::Stop { clicks, .. }) if clicks.iter().any(|c| c.idle))
}

/// Puts down which runs a stop has reached, before anything is waited for: the [`stop`] that follows takes
/// it along, and a kernel killed before that leaves it to the next one.
pub fn stop_reached(state: &Shared, session: &str, runs: &[String]) {
    let rec = Record::Stop { session_id: session.into(), clicks: vec![], runs: runs.to_vec(), not_started: vec![] };
    let _ = put_down(&state.data_dir, rec);
}

/// Claims any unclaimed `Record::Plan` files waiting in `late-verdicts` for `session_id` by atomically
/// flipping `stopped: false -> true` on disk under `FILES`.
///
/// The directory scan runs outside `FILES` (and outside any global stop lock) so disk I/O never blocks
/// stops on other sessions; each candidate is re-read and updated atomically under `FILES`, so concurrent
/// clicks or a post-restart click can claim a waiting plan at most once.
pub(super) fn claim_waiting_plans(data_dir: &Path, session_id: &str) -> bool {
    let mut candidates = Vec::new();
    for entry in fs::read_dir(data_dir.join(DIR)).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.is_file()
            && path.extension().is_some_and(|e| e == "json")
            && let Some(Record::Plan { session_id: sid, stopped: false, .. }) = read(&path)
            && sid == session_id
        {
            candidates.push(path);
        }
    }
    if candidates.is_empty() {
        return false;
    }
    let mut claimed = false;
    for path in candidates {
        let _turn = FILES.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(Record::Plan { session_id: sid, message_id, message, payload, skill, at, stopped: false }) = read(&path)
            && sid == session_id
        {
            let updated = Record::Plan { session_id: sid, message_id, message, payload, skill, at, stopped: true };
            if place(data_dir, &path, &updated).is_ok() {
                claimed = true;
            }
        }
    }
    claimed
}

/// Puts `record` down, with what is there of its run already, and returns it as it is in the file now. Not
/// `async`: nothing can come between a result and its file.
fn put_down(data_dir: &Path, mut record: Record) -> (Record, io::Result<PathBuf>) {
    let target = file_of(data_dir, &record);
    let _turn = FILES.lock().unwrap_or_else(|p| p.into_inner());
    match (&mut record, read(&target)) {
        (Record::Run { message, threads, .. }, Some(Record::Run { message: said, threads: earlier, .. })) => {
            let new = std::mem::take(threads);
            *threads = earlier.into_iter().filter(|(id, _)| !new.iter().any(|(n, _)| n == id)).collect();
            threads.extend(new);
            *message = message.take().or(said);
        }
        (
            Record::Stop { clicks, runs, not_started, .. },
            Some(Record::Stop { clicks: earlier, runs: stopped, not_started: earlier_ns, .. }),
        ) => {
            let new = std::mem::take(clicks);
            *clicks = earlier.into_iter().filter(|c| !new.iter().any(|n| n.message["id"] == c.message["id"])).collect();
            clicks.extend(new);
            let new = std::mem::take(runs);
            *runs = stopped.into_iter().filter(|id| !new.contains(id)).collect();
            runs.extend(new);
            let new = std::mem::take(not_started);
            *not_started = earlier_ns.into_iter().filter(|start| !new.contains(start)).collect();
            not_started.extend(new);
        }
        _ => {}
    }
    let placed = place(data_dir, &target, &record);
    (record, placed.map(|()| target))
}

/// Whole or not at all: written and flushed under another name first.
fn place(data_dir: &Path, target: &Path, record: &Record) -> io::Result<()> {
    crate::fsutil::ensure_private_dir(&data_dir.join(DIR))?;
    let temp = target.with_extension(format!("{}.tmp", util::uuid_prefix(8)));
    let text = serde_json::to_vec(record).map_err(io::Error::other)?;
    let written = crate::fsutil::write_new_private_file(&temp, &text).and_then(|()| fs::rename(&temp, target));
    if written.is_err() {
        let _ = fs::remove_file(&temp);
    }
    written
}

/// The record in a file; `None` for anything that is not a whole one.
fn read(path: &Path) -> Option<Record> {
    let record: Record = serde_json::from_slice(&fs::read(path).ok()?).ok()?;
    let whole = match &record {
        Record::Run { snapshot, message, .. } => {
            snapshot.is_object() && message.as_ref().is_none_or(|m| m["id"].is_string() && m["sessionId"].is_string())
        }
        Record::Plan { payload, .. } => payload["planId"].is_string(),
        Record::Stop { clicks, .. } => clicks.iter().all(|c| c.message["id"].is_string() && c.message["sessionId"].is_string()),
        _ => true,
    };
    whole.then_some(record)
}

/// What a log says of a record: which one it is, and nothing of what it holds.
fn name_of(record: &Record) -> Value {
    match record {
        Record::Run { run_id, snapshot, .. } => json!({ "run": run_id, "phase": snapshot["phase"] }),
        Record::Usage { id, .. } => json!({ "usage": id }),
        Record::Answer { message_id, .. } | Record::Plan { message_id, .. } | Record::Closed { message_id, .. } => {
            json!({ "message": message_id })
        }
        Record::Stop { session_id, .. } => json!({ "stopOf": session_id }),
    }
}

fn dropped(record: &Record, why: &str) {
    logging::warn("REVIEW", "晚到的记录没有补记", json!({ "record": name_of(record), "reason": why }));
}

/// Why a run at rest cannot go on, in the words the user reads; `None` when it can. A result of it may still
/// be on its way into the database, and going on from what is stored would have the same work done, and
/// paid, again. This one answer decides which actions are offered, which are refused, and what is said.
pub async fn held_up(state: &Shared, run_id: &str, way_out: &str) -> Option<String> {
    let path = file_named(&state.data_dir, run_id);
    let Some(record) = read(&path) else {
        return path.exists().then(|| {
            format!(
                "这一轮（{run_id}）有一份补记读不了：文件坏了，或者正被别的程序打开着。里面可能有已经做完的结果，所以不能接着做，免得重做一遍。{way_out}"
            )
        });
    };
    // The file may have outlived its use.
    if matches!(state.db.call(move |conn| check(conn, &record)).await, Ok(Check::Stored | Check::Outdated(_))) {
        return None;
    }
    Some(format!(
        "这一轮（{run_id}）还有做完的结果在等着存进数据库，多半是数据库正被别的程序占着；程序会自己接着试。存好之前不能继续，免得重做一遍。{way_out}"
    ))
}

/// Whether nothing that was put down for `run_id` can still reach it: a card whose run never began is approved
/// again under the same id, and what is left of the run before is not meant for the next one. A file that is stored
/// already goes. `false`: the database or the disk has to let go first.
pub async fn is_free(state: &Shared, run_id: &str, session_id: &str) -> bool {
    for path in [file_named(&state.data_dir, run_id), stop_file(&state.data_dir, session_id)] {
        let Some(record) = read(&path) else {
            if path.exists() {
                return false;
            }
            continue;
        };
        if !runs_of(&record).iter().any(|id| id == run_id) {
            continue;
        }
        let asked = record.clone();
        let settled = matches!(state.db.call(move |conn| check(conn, &asked)).await, Ok(Check::Stored | Check::Outdated(_)));
        if !settled || !remove(&path, &record) || path.exists() {
            return false;
        }
    }
    true
}

/// The receipt of a delivery that still waits for the database.
pub async fn waiting_receipt(state: &Shared, run_id: &str, thread: &str) -> Option<Value> {
    let Some(Record::Run { snapshot, threads, .. }) = read(&file_named(&state.data_dir, run_id)) else { return None };
    let id = run_id.to_string();
    let left = state.db.call(move |conn| missing(conn, &id, &snapshot, None, &threads)).await.ok()?;
    left.threads.into_iter().find(|(id, _)| id == thread).map(|(_, mut patch)| patch["receipt"].take())
}

// ---- at a start ----

/// What [`at_start`] could not store, along with the run ids whose results are still waiting.
#[derive(Default)]
pub struct Waiting(Vec<PathBuf>, Vec<String>);

impl Waiting {
    pub fn go_on(self, state: &Shared) {
        for path in self.0 {
            tokio::spawn(later(state.clone(), Kept::File(path), Box::pin(std::future::ready(()))));
        }
    }

    pub fn runs_left(&self) -> &[String] {
        &self.1
    }
}

/// Deals with what the last kernel left, before anything looks at the runs. The order matters: the ends
/// that were put down go in first, since `recover` calls a run interrupted that has none; and a write-back
/// into a user's folder that was cut off is ended before the runs are told by it.
pub async fn at_start(data_dir: &Path, db: &Db) -> ApiResult<Waiting> {
    let (stored, mut waiting, runs_left) = replay(data_dir, db).await;
    if stored > 0 {
        logging::info("RUN", "已补记上次没存进数据库的结果", json!({ "count": stored }));
    }
    if let Err(error) = crate::local::settle::recover_all(data_dir, db).await {
        logging::error("LOCAL", "没做完的写回没有处理完", json!({ "error": error }));
    }
    waiting.1 = runs_left.clone();
    let marked = db.call(move |conn| runs::recover_where(conn, |id| !runs_left.iter().any(|r| r == id))).await?;
    if marked > 0 {
        logging::info("RUN", "已标记中断的运行", json!({ "count": marked }));
    }
    Ok(waiting)
}

/// Stores the records that were put down. One that is outdated goes without a write; one that cannot be
/// read is left where it is and stops nothing. Returns how many are stored, the files that are to be tried
/// again, and the runs they belong to, which are not to be called interrupted before that.
async fn replay(data_dir: &Path, db: &Db) -> (usize, Waiting, Vec<String>) {
    let (mut stored, mut waiting, mut runs_left, mut locked) = (0, Waiting::default(), Vec::new(), false);
    let files = fs::read_dir(data_dir.join(DIR)).into_iter().flatten().flatten().map(|entry| entry.path());
    let (whole, cut_off): (Vec<_>, Vec<_>) =
        files.filter(|path| path.is_file()).partition(|path| path.extension().is_some_and(|e| e == "json"));
    for path in cut_off.iter().filter(|path| path.extension().is_some_and(|e| e == "tmp")) {
        let _ = fs::remove_file(path);
    }
    // The stops first: nothing they were meant for comes before them.
    let (stops, others): (Vec<_>, Vec<_>) = whole.into_iter().partition(|path| matches!(read(path), Some(Record::Stop { .. })));
    for path in stops.into_iter().chain(others) {
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned());
        let Some(record) = read(&path) else {
            logging::warn("REVIEW", "跳过一份不完整的补记", json!({ "file": name }));
            continue;
        };
        let asked = record.clone();
        let done = match db.call(move |conn| check(conn, &asked)).await {
            Ok(Check::Outdated(why)) => Ok(Put { dropped: Some(why), ..Put::default() }),
            Ok(Check::Stored) => Ok(Put::default()),
            Err(error) => Err(NotStored::Refused(error)),
            Ok(Check::Go) if locked => Err(NotStored::NotNow(ApiError::unavailable())),
            Ok(Check::Go) => {
                let (record, dir) = (record.clone(), data_dir.to_path_buf());
                db.write_late(|| false, move |tx| in_order(tx, &dir, &record, None, || put_left_alone(tx, &record)))
                    .await
                    .map(|(_, done)| done)
            }
        };
        match done {
            Ok(Put { dropped: None, .. }) => stored += 1,
            Ok(Put { dropped: Some(why), .. }) => dropped(&record, why),
            Err(NotStored::Refused(error)) => {
                logging::error("REVIEW", "一份补记存不进去，先留着", json!({ "file": name, "error": error.message }));
                runs_left.extend(runs_of(&record));
                waiting.0.push(path);
                continue;
            }
            Err(NotStored::NotNow(_)) => {
                logging::warn("REVIEW", "数据库被占着，一份补记过一会儿再存", json!({ "file": name }));
                locked = true;
                runs_left.extend(runs_of(&record));
                waiting.0.push(path);
                continue;
            }
        }
        let _ = fs::remove_file(&path);
    }
    (stored, waiting, runs_left)
}

/// The runs that are not to be called interrupted before `record` is stored.
fn runs_of(record: &Record) -> Vec<String> {
    match record {
        Record::Run { run_id, .. } => vec![run_id.clone()],
        Record::Stop { runs, not_started, .. } => all_stopped(runs, not_started),
        _ => vec![],
    }
}

/// The runs a stop has reached, and those it kept from starting.
pub(super) fn all_stopped(runs: &[String], not_started: &[Unstarted]) -> Vec<String> {
    runs.iter().chain(not_started.iter().filter_map(|start| start.run_id.as_ref())).cloned().collect()
}

/// Runs that need `interrupt` once `record` is stored: one that was kept from starting has its end by then.
fn interrupt_runs_of(record: &Record) -> Vec<String> {
    match record {
        Record::Run { run_id, .. } => vec![run_id.clone()],
        Record::Stop { runs, .. } => runs.clone(),
        _ => vec![],
    }
}

// ---- in a running kernel ----

type Written = std::pin::Pin<Box<dyn Future<Output = ()> + Send>>;

/// Puts `record` down and stores it with `job`, which gets the record as it has to be stored: with what an
/// earlier one of the same run left. An error means that it is not in the database now; unless `job` itself
/// refused it, it is kept and will be.
///
/// Not `async`: the file is there when this returns, before the first wait. What it returns only waits for
/// the answer and may be dropped; the record is stored all the same.
pub fn store<T, F>(state: &Shared, record: Record, job: F) -> impl Future<Output = ApiResult<T>> + Send + use<T, F>
where
    T: Send + 'static,
    F: Fn(&Transaction, &Record) -> ApiResult<T> + Clone + Send + 'static,
{
    let (work, told) = begin(state, record, job, |_| None);
    tokio::spawn(work);
    async move { told.await.unwrap_or_else(|_| Err(ApiError::unavailable())) }
}

type Told<T> = tokio::sync::oneshot::Receiver<ApiResult<T>>;

/// Puts `record` down; what is left to do for it, and where its outcome is told.
fn begin<T, F>(
    state: &Shared,
    record: Record,
    job: F,
    stop_put: fn(&T) -> Option<&Put>,
) -> (impl Future<Output = ()> + Send + use<T, F>, Told<T>)
where
    T: Send + 'static,
    F: Fn(&Transaction, &Record) -> ApiResult<T> + Clone + Send + 'static,
{
    let mut record = record;
    if let Record::Plan { stopped, .. } = &mut record {
        *stopped |= super::stopping::overtaken(state);
    }
    // The file may add the end of an earlier attempt, which the user knows.
    let verdict = if let Record::Run { message, .. } = &record { message.clone() } else { None };
    let (record, placed) = put_down(&state.data_dir, record);
    let kept = placed.map(Kept::File).unwrap_or_else(|error| {
        logging::error("REVIEW", "没能把结果先存成文件", json!({ "record": name_of(&record), "error": error.to_string() }));
        Kept::Memory(Box::new(record.clone()), error)
    });
    let (tell, told) = tokio::sync::oneshot::channel();
    (carry(state.clone(), record, verdict, kept, job, stop_put, tell), told)
}

/// Where a record is until the database takes it.
enum Kept {
    File(PathBuf),
    /// The disk did not take it, and why.
    Memory(Box<Record>, io::Error),
}

impl Kept {
    fn read(&self) -> Option<Record> {
        match self {
            Kept::File(path) => read(path),
            Kept::Memory(record, _) => Some(Record::clone(record)),
        }
    }

    /// `record` is dealt with; `false` when a newer one took its place.
    fn done_with(&self, record: &Record) -> bool {
        match self {
            Kept::File(path) => remove(path, record),
            Kept::Memory(..) => true,
        }
    }
}

/// The code of an error that says: what was asked for is done and kept, and comes by itself.
pub const STORED_LATER: &str = "STORED_LATER";

/// What a user who waits for a plan or an answer reads when it is not stored in time. It is not lost, and
/// asking again would have it paid twice.
fn not_yet(record: &Record, on_disk: bool, error: ApiError) -> ApiError {
    let (what, later) = match record {
        Record::Plan { .. } => ("方案已经做好", "方案卡片会自己出现，不用重新规划"),
        Record::Answer { .. } => ("回答已经写好", "回答会自己出现，不用再问一遍"),
        _ => return error,
    };
    let message = if on_disk {
        format!("{what}，也保住了。数据库现在写不进去，多半是正被别的程序占着；等它空出来，{later}。")
    } else {
        format!("{what}，但数据库和磁盘现在都写不进去。程序开着的时候会继续试，请先别关；写得进去以后，{later}。")
    };
    error.retold(message, STORED_LATER)
}

/// Neither the disk nor the database took the end of a run: the user is told so.
fn kept_nowhere(state: &Shared, verdict: Option<&Value>, error: &io::Error) {
    if let Some(message) = verdict {
        let said = message["content"].as_str().unwrap_or_default();
        let told = format!(
            "这一轮的结论没能保存：数据库和磁盘现在都写不进去（{error}）。程序开着的时候会继续试；要是在这之前关掉了程序，请以下面的原话为准。\n\n{said}"
        );
        let session = message["sessionId"].as_str().unwrap_or_default();
        let warning = tables::text_message(session, ("system", "验收记录"), "SYSTEM_EVENT", &told);
        emit(state, "MESSAGE_ADDED", "message", repo::message_value(warning));
    }
}

/// Stores `record` and does not end before it is stored or the kernel ends. After the first seconds it tells
/// the caller how they went, and the user the `verdict` in it, if that is not stored by then.
async fn carry<T, F>(
    state: Shared,
    record: Record,
    verdict: Option<Value>,
    kept: Kept,
    job: F,
    stop_put: fn(&T) -> Option<&Put>,
    tell: tokio::sync::oneshot::Sender<ApiResult<T>>,
) where
    T: Send + 'static,
    F: Fn(&Transaction, &Record) -> ApiResult<T> + Clone + Send + 'static,
{
    let ending = || state.orchestrator.shutting_down();
    // Before the try: a write that gets through right after it counts.
    let written = state.db.written();
    let (to_store, dir, st) = (record.clone(), state.data_dir.clone(), state.clone());
    match state.db.write_late(ending, move |tx| in_order(tx, &dir, &to_store, Some(&st), || job(tx, &to_store))).await {
        Ok((stop, done)) => {
            // First the file: the caller may look for it (`held_up`).
            kept.done_with(&record);
            if let Some(stop) = stop.or_else(|| stop_put(&done).and_then(|p| StoredStop::from_put(&record, p))) {
                tell_stop(&state, &stop).await;
            }
            let _ = tell.send(Ok(done));
        }
        Err(NotStored::Refused(error)) if !error.status.is_server_error() && !matches!(record, Record::Run { .. }) => {
            dropped(&record, &error.message);
            kept.done_with(&record);
            let _ = tell.send(Err(error));
        }
        Err(NotStored::NotNow(error) | NotStored::Refused(error)) => {
            if let Some(verdict) = &verdict {
                emit(&state, "MESSAGE_ADDED", "message", verdict.clone());
            }
            if let Kept::Memory(_, disk) = &kept {
                kept_nowhere(&state, verdict.as_ref(), disk);
            }
            let _ = tell.send(Err(not_yet(&record, matches!(kept, Kept::File(_)), error)));
            later(state, kept, written).await;
        }
    }
}

/// Tries again and again, with pauses, until the record is stored, outdated, or stored by another one's try.
async fn later(state: Shared, kept: Kept, mut written: Written) {
    let (mut pause, mut refused) = (PAUSE, false);
    loop {
        // A refusal has nothing to do with the lock; only time may change it.
        tokio::select! {
            () = &mut written, if !refused => {}
            () = tokio::time::sleep(pause) => {}
        }
        if state.orchestrator.shutting_down() {
            return;
        }
        written = state.db.written();
        let Some(record) = kept.read() else { return };
        let (to_store, dir, st) = (record.clone(), state.data_dir.clone(), state.clone());
        let left_alone = matches!(&record, Record::Run { run_id, .. } if state.orchestrator.registry().run(run_id).is_none());
        let (stop, done) = match state
            .db
            .write_soon(move |tx| {
                in_order(tx, &dir, &to_store, Some(&st), || {
                    if left_alone { put_left_alone(tx, &to_store) } else { put_with_rest_live(tx, &to_store, Some(&st)) }
                })
            })
            .await
        {
            Ok(done) => done,
            Err(why) => {
                let again = matches!(why, NotStored::Refused(_));
                if let NotStored::Refused(error) = &why
                    && !refused
                {
                    logging::error("REVIEW", "一份补记存不进去，先留着", json!({ "error": error.message }));
                }
                refused = again;
                pause = (pause * 2).min(if refused { LONGEST_REFUSED } else { LONGEST_PAUSE });
                continue;
            }
        };
        if let Some(why) = done.dropped {
            dropped(&record, why);
        }
        if let Some(stop) = stop {
            tell_stop(&state, &stop).await;
        }
        if done.new {
            if let Some(stop) = StoredStop::from_put(&record, &done) {
                tell_stop(&state, &stop).await;
            } else {
                stored_late(&state, &record, done).await;
            }
        }
        if !kept.done_with(&record) {
            (pause, refused) = (PAUSE, false);
            continue;
        }
        // Left alone at the start, and nobody works for it. One that waits for another record goes with that.
        for left in interrupt_runs_of(&record) {
            interrupt(&state, left).await;
        }
        return;
    }
}

/// What a start does with a run that was at work, for one it had to leave alone. Clicks come meanwhile: one of them may
/// have begun it, or may be about to.
pub(super) async fn interrupt(state: &Shared, run_id: String) {
    let _turn = super::take_back::alone(state, &run_id).await;
    if state.orchestrator.registry().run(&run_id).is_some() || file_named(&state.data_dir, &run_id).exists() {
        return;
    }
    #[cfg(test)]
    super::take_back::reach(state, super::wrap_up::At::Interrupting).await;
    if let Err(e) = state.db.call(move |conn| runs::recover_where(conn, |id| id == run_id)).await {
        logging::error("RUN", "中断的运行没有标记", json!({ "error": e.message }));
    }
}

/// What the caller of [`store`] would have done next, or a start.
async fn stored_late(state: &Shared, record: &Record, done: Put) {
    if let Record::Run { threads, .. } = record {
        for (id, _) in threads {
            super::managed::emit_thread(state, super::managed::get_thread(state, id).await);
        }
    }
    tell_messages(state, &done);
    let Some((message, _)) = done.message else { return };
    let session = message["sessionId"].as_str().unwrap_or_default().to_string();
    if let Record::Run { run_id, snapshot, .. } = record {
        let success = ["PUBLISHED", "NO_CHANGES"].contains(&snapshot["phase"].as_str().unwrap_or_default());
        let id = run_id.clone();
        let run = state.db.call(move |conn| runs::get_run(conn, &id)).await.ok().flatten().unwrap_or(Value::Null);
        // As after a restart for a run whose result is there but not wrapped up; it goes no further than
        // the session's status for a run without a plan or one that did not succeed.
        let content = message["content"].as_str().unwrap_or_default();
        if success && super::recovery_ops::settle(state, &run, content).await {
            return;
        }
        super::finish::recompute(state, &session, Some((run_id, success))).await;
        if state.orchestrator.registry().run(run_id).is_some() {
            return;
        }
    }
    if let Ok(Some(session)) = state.db.call(move |conn| repo::get_session(conn, &session)).await {
        emit(state, "SESSION_UPDATED", "session", session);
    }
}

/// Tells the clients the messages a record brought, in the order they have in the conversation.
pub fn tell_messages(state: &Shared, done: &Put) {
    for (message, new) in done.besides.iter().chain(&done.message) {
        if *new {
            emit(state, "MESSAGE_ADDED", "message", message.clone());
        } else {
            emit(state, "MESSAGE_UPDATED", "message", super::plans::streaming(message, false));
        }
    }
}

/// Tells the clients of a stop that wrote new changes just now.
async fn tell_stop(state: &Shared, stop: &StoredStop) {
    for (message, new) in &stop.messages {
        emit(state, if *new { "MESSAGE_ADDED" } else { "MESSAGE_UPDATED" }, "message", message.clone());
    }
    let sid = stop.session_id.clone();
    if let Ok(Some(session)) = state.db.call(move |conn| repo::get_session(conn, &sid)).await {
        if stop.messages.iter().any(|(_, new)| !new) && session["planStatus"] == "AWAITING_PLAN_APPROVAL" {
            super::take_back::waits_again(state, session["supervisorAgentId"].as_str().unwrap_or_default());
        }
        emit(state, "SESSION_UPDATED", "session", session);
        let _ = state.announce_agents_of(&stop.session_id).await;
    }
}

/// How long the click on "stop" waits to hear that it is stored. It holds either way.
const STOP_ANSWER: Duration = Duration::from_secs(2);

/// The user stopped a session: `clicks` and `runs` count from now on, whatever the database is doing.
/// Whether they are stored already; if not they will be, and nothing of the stop depends on that.
///
/// Not `async`: the file is there when this returns.
pub fn stop(state: &Shared, session: &str, clicks: Vec<Click>, runs: Vec<String>) -> impl Future<Output = bool> + Send + use<> {
    stop_record(state, Record::Stop { session_id: session.into(), clicks, runs, not_started: vec![] })
}

pub(super) fn stop_not_started(state: &Shared, session: &str, click: Click, start: Unstarted) -> impl Future<Output = bool> + Send + use<> {
    stop_record(state, Record::Stop { session_id: session.into(), clicks: vec![click], runs: vec![], not_started: vec![start] })
}

fn stop_record(state: &Shared, record: Record) -> impl Future<Output = bool> + Send + use<> {
    let st = state.clone();
    let (work, mut told) = begin(state, record, move |tx, record| put_live(tx, record, &st), |p| Some(p));
    // Carried on by itself if the click's request goes away, and by the click as long as it is there.
    let work = work.boxed().shared();
    tokio::spawn(work.clone());
    let answer = async move {
        tokio::select! {
            biased;
            answer = &mut told => answer,
            () = work => told.await,
        }
    };
    async move { matches!(tokio::time::timeout(STOP_ANSWER, answer).await, Ok(Ok(Ok(_)))) }
}

/// The place of a plan whose planning was stopped says so, also when the database is busy.
pub async fn closed(state: &Shared, message_id: String, content: &str) -> ApiResult<Option<Value>> {
    let record = Record::Closed { message_id, content: content.into() };
    store(state, record, |tx, record| Ok(put(tx, record)?.message.map(|(m, _)| m))).await
}

/// The snapshot of a run, stored with patience but never later: for a step that must not be taken
/// unrecorded, and that is not taken when this fails.
pub async fn persist(state: &Shared, run: &Run, phase: &str) -> ApiResult<Value> {
    let (id, snapshot) = (run.run_id.clone(), run.snapshot(phase, None));
    Ok(state.db.write_late(|| state.orchestrator.shutting_down(), move |tx| runs::save_run(tx, &id, &snapshot)).await?)
}

/// The snapshot of a run with what was paid for, and a member's delivery.
pub async fn keep_run(state: &Shared, run: &Run, phase: &str, delivered: Option<(String, Value)>) -> ApiResult<Value> {
    let record = Record::Run {
        run_id: run.run_id.clone(),
        snapshot: run.snapshot(phase, None),
        message: None,
        threads: delivered.into_iter().collect(),
    };
    let (id, asked) = (run.run_id.clone(), record.clone());
    let job = move |tx: &Transaction, record: &Record| Ok((put(tx, record)?.dropped, runs::get_run(tx, &id)?.unwrap_or(Value::Null)));
    let (why, saved) = store(state, record, job).await?;
    if let Some(why) = why {
        dropped(&asked, why);
    }
    Ok(saved)
}

/// Like [`store`], not `async`: the usage is safe when this returns.
pub fn usage(state: &Shared, row: TelemetryRow) -> impl Future<Output = ApiResult<()>> + Send + use<> {
    let record = Record::Usage { id: format!("tel_{}", util::uuid_prefix(12)), at: util::now_ms(), row };
    store(state, record, |tx, record| put(tx, record).map(|_| ()))
}

/// The record of a paid plan. `existing`: the message that waits for it, else a new one gets `new_id`.
pub fn plan(session: &str, sender: (&str, &str), existing: Option<&str>, new_id: &str, payload: &Value, skill: Option<&str>) -> Record {
    let mut payload = payload.clone();
    payload["status"] = json!("PENDING");
    if let Some(map) = payload.as_object_mut() {
        map.shift_remove("runId");
    }
    let message = existing.is_none().then(|| {
        let mut message = repo::message_value(tables::text_message(session, sender, "PLAN_APPROVAL_CARD", ""));
        message["id"] = json!(new_id);
        message
    });
    Record::Plan {
        session_id: session.into(),
        message_id: existing.unwrap_or(new_id).into(),
        message,
        payload,
        skill: skill.map(str::to_string),
        at: util::now_ms(),
        stopped: false,
    }
}

/// Stores the end of `run` with its message, at once or as soon as the database takes it. `Some`, the message
/// and whether the run belongs to a plan, when it is stored: the caller tells it and goes on. `None` when it
/// is not: the user has been told all the same, this module goes on with it, and the caller only gives the
/// run back. `None` without a word when the run or its session is over or gone.
pub async fn keep(state: &Shared, run: &Run, phase: &str, result: &str, sender: (&str, &str)) -> Option<(Value, bool)> {
    let mut message = repo::message_value(tables::text_message(&run.session_id, sender, "EXECUTION_FEEDBACK", result));
    if let (Some(thread), Some(fields)) = (run.thread_ids.first(), message.as_object_mut()) {
        // In the order a stored message is read in: `message_version` is made of its text.
        let at = fields.shift_remove("timestamp");
        fields.insert("linkedThreadId".into(), json!(thread));
        fields.insert("timestamp".into(), json!(at));
    }
    let mut snapshot = run.snapshot(phase, Some(result));
    snapshot["feedbackId"] = message["id"].clone();
    let planned = runs::truthy(&snapshot["planId"]);
    let record = Record::Run { run_id: run.run_id.clone(), snapshot, message: Some(message.clone()), threads: Vec::new() };
    match store(state, record.clone(), |tx, record| put_with_rest_live(tx, record, None)).await {
        Ok(Put { dropped: None, .. }) => {
            let id = run.run_id.clone();
            let run = state.db.call(move |conn| runs::get_run(conn, &id)).await.ok().flatten();
            Some((message, run.map_or(planned, |r| runs::truthy(&r["planId"]))))
        }
        Ok(Put { dropped: Some(why), .. }) => {
            dropped(&record, why);
            None
        }
        Err(error) => {
            logging::warn("REVIEW", "验收结论还没存进数据库", json!({ "run": run.run_id, "error": error.message }));
            None
        }
    }
}

#[cfg(test)]
#[path = "late_tests.rs"]
mod tests;
