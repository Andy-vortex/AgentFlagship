//! What was paid for or merged and must not be lost because another process keeps the database's write
//! lock: the end of a run, a member's delivery, the evidence of a review, plans, answers, usage.
//!
//! [`store`] writes such a [`Record`] with `Db::write_late`, which waits some seconds. When the lock
//! cannot be had, the record is put down in a file of its own under `<data>/late-verdicts`, which needs no
//! lock. A kernel that is ending puts it down first and then tries, because it may be gone before the
//! database answers. From the file it is stored
//!
//! - by this process, after its next write that got through (`Db::written`): that is when the lock is
//!   known to be free again, and nobody has to ask for it over and over;
//! - or at the next start ([`at_start`]), before `runs::recover`, which would take the run for an
//!   interrupted one. Is the lock taken then too, the kernel starts all the same and leaves those runs
//!   alone; they are stored after its first write.
//!
//! Stored late never means stored twice, nor over something newer ([`check`]).

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use rusqlite::{Connection, Transaction};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::managed::{Run, emit};
use super::{runs, store as tables};
use crate::db::Db;
use crate::db::busy::NotStored;
use crate::error::{ApiError, ApiResult};
use crate::repo::TelemetryRow;
use crate::server::Shared;
use crate::{logging, repo, util};

const DIR: &str = "late-verdicts";

/// Something to be stored, as it is in a file.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum Record {
    /// A run and what belongs to it. There is one file for a run: the snapshot is the newest one, the
    /// threads are those of all.
    Run {
        run_id: String,
        /// The stored run's revision when this could not be stored; `None` when that was not to be read.
        base: Option<i64>,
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
    },
}

/// What became of a record in the database.
#[derive(Debug, PartialEq)]
pub enum Put {
    /// Stored now or earlier. The message, if it has one, and whether that is new to the clients.
    Stored(Option<(Value, bool)>),
    /// Not stored, because something newer is there; why.
    Outdated(&'static str),
}

#[derive(Debug, PartialEq)]
enum Check {
    Go,
    Stored,
    Outdated(&'static str),
}

/// Whether `record` still belongs into the database. Reads only.
fn check(conn: &Connection, record: &Record) -> ApiResult<Check> {
    let outdated = |why| Ok(Check::Outdated(why));
    match record {
        Record::Run { run_id, base, snapshot, message, threads } => {
            let Some(run) = runs::get_run(conn, run_id)? else { return outdated("运行已经不在了") };
            if message.as_ref().is_some_and(|m| run["feedbackId"] == m["id"]) {
                return Ok(Check::Stored);
            }
            if base.is_some_and(|base| run["revision"] != base) {
                let delivered = |(id, patch): &(String, Value)| {
                    Ok::<_, ApiError>(runs::get_thread(conn, id)?.is_some_and(|t| t["receipt"] == patch["receipt"]))
                };
                let mut all = message.is_none() && !threads.is_empty();
                for thread in threads {
                    all = all && delivered(thread)?;
                }
                return if all { Ok(Check::Stored) } else { outdated("运行已经被别的操作改过了") };
            }
            if !["PREPARING", "RUNNING", "REVIEWING", "PUBLISHING"].contains(&run["phase"].as_str().unwrap_or_default()) {
                return outdated("运行已经结束了");
            }
            if repo::get_session(conn, snapshot["sessionId"].as_str().unwrap_or_default())?.is_none() {
                return outdated("会话已经不在了");
            }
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
        Record::Plan { session_id, message_id, message, payload, at, .. } => {
            let there = repo::get_message(conn, message_id)?;
            match &there {
                Some(m) if m["planPayload"]["planId"] == payload["planId"] => return Ok(Check::Stored),
                Some(m) if m["planPayload"].is_object() => return outdated("那条消息已经有别的方案"),
                None if message.is_none() => return outdated("等方案的消息已经不在了"),
                _ => {}
            }
            if repo::get_session(conn, session_id)?.is_none() {
                return outdated("会话已经不在了");
            }
            if spoke_since(conn, session_id, *at)? {
                return outdated("用户后来又发了消息");
            }
        }
    }
    Ok(Check::Go)
}

fn spoke_since(conn: &Connection, session_id: &str, at: i64) -> ApiResult<bool> {
    Ok(repo::list_messages(conn, session_id)?.iter().any(|m| m["type"] == "USER_TEXT" && m["timestamp"].as_i64() > Some(at)))
}

/// Stores `record`, whatever is there.
fn write(conn: &Connection, record: &Record) -> ApiResult<Put> {
    Ok(Put::Stored(match record {
        Record::Run { run_id, snapshot, message, threads, .. } => {
            for (id, patch) in threads {
                runs::update_thread(conn, id, patch)?;
            }
            if let Some(message) = message {
                repo::insert_message(conn, message)?;
            }
            runs::save_run(conn, run_id, snapshot)?;
            message.clone().map(|m| (m, true))
        }
        Record::Usage { id, at, row } => {
            repo::record_telemetry_as(conn, id, *at, row)?;
            None
        }
        Record::Answer { message_id, content, at } => {
            let patch = tables::MessagePatch { content: Some(content.clone()), ..Default::default() };
            let message = tables::update_message(conn, message_id, patch)?;
            // The session waited for this answer when the program ended.
            if let Some(sid) = message.as_ref().and_then(|m| m["sessionId"].as_str())
                && repo::get_session(conn, sid)?.is_some_and(|s| s["planStatus"] == "PLANNING")
                && !spoke_since(conn, sid, *at)?
            {
                let pending = tables::has_pending_plan(conn, sid)?;
                let (status, progress) = if pending { ("AWAITING_PLAN_APPROVAL", None) } else { ("COMPLETED", Some(100.0)) };
                tables::set_status(conn, sid, status, progress)?;
            }
            message.map(|m| (m, false))
        }
        Record::Plan { session_id, message_id, message, payload, skill, .. } => {
            if let Some(message) = message {
                repo::insert_message(conn, message)?;
            }
            let patch = tables::MessagePatch {
                kind: Some("PLAN_APPROVAL_CARD".into()),
                content: Some(payload["planMarkdown"].as_str().unwrap_or_default().into()),
                skill_used: skill.clone().map(Some),
                plan_payload: Some(payload.clone()),
            };
            let card = tables::update_message(conn, message_id, patch)?;
            tables::set_status(conn, session_id, "AWAITING_PLAN_APPROVAL", None)?;
            card.map(|m| (m, message.is_some()))
        }
    }))
}

/// Stores `record` in the caller's transaction, once, unless something newer is there.
fn put(conn: &Connection, record: &Record) -> ApiResult<Put> {
    match check(conn, record)? {
        Check::Go => write(conn, record),
        Check::Outdated(why) => Ok(Put::Outdated(why)),
        Check::Stored => Ok(Put::Stored(match record {
            Record::Run { message, .. } => message.clone().map(|m| (m, true)),
            _ => None,
        })),
    }
}

// ---- the files ----

fn file_of(data_dir: &Path, record: &Record) -> PathBuf {
    let name = match record {
        Record::Run { run_id, .. } => run_id.clone(),
        Record::Usage { id, .. } => format!("usage:{id}"),
        Record::Answer { message_id, .. } => format!("answer:{message_id}"),
        Record::Plan { message_id, .. } => format!("plan:{message_id}"),
    };
    let hash = util::hex(&Sha256::digest(name.as_bytes()));
    data_dir.join(DIR).join(format!("{}.json", &hash[..32]))
}

/// Held to replace or remove a file, so that a newer record never goes with an older one.
static FILES: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Removes the file of a record that is dealt with, unless a newer one took its place.
fn remove(path: &Path, record: &Record) -> bool {
    let _turn = FILES.lock().unwrap_or_else(|p| p.into_inner());
    let newer = read(path).is_some_and(|there| there != *record);
    if !newer {
        let _ = fs::remove_file(path);
    }
    !newer
}

/// Whole or not at all: written and flushed under another name first.
fn put_down(data_dir: &Path, record: &Record) -> io::Result<()> {
    crate::fsutil::ensure_private_dir(&data_dir.join(DIR))?;
    let target = file_of(data_dir, record);
    let temp = target.with_extension(format!("{}.tmp", util::uuid_prefix(8)));
    let text = serde_json::to_vec(record).map_err(io::Error::other)?;
    let written = crate::fsutil::write_new_private_file(&temp, &text).and_then(|()| {
        let _turn = FILES.lock().unwrap_or_else(|p| p.into_inner());
        fs::rename(&temp, &target)
    });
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
        _ => true,
    };
    whole.then_some(record)
}

fn dropped(record: &Record, why: &str) {
    let what = match record {
        Record::Run { run_id, snapshot, .. } => json!({ "run": run_id, "phase": snapshot["phase"] }),
        Record::Usage { id, .. } => json!({ "usage": id }),
        Record::Answer { message_id, .. } | Record::Plan { message_id, .. } => json!({ "message": message_id }),
    };
    logging::warn("REVIEW", "晚到的记录没有补记", json!({ "record": what, "reason": why }));
}

// ---- at a start ----

/// What [`at_start`] could not store because the write lock was taken.
#[derive(Default)]
pub struct Waiting(Vec<PathBuf>);

impl Waiting {
    pub fn go_on(self, state: &Shared) {
        for path in self.0 {
            tokio::spawn(later(state.clone(), Kept::File(path), state.db.written()));
        }
    }
}

/// Deals with what the last kernel left, before anything looks at the runs. The order matters: the ends
/// that were put down go in first, since `recover` calls a run interrupted that has none; and a write-back
/// into a user's folder that was cut off is ended before the runs are told by it.
pub async fn at_start(data_dir: &Path, db: &Db) -> ApiResult<Waiting> {
    let (stored, waiting, runs_left) = replay(data_dir, db).await;
    if stored > 0 {
        logging::info("RUN", "已补记上次没存进数据库的结果", json!({ "count": stored }));
    }
    if let Err(error) = crate::local::settle::recover_all(data_dir, db).await {
        logging::error("LOCAL", "没做完的写回没有处理完", json!({ "error": error }));
    }
    let marked = db.call(move |conn| runs::recover_where(conn, |id| !runs_left.iter().any(|r| r == id))).await?;
    if marked > 0 {
        logging::info("RUN", "已标记中断的运行", json!({ "count": marked }));
    }
    Ok(waiting)
}

/// Stores the records that were put down. One that is outdated goes without a write; one that cannot be
/// read, or that the database refuses, is left where it is and stops nothing. Returns how many are stored,
/// and when the write lock is taken the other files and the runs in them.
async fn replay(data_dir: &Path, db: &Db) -> (usize, Waiting, Vec<String>) {
    let (mut stored, mut waiting, mut runs_left, mut locked) = (0, Waiting::default(), Vec::new(), false);
    let files = fs::read_dir(data_dir.join(DIR)).into_iter().flatten().flatten().map(|entry| entry.path());
    let (whole, cut_off): (Vec<_>, Vec<_>) =
        files.filter(|path| path.is_file()).partition(|path| path.extension().is_some_and(|e| e == "json"));
    for path in cut_off.iter().filter(|path| path.extension().is_some_and(|e| e == "tmp")) {
        let _ = fs::remove_file(path);
    }
    for path in whole {
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned());
        let Some(record) = read(&path) else {
            logging::warn("REVIEW", "跳过一份不完整的补记", json!({ "file": name }));
            continue;
        };
        let asked = record.clone();
        let done = match db.call(move |conn| check(conn, &asked)).await {
            Ok(Check::Outdated(why)) => Ok(Put::Outdated(why)),
            Ok(Check::Stored) => Ok(Put::Stored(None)),
            Err(error) => Err(NotStored::Refused(error)),
            Ok(Check::Go) if locked => Err(NotStored::NotNow(ApiError::unavailable())),
            Ok(Check::Go) => {
                let record = record.clone();
                db.write_late(|| false, move |tx| put(tx, &record)).await
            }
        };
        match done {
            Ok(Put::Stored(_)) => stored += 1,
            Ok(Put::Outdated(why)) => dropped(&record, why),
            Err(NotStored::Refused(error)) => {
                logging::error("REVIEW", "一份补记存不进去，先留着", json!({ "file": name, "error": error.message }));
                continue;
            }
            Err(NotStored::NotNow(_)) => {
                logging::warn("REVIEW", "数据库被占着，一份补记等下一次写成功之后再存", json!({ "file": name }));
                locked = true;
                if let Record::Run { run_id, .. } = record {
                    runs_left.push(run_id);
                }
                waiting.0.push(path);
                continue;
            }
        }
        let _ = fs::remove_file(&path);
    }
    (stored, waiting, runs_left)
}

// ---- in a running kernel ----

/// Stores `record` with `job`, which gets the record as it has to be stored: with what an earlier one of
/// the same run left. An error means that it is not in the database, but unless `job` itself failed it is
/// kept and will be.
pub async fn store<T, F>(state: &Shared, record: Record, job: F) -> ApiResult<T>
where
    T: Send + 'static,
    F: Fn(&Transaction, &Record) -> ApiResult<T> + Clone + Send + 'static,
{
    let ending = || state.orchestrator.shutting_down();
    let mut record = record;
    let mut kept = None;
    // An earlier record of the same run that still waits goes along, or this one would make it outdated.
    if ending() || file_of(&state.data_dir, &record).exists() {
        (record, kept) = keep_beside(state, record).await;
    }
    // Before the try: a write that gets through right after it counts.
    let written = state.db.written();
    let with = |record: &Record| {
        let (job, record) = (job.clone(), record.clone());
        move |tx: &Transaction| job(tx, &record)
    };
    let mut done = Err(NotStored::NotNow(ApiError::unavailable()));
    if !ending() {
        done = state.db.write_patiently(ending, with(&record)).await;
    }
    if matches!(done, Err(NotStored::NotNow(_))) {
        // First the file: a kernel that ends may be gone before its last try is over.
        if kept.is_none() {
            (record, kept) = keep_beside(state, record).await;
        }
        if ending() {
            done = state.db.write_last(with(&record)).await;
        }
    }
    match done {
        Err(NotStored::NotNow(error)) => {
            tokio::spawn(later(state.clone(), kept.unwrap_or(Kept::Memory(Box::new(record))), written));
            Err(error)
        }
        done => {
            // A refused record of a run may hold what an earlier one left: that is still to be stored.
            if let Some(Kept::File(path)) = kept
                && (done.is_ok() || !matches!(record, Record::Run { .. }))
            {
                remove(&path, &record);
            }
            Ok(done?)
        }
    }
}

/// Where a record is until the database takes it.
enum Kept {
    File(PathBuf),
    Memory(Box<Record>),
}

/// Puts `record` down, with what is there of its run already. `None`: there is no file.
async fn keep_beside(state: &Shared, mut record: Record) -> (Record, Option<Kept>) {
    let path = file_of(&state.data_dir, &record);
    if let Record::Run { run_id, base, message, threads, .. } = &mut record {
        let id = run_id.clone();
        // Reading needs no lock.
        if let Ok(run) = state.db.call(move |conn| runs::get_run(conn, &id)).await {
            *base = Some(run.and_then(|r| r["revision"].as_i64()).unwrap_or(0));
        }
        if let Some(Record::Run { base: then, message: said, threads: earlier, .. }) = read(&path)
            && then == *base
        {
            let new = std::mem::take(threads);
            *threads = earlier.into_iter().filter(|(id, _)| !new.iter().any(|(n, _)| n == id)).collect();
            threads.extend(new);
            *message = message.take().or(said);
        }
    }
    let (dir, down) = (state.data_dir.clone(), record.clone());
    let written = tokio::task::spawn_blocking(move || put_down(&dir, &down)).await.unwrap_or_else(|e| Err(io::Error::other(e)));
    let Err(error) = written else { return (record, Some(Kept::File(path))) };
    logging::error("REVIEW", "没能把结果先存成文件", json!({ "record": record, "error": error.to_string() }));
    if let Record::Run { message: Some(message), .. } = &record {
        let said = message["content"].as_str().unwrap_or_default();
        let told = format!(
            "这一轮的结论没能保存：数据库和磁盘现在都写不进去（{error}）。程序开着的时候会继续试；要是在这之前关掉了程序，请以下面的原话为准。\n\n{said}"
        );
        let session = message["sessionId"].as_str().unwrap_or_default();
        let warning = tables::text_message(session, ("system", "验收记录"), "SYSTEM_EVENT", &told);
        emit(state, "MESSAGE_ADDED", "message", repo::message_value(warning));
    }
    (record, None)
}

/// Tries again after each write of this process that got through.
async fn later(state: Shared, kept: Kept, mut written: std::pin::Pin<Box<dyn Future<Output = ()> + Send>>) {
    loop {
        written.await;
        if state.orchestrator.shutting_down() {
            return;
        }
        written = state.db.written();
        let record = match &kept {
            Kept::File(path) => read(path),
            Kept::Memory(record) => Some(Record::clone(record)),
        };
        // No file: another one's try has stored it.
        let Some(record) = record else { return };
        let to_store = record.clone();
        match state.db.write_late(|| state.orchestrator.shutting_down(), move |tx| put(tx, &to_store)).await {
            Err(NotStored::NotNow(_)) => continue,
            Err(NotStored::Refused(error)) => {
                return logging::error("REVIEW", "一份补记存不进去，先留着", json!({ "error": error.message }));
            }
            Ok(Put::Outdated(why)) => dropped(&record, why),
            Ok(Put::Stored(message)) => stored_late(&state, &record, message).await,
        }
        if let Kept::File(path) = &kept
            && !remove(path, &record)
        {
            continue;
        }
        if let Record::Run { run_id, .. } = record
            && state.orchestrator.registry().run(&run_id).is_none()
        {
            // Left alone at the start: nobody works for it.
            if let Err(e) = state.db.call(move |conn| runs::recover_where(conn, |id| id == run_id)).await {
                logging::error("RUN", "中断的运行没有标记", json!({ "error": e.message }));
            }
        }
        return;
    }
}

/// What the caller of [`store`] would have done next, or a start.
async fn stored_late(state: &Shared, record: &Record, message: Option<(Value, bool)>) {
    let session = message.as_ref().map(|(m, _)| m["sessionId"].as_str().unwrap_or_default().to_string()).unwrap_or_default();
    if let Some((message, new)) = message {
        emit(state, if new { "MESSAGE_ADDED" } else { "MESSAGE_UPDATED" }, "message", message);
    }
    match record {
        Record::Run { run_id, snapshot, message: Some(message), .. } => {
            let success = ["PUBLISHED", "NO_CHANGES"].contains(&snapshot["phase"].as_str().unwrap_or_default());
            let id = run_id.clone();
            let run = state.db.call(move |conn| runs::get_run(conn, &id)).await.ok().flatten().unwrap_or(Value::Null);
            // As after a restart for a run whose result is there but not wrapped up; it goes no further than
            // the session's status for a run without a plan or one that did not succeed.
            let content = message["content"].as_str().unwrap_or_default();
            if !success || !super::recovery_ops::settle(state, &run, content).await {
                super::finish::recompute(state, &session, Some((run_id, success))).await;
            }
        }
        Record::Answer { .. } | Record::Plan { .. } => {
            if let Ok(Some(session)) = state.db.call(move |conn| repo::get_session(conn, &session)).await {
                emit(state, "SESSION_UPDATED", "session", session);
            }
        }
        _ => {}
    }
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
        base: None,
        snapshot: run.snapshot(phase, None),
        message: None,
        threads: delivered.into_iter().collect(),
    };
    let id = run.run_id.clone();
    let job = move |tx: &Transaction, record: &Record| {
        write(tx, record)?;
        Ok(runs::get_run(tx, &id)?.unwrap_or(Value::Null))
    };
    store(state, record, job).await
}

pub async fn usage(state: &Shared, row: TelemetryRow) -> ApiResult<()> {
    let record = Record::Usage { id: format!("tel_{}", util::uuid_prefix(12)), at: util::now_ms(), row };
    store(state, record, |tx, record| write(tx, record).map(|_| ())).await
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
    }
}

/// The end of `run`, which could not be stored a moment ago. The user is told at once. `Some`, the
/// message and whether the run belongs to a plan, when it is stored after all: the caller goes on as if
/// nothing had been. `None` when it is not: this module goes on with it, and the caller only gives the run
/// back.
#[cfg_attr(not(test), expect(dead_code, reason = "`finish::finish` calls it once WU1 is merged"))]
pub async fn keep(state: &Shared, run: &Run, phase: &str, result: &str, sender: (&str, &str)) -> Option<(Value, bool)> {
    let mut message = repo::message_value(tables::text_message(&run.session_id, sender, "EXECUTION_FEEDBACK", result));
    if let Some(thread) = run.thread_ids.first() {
        message["linkedThreadId"] = json!(thread);
    }
    let mut snapshot = run.snapshot(phase, Some(result));
    snapshot["feedbackId"] = message["id"].clone();
    let planned = runs::truthy(&snapshot["planId"]);
    let record = Record::Run { run_id: run.run_id.clone(), base: None, snapshot, message: Some(message.clone()), threads: Vec::new() };
    emit(state, "MESSAGE_ADDED", "message", message.clone());
    match store(state, record.clone(), |tx, record| put(tx, record)).await {
        Ok(Put::Stored(_)) => {
            let id = run.run_id.clone();
            let run = state.db.call(move |conn| runs::get_run(conn, &id)).await.ok().flatten();
            Some((message, run.map_or(planned, |r| runs::truthy(&r["planId"]))))
        }
        Ok(Put::Outdated(why)) => {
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
