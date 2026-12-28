// 改编自 Orca（https://github.com/stablyai/orca）提交 3381ac9 的 src/shared/automations/history/automation-run-retention.ts、src/main/persistence/scheduling-automations/automation-run-operations.ts
// Copyright (c) 2026 Lovecast Inc. MIT 许可，全文见 THIRD-PARTY-NOTICES.md 第 7 节
// 本项目的改动：按 Orca 的规则在 Rust 里用 SQL 重写——每个任务保留 100 条运行、序号不回退、同一原因的连续跳过折成一行

//! Scheduled tasks and their runs in `history.db` (schema version 12). Every function is one step of
//! a caller's transaction; none of them reads the clock or decides whether a run may post.

use rusqlite::{Connection, OptionalExtension, Row, params};
use serde_json::{Value, json};

use super::model::{Missed, RUNS_KEPT, Reason, Trigger};
use super::occurrence;
use super::spec::Spec;

/// Step 12. Re-entrant: two empty tables, and two columns on `messages` that keep who said it with
/// the message itself, so deleting the task or restarting the kernel does not lose it
/// (`orchestrator::scheduled_turn`).
pub fn up(conn: &Connection) -> rusqlite::Result<()> {
    crate::db::ensure_column(conn, "messages", "source_json", "TEXT")?;
    crate::db::ensure_column(conn, "messages", "planning_open", "INTEGER NOT NULL DEFAULT 0")?;
    conn.execute_batch(include_str!("../../sql/012_schedules.sql"))
}

/// Which words the user agreed to. An agreement to earlier words is none: those said that a run calls the supervisor
/// once, which was never sure. Raise it when what a run may cost changes. It is stored before the supervisor's id, so
/// an older kernel that reads it takes it for another supervisor and asks again too.
const COST_WORDS: &str = "2:";

/// The user's agreement that a run calls models and may cost money, and which supervisor it was about.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CostAck {
    pub at: i64,
    pub agent: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Schedule {
    pub id: String,
    pub session_id: String,
    pub name: String,
    pub content: String,
    pub spec: Spec,
    pub enabled: bool,
    pub missed: Missed,
    pub grace_minutes: i64,
    /// The next slot, without the spread; only means something while enabled.
    pub next_run_at: i64,
    /// The slot (or the click) the latest run row is about, whatever became of it.
    pub last_run_at: Option<i64>,
    pub cost_ack: Option<CostAck>,
    pub created_at: i64,
    pub updated_at: i64,
    /// The session's supervisor now. Read with the row, never written.
    pub supervisor: String,
}

/// The supervisor of a stored agreement, if it was given to the words of now.
fn agreed_now(stored: String) -> Option<String> {
    stored.strip_prefix(COST_WORDS).map(str::to_string)
}

impl Schedule {
    /// Whether the user agreed to the cost for the supervisor the session has now.
    pub fn cost_confirmed(&self) -> bool {
        self.cost_ack.as_ref().is_some_and(|ack| ack.agent == self.supervisor)
    }

    /// `ScheduleView`.
    pub fn view(&self) -> Value {
        json!({
            "id": self.id,
            "sessionId": self.session_id,
            "name": self.name,
            "content": self.content,
            "spec": serde_json::from_str::<Value>(&self.spec.to_json()).unwrap_or(Value::Null),
            "enabled": self.enabled,
            "missedPolicy": self.missed.code(),
            "graceMinutes": self.grace_minutes,
            "nextRunAt": self.enabled.then_some(self.next_run_at),
            "spreadMs": occurrence::id_spread_ms(&self.id),
            "lastRunAt": self.last_run_at,
            "costAckAt": self.cost_ack.as_ref().filter(|_| self.cost_confirmed()).map(|ack| ack.at),
            "createdBy": "user",
            "createdAt": self.created_at,
            "updatedAt": self.updated_at,
        })
    }
}

const COLUMNS: &str = "s.id, s.session_id, s.name, s.content, s.spec_json, s.enabled, s.missed_policy, s.grace_minutes, s.next_run_at,
    s.last_run_at, s.cost_ack_at, s.cost_ack_agent, s.created_at, s.updated_at, o.supervisor_agent_id
    FROM schedules s JOIN sessions o ON o.id = s.session_id";

/// A stored text that is none of ours (only after an edit by hand) is an error, never a default.
fn unreadable(index: usize, text: &str) -> rusqlite::Error {
    rusqlite::Error::FromSqlConversionFailure(index, rusqlite::types::Type::Text, format!("unexpected value {text}").into())
}

fn read(row: &Row) -> rusqlite::Result<Schedule> {
    let (spec, missed): (String, String) = (row.get(4)?, row.get(6)?);
    let (at, agent): (Option<i64>, Option<String>) = (row.get(10)?, row.get(11)?);
    Ok(Schedule {
        id: row.get(0)?,
        session_id: row.get(1)?,
        name: row.get(2)?,
        content: row.get(3)?,
        spec: Spec::parse(&spec).map_err(|_| unreadable(4, &spec))?,
        enabled: row.get(5)?,
        missed: Missed::from_code(&missed).ok_or_else(|| unreadable(6, &missed))?,
        grace_minutes: row.get(7)?,
        next_run_at: row.get(8)?,
        last_run_at: row.get(9)?,
        cost_ack: at.zip(agent.and_then(agreed_now)).map(|(at, agent)| CostAck { at, agent }),
        created_at: row.get(12)?,
        updated_at: row.get(13)?,
        supervisor: row.get(14)?,
    })
}

pub fn get(conn: &Connection, id: &str) -> rusqlite::Result<Option<Schedule>> {
    conn.query_row(&format!("SELECT {COLUMNS} WHERE s.id = ?"), [id], read).optional()
}

/// The tasks of a session, oldest first.
pub fn of_session(conn: &Connection, session_id: &str) -> rusqlite::Result<Vec<Schedule>> {
    let mut stmt = conn.prepare(&format!("SELECT {COLUMNS} WHERE s.session_id = ? ORDER BY s.created_at, s.rowid"))?;
    stmt.query_map([session_id], read)?.collect()
}

/// The ids of the enabled tasks, in id order (the order one pass looks at them in).
pub fn enabled_ids(conn: &Connection) -> rusqlite::Result<Vec<String>> {
    conn.prepare("SELECT id FROM schedules WHERE enabled = 1 ORDER BY id")?.query_map([], |r| r.get(0))?.collect()
}

pub fn count_in_session(conn: &Connection, session_id: &str) -> rusqlite::Result<i64> {
    conn.query_row("SELECT count(*) FROM schedules WHERE session_id = ?", [session_id], |r| r.get(0))
}

/// How many tasks are enabled, `except` left out.
pub fn count_enabled(conn: &Connection, except: &str) -> rusqlite::Result<i64> {
    conn.query_row("SELECT count(*) FROM schedules WHERE enabled = 1 AND id <> ?", [except], |r| r.get(0))
}

pub fn insert(conn: &Connection, s: &Schedule) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO schedules (id, session_id, name, content, spec_json, enabled, missed_policy, grace_minutes, next_run_at, last_run_at,
           cost_ack_at, cost_ack_agent, created_at, updated_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        params![
            s.id,
            s.session_id,
            s.name,
            s.content,
            s.spec.to_json(),
            s.enabled,
            s.missed.code(),
            s.grace_minutes,
            s.next_run_at,
            s.last_run_at,
            s.cost_ack.as_ref().map(|a| a.at),
            s.cost_ack.as_ref().map(|a| format!("{COST_WORDS}{}", a.agent)),
            s.created_at,
            s.updated_at
        ],
    )?;
    Ok(())
}

/// Writes what an edit by the user may change.
pub fn save(conn: &Connection, s: &Schedule) -> rusqlite::Result<()> {
    conn.execute(
        "UPDATE schedules SET name = ?, content = ?, spec_json = ?, enabled = ?, missed_policy = ?, grace_minutes = ?, next_run_at = ?,
           cost_ack_at = ?, cost_ack_agent = ?, updated_at = ? WHERE id = ?",
        params![
            s.name,
            s.content,
            s.spec.to_json(),
            s.enabled,
            s.missed.code(),
            s.grace_minutes,
            s.next_run_at,
            s.cost_ack.as_ref().map(|a| a.at),
            s.cost_ack.as_ref().map(|a| format!("{COST_WORDS}{}", a.agent)),
            s.updated_at,
            s.id
        ],
    )?;
    Ok(())
}

pub fn delete(conn: &Connection, id: &str) -> rusqlite::Result<bool> {
    Ok(conn.execute("DELETE FROM schedules WHERE id = ?", [id])? > 0)
}

pub fn set_next(conn: &Connection, id: &str, next_run_at: i64) -> rusqlite::Result<()> {
    conn.execute("UPDATE schedules SET next_run_at = ? WHERE id = ?", params![next_run_at, id])?;
    Ok(())
}

/// Takes the user's agreement to the cost back: the supervisor it was given for is gone.
pub fn clear_cost_ack(conn: &Connection, id: &str) -> rusqlite::Result<()> {
    conn.execute("UPDATE schedules SET cost_ack_at = NULL, cost_ack_agent = NULL WHERE id = ?", [id])?;
    Ok(())
}

/// Whether the slot was posted already (then it never is again).
pub fn slot_posted(conn: &Connection, id: &str, slot: i64) -> rusqlite::Result<bool> {
    conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM schedule_runs WHERE schedule_id = ? AND scheduled_for = ? AND trigger = 'scheduled' AND status = 'posted')",
        params![id, slot],
        |r| r.get(0),
    )
}

/// What became of a slot or a click.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    Posted {
        message_id: String,
    },
    /// `times` slots, the first at `scheduled_for` and the last at `last`.
    Not {
        reason: Reason,
        times: i64,
        last: i64,
    },
}

impl Outcome {
    pub fn not(reason: Reason, slot: i64) -> Outcome {
        Outcome::Not { reason, times: 1, last: slot }
    }
}

/// Adds a run row, or folds a skip into the latest row when that is a skip for the same reason;
/// moves `last_run_at` and drops what is beyond the newest `RUNS_KEPT` rows. The answer is the row.
pub fn record(
    conn: &Connection,
    schedule_id: &str,
    trigger: Trigger,
    scheduled_for: i64,
    outcome: &Outcome,
    now: i64,
) -> rusqlite::Result<Value> {
    let (last_seen, folded) = match outcome {
        Outcome::Posted { .. } => (scheduled_for, None),
        Outcome::Not { reason, times, last } => (*last, fold(conn, schedule_id, trigger, *reason, *times, *last)?),
    };
    let id = match folded {
        Some(id) => id,
        None => add(conn, schedule_id, trigger, scheduled_for, outcome, now)?,
    };
    conn.execute("UPDATE schedules SET last_run_at = ? WHERE id = ?", params![last_seen, schedule_id])?;
    run(conn, &id)
}

fn fold(conn: &Connection, schedule_id: &str, trigger: Trigger, reason: Reason, times: i64, last: i64) -> rusqlite::Result<Option<String>> {
    if !reason.status().starts_with("skipped_") {
        return Ok(None);
    }
    let latest = conn
        .query_row(
            "SELECT id, trigger, reason_code, occurrences FROM schedule_runs WHERE schedule_id = ? ORDER BY run_number DESC LIMIT 1",
            [schedule_id],
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, Option<String>>(2)?, r.get::<_, i64>(3)?)),
        )
        .optional()?;
    let Some((id, _, _, before)) = latest.filter(|(_, t, code, _)| t == trigger.code() && code.as_deref() == Some(reason.code())) else {
        return Ok(None);
    };
    let total = before + times;
    conn.execute(
        "UPDATE schedule_runs SET occurrences = ?, last_occurrence_at = ?, reason = ? WHERE id = ?",
        params![total, last, reason.text(total), id],
    )?;
    Ok(Some(id))
}

fn add(
    conn: &Connection,
    schedule_id: &str,
    trigger: Trigger,
    scheduled_for: i64,
    outcome: &Outcome,
    now: i64,
) -> rusqlite::Result<String> {
    let id = format!("srun_{}", crate::util::hex(&crate::util::random_bytes::<8>()));
    // The newest row is never dropped, so numbers never go back.
    let number: i64 =
        conn.query_row("SELECT coalesce(max(run_number), 0) + 1 FROM schedule_runs WHERE schedule_id = ?", [schedule_id], |r| r.get(0))?;
    let (status, reason, message_id, times, last) = match outcome {
        Outcome::Posted { message_id } => ("posted", None, Some(message_id.as_str()), 1, None),
        Outcome::Not { reason, times, last } => (reason.status(), Some(*reason), None, *times, (*times > 1).then_some(*last)),
    };
    conn.execute(
        "INSERT INTO schedule_runs (id, schedule_id, run_number, trigger, scheduled_for, status, reason_code, reason, message_id, occurrences,
           last_occurrence_at, started_at, created_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, NULL, ?)",
        params![
            id,
            schedule_id,
            number,
            trigger.code(),
            scheduled_for,
            status,
            reason.map(Reason::code),
            reason.map(|r| r.text(times)),
            message_id,
            times,
            last,
            now
        ],
    )?;
    conn.execute("DELETE FROM schedule_runs WHERE schedule_id = ? AND run_number <= ?", params![schedule_id, number - RUNS_KEPT])?;
    Ok(id)
}

const RUN_COLUMNS: &str =
    "SELECT id, schedule_id, run_number, trigger, scheduled_for, status, reason_code, reason, message_id, occurrences,
    last_occurrence_at, started_at, created_at FROM schedule_runs";

/// `ScheduleRunView`.
fn run_view(r: &Row) -> rusqlite::Result<Value> {
    Ok(json!({
        "id": r.get::<_, String>(0)?,
        "scheduleId": r.get::<_, String>(1)?,
        "runNumber": r.get::<_, i64>(2)?,
        "trigger": r.get::<_, String>(3)?,
        "scheduledFor": r.get::<_, i64>(4)?,
        "status": r.get::<_, String>(5)?,
        "reasonCode": r.get::<_, Option<String>>(6)?,
        "reason": r.get::<_, Option<String>>(7)?,
        "messageId": r.get::<_, Option<String>>(8)?,
        "occurrences": r.get::<_, i64>(9)?,
        "lastOccurrenceAt": r.get::<_, Option<i64>>(10)?,
        "startedAt": r.get::<_, Option<i64>>(11)?,
        "createdAt": r.get::<_, i64>(12)?,
    }))
}

pub fn run(conn: &Connection, id: &str) -> rusqlite::Result<Value> {
    conn.query_row(&format!("{RUN_COLUMNS} WHERE id = ?"), [id], run_view)
}

/// Up to `limit` runs of a task, newest first, those numbered below `before` when it is given; and
/// whether older ones are left.
pub fn runs(conn: &Connection, schedule_id: &str, before: Option<i64>, limit: usize) -> rusqlite::Result<(Vec<Value>, bool)> {
    let mut stmt = conn.prepare(&format!("{RUN_COLUMNS} WHERE schedule_id = ? AND run_number < ? ORDER BY run_number DESC LIMIT ?"))?;
    let mut found: Vec<Value> =
        stmt.query_map(params![schedule_id, before.unwrap_or(i64::MAX), limit as i64 + 1], run_view)?.collect::<rusqlite::Result<_>>()?;
    let more = found.len() > limit;
    found.truncate(limit);
    Ok((found, more))
}

/// Planning (or the direct answer) of a posted run has begun.
pub fn mark_started(conn: &Connection, run_id: &str, now: i64) -> rusqlite::Result<Value> {
    conn.execute("UPDATE schedule_runs SET started_at = ? WHERE id = ? AND status = 'posted'", params![now, run_id])?;
    run(conn, run_id)
}

/// What began the run that posted this message, `scheduled` or `manual`; `None` once its task is deleted.
pub fn trigger_of(conn: &Connection, message_id: &str) -> rusqlite::Result<Option<String>> {
    conn.query_row("SELECT trigger FROM schedule_runs WHERE message_id = ?", [message_id], |r| r.get(0)).optional()
}

/// The turn of a posted run ended without a plan or an answer. The run row, when the task still
/// exists and nothing was noted before.
pub fn mark_turn_failed(conn: &Connection, message_id: &str, detail: &str) -> rusqlite::Result<Option<Value>> {
    let changed = conn.execute(
        "UPDATE schedule_runs SET reason_code = ?, reason = ? WHERE message_id = ? AND status = 'posted' AND reason_code IS NULL",
        params![Reason::TurnFailed.code(), Reason::turn_failed(detail), message_id],
    )?;
    if changed == 0 {
        return Ok(None);
    }
    conn.query_row(&format!("{RUN_COLUMNS} WHERE message_id = ?"), [message_id], run_view).map(Some)
}

/// `mark_turn_failed` with the task the run belongs to, for the sockets.
pub fn turn_failed(conn: &mut Connection, message_id: &str, detail: &str) -> crate::error::ApiResult<Option<(Value, Schedule)>> {
    let Some(run) = mark_turn_failed(conn, message_id, detail)? else { return Ok(None) };
    Ok(get(conn, run["scheduleId"].as_str().unwrap_or_default())?.map(|schedule| (run, schedule)))
}

/// At start: posted runs whose planning never began say so. They are not posted again. Most starts find
/// none; those only read, as an `UPDATE` waits for other processes that write even if it changes no row.
pub fn mark_stopped_before_start(conn: &Connection) -> rusqlite::Result<usize> {
    const CUT: &str = "status = 'posted' AND started_at IS NULL AND reason_code IS NULL";
    if !conn.query_row(&format!("SELECT EXISTS (SELECT 1 FROM schedule_runs WHERE {CUT})"), [], |r| r.get(0))? {
        return Ok(0);
    }
    let reason = Reason::StoppedBeforeStart;
    conn.execute(&format!("UPDATE schedule_runs SET reason_code = ?, reason = ? WHERE {CUT}"), params![reason.code(), reason.text(1)])
}
