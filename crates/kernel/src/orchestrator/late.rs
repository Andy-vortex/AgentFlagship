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
//! 3. The file goes when the database has the record.
//!
//! What a kernel leaves is stored at the next start ([`at_start`]), before `runs::recover`, which would
//! take the run for an interrupted one. Is the lock taken then too, the kernel starts all the same, leaves
//! those runs alone and goes on trying.
//!
//! Stored late never means stored twice, nor over something newer ([`check`]). Whether a record is in the
//! database is asked of the thing itself: the receipt on the thread, the id of the message, of the plan, of
//! the usage row. A run's revision says nothing about it, since the run's own next step raises it. What is
//! dropped for something newer is logged with the reason, and a plan's place in the conversation says so.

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

use super::managed::{Run, emit};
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
/// What of a run's snapshot was paid for: it is added also to a run that has ended meanwhile.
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
    },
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
}

#[derive(Debug, PartialEq)]
enum Check {
    Go,
    Stored,
    Outdated(&'static str),
}

/// Where a snapshot says which of this process it is; `runs::save_run` does not store it with the run.
pub const STAMP: &str = "stamp";
static PROCESS: LazyLock<String> = LazyLock::new(|| util::uuid_prefix(12));

/// What tells which of two snapshots of a run at work is the later one: this process, and a number that
/// grows with each. A later one holds all that an earlier one of the same process does.
pub fn stamp() -> Value {
    static TAKEN: AtomicI64 = AtomicI64::new(0);
    json!([*PROCESS, TAKEN.fetch_add(1, Ordering::SeqCst)])
}

fn number(snapshot: &Value) -> Option<i64> {
    snapshot[STAMP][1].as_i64().filter(|_| snapshot[STAMP][0] == PROCESS.as_str())
}

/// Notes that the run is stored from `snapshot`, or from something without a stamp, which changes nothing
/// here. In a temporary table of the kernel's one connection: undone with the transaction, gone with the
/// kernel, and never in the user's file.
pub fn note_stored(conn: &Connection, run_id: &str, snapshot: &Value) -> ApiResult<()> {
    let Some(n) = number(snapshot) else { return Ok(()) };
    conn.execute_batch("CREATE TEMP TABLE IF NOT EXISTS stored_snapshots (run_id TEXT PRIMARY KEY, n INTEGER NOT NULL)")?;
    let sql = "INSERT INTO temp.stored_snapshots VALUES (?1, ?2) ON CONFLICT (run_id) DO UPDATE SET n = max(n, excluded.n)";
    conn.execute(sql, (run_id, n))?;
    Ok(())
}

/// Whether the run was stored from `snapshot` or a later one.
fn holds(conn: &Connection, run_id: &str, snapshot: &Value) -> ApiResult<bool> {
    let Some(asked) = number(snapshot) else { return Ok(false) };
    let known: i64 = conn.query_row("SELECT count(*) FROM sqlite_temp_master WHERE name = 'stored_snapshots'", [], |r| r.get(0))?;
    if known == 0 {
        return Ok(false);
    }
    let sql = "SELECT count(*) FROM temp.stored_snapshots WHERE run_id = ?1 AND n >= ?2";
    Ok(conn.query_row(sql, (run_id, asked), |r| r.get::<_, i64>(0))? > 0)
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
    for (id, patch) in threads {
        let Some(thread) = runs::get_thread(conn, id)? else {
            out.dropped = Some("任务已经不在了");
            continue;
        };
        if thread["receipt"] == patch["receipt"] {
            continue;
        }
        if thread["attempt"].as_i64() > patch["attempt"].as_i64().or(thread["attempt"].as_i64()) {
            out.dropped = Some("这个任务后来又重新做了");
            continue;
        }
        let ended = thread["reworkReason"] == super::stopping::ENDED_BY_USER;
        out.threads.push((id.clone(), if ended { json!({"receipt": patch["receipt"]}) } else { patch.clone() }));
    }
    let at_work = ["PREPARING", "RUNNING", "REVIEWING", "PUBLISHING"].contains(&now["phase"].as_str().unwrap_or_default());
    let end = match message {
        Some(end) if now["feedbackId"] == end["id"] => return Ok(out),
        Some(_) if !at_work => {
            out.dropped = Some("运行已经结束了");
            None
        }
        end => end,
    };
    let held = holds(conn, run_id, snapshot)?;
    if at_work && (end.is_some() || !held) {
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
            match repo::get_message(conn, message_id)? {
                Some(m) if m["planPayload"]["planId"] == payload["planId"] || m["content"] == VOID_PLAN => return Ok(Check::Stored),
                Some(m) if m["planPayload"].is_object() => return outdated("那条消息已经有别的方案"),
                None if message.is_none() => return outdated("等方案的消息已经不在了"),
                _ => {}
            }
        }
    }
    Ok(Check::Go)
}

fn spoke_since(conn: &Connection, session_id: &str, at: i64) -> ApiResult<bool> {
    Ok(repo::list_messages(conn, session_id)?.iter().any(|m| m["type"] == "USER_TEXT" && m["timestamp"].as_i64() > Some(at)))
}

/// Stores what [`check`] let through.
fn write(conn: &Connection, record: &Record) -> ApiResult<Put> {
    let mut put = Put { new: true, ..Put::default() };
    match record {
        Record::Run { run_id, snapshot, message, threads } => {
            let left = missing(conn, run_id, snapshot, message.as_ref(), threads)?;
            for (id, patch) in &left.threads {
                runs::update_thread(conn, id, patch)?;
            }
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
                let pending = tables::has_pending_plan(conn, sid)?;
                let (status, progress) = if pending { ("AWAITING_PLAN_APPROVAL", None) } else { ("COMPLETED", Some(100.0)) };
                tables::set_status(conn, sid, status, progress)?;
            }
            put.message = message.map(|m| (m, false));
        }
        Record::Plan { session_id, message_id, message, payload, skill, at } => {
            let void = spoke_since(conn, session_id, *at)?;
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
    }
    Ok(put)
}

/// Stores `record` in the caller's transaction, once, unless something newer is there.
fn put(conn: &Connection, record: &Record) -> ApiResult<Put> {
    match check(conn, record)? {
        Check::Go => write(conn, record),
        Check::Outdated(why) => Ok(Put { dropped: Some(why), ..Put::default() }),
        Check::Stored => Ok(Put::default()),
    }
}

// ---- the files ----

fn file_of(data_dir: &Path, record: &Record) -> PathBuf {
    match record {
        Record::Run { run_id, .. } => file_named(data_dir, run_id),
        Record::Usage { id, .. } => file_named(data_dir, &format!("usage:{id}")),
        Record::Answer { message_id, .. } => file_named(data_dir, &format!("answer:{message_id}")),
        Record::Plan { message_id, .. } => file_named(data_dir, &format!("plan:{message_id}")),
    }
}

pub(super) fn file_named(data_dir: &Path, name: &str) -> PathBuf {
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

/// Puts `record` down, with what is there of its run already, and returns it as it is in the file now. Not
/// `async`: nothing can come between a result and its file.
fn put_down(data_dir: &Path, mut record: Record) -> (Record, io::Result<PathBuf>) {
    let target = file_of(data_dir, &record);
    let _turn = FILES.lock().unwrap_or_else(|p| p.into_inner());
    if let Record::Run { message, threads, .. } = &mut record
        && let Some(Record::Run { message: said, threads: earlier, .. }) = read(&target)
    {
        let new = std::mem::take(threads);
        *threads = earlier.into_iter().filter(|(id, _)| !new.iter().any(|(n, _)| n == id)).collect();
        threads.extend(new);
        *message = message.take().or(said);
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

/// Whether a result of this run still waits for the database. Until it is there the run must not go on
/// from what is stored: that would have the same work done, and paid, again.
pub fn waits(state: &Shared, run_id: &str) -> bool {
    file_named(&state.data_dir, run_id).exists()
}

/// The receipt of a delivery that still waits for the database.
pub fn waiting_receipt(state: &Shared, run_id: &str, thread: &str) -> Option<Value> {
    let Some(Record::Run { threads, .. }) = read(&file_named(&state.data_dir, run_id)) else { return None };
    threads.into_iter().find(|(id, _)| id == thread).map(|(_, mut patch)| patch["receipt"].take())
}

// ---- at a start ----

/// What [`at_start`] could not store.
#[derive(Default)]
pub struct Waiting(Vec<PathBuf>);

impl Waiting {
    pub fn go_on(self, state: &Shared) {
        for path in self.0 {
            tokio::spawn(later(state.clone(), Kept::File(path), Box::pin(std::future::ready(()))));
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
    for path in whole {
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
                let record = record.clone();
                db.write_late(|| false, move |tx| put(tx, &record)).await
            }
        };
        match done {
            Ok(Put { dropped: None, .. }) => stored += 1,
            Ok(Put { dropped: Some(why), .. }) => dropped(&record, why),
            Err(NotStored::Refused(error)) => {
                logging::error("REVIEW", "一份补记存不进去，先留着", json!({ "file": name, "error": error.message }));
                if let Record::Run { run_id, .. } = record {
                    runs_left.push(run_id);
                }
                waiting.0.push(path);
                continue;
            }
            Err(NotStored::NotNow(_)) => {
                logging::warn("REVIEW", "数据库被占着，一份补记过一会儿再存", json!({ "file": name }));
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
    let (record, placed) = put_down(&state.data_dir, record);
    let kept = placed.map(Kept::File).unwrap_or_else(|error| {
        logging::error("REVIEW", "没能把结果先存成文件", json!({ "record": record, "error": error.to_string() }));
        Kept::Memory(Box::new(record.clone()), error)
    });
    let (tell, told) = tokio::sync::oneshot::channel();
    tokio::spawn(carry(state.clone(), record, kept, job, tell));
    async move { told.await.unwrap_or_else(|_| Err(ApiError::unavailable())) }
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

/// Neither the disk nor the database took the end of a run: the user is told so.
fn kept_nowhere(state: &Shared, record: &Record, error: &io::Error) {
    if let Record::Run { message: Some(message), .. } = record {
        let said = message["content"].as_str().unwrap_or_default();
        let told = format!(
            "这一轮的结论没能保存：数据库和磁盘现在都写不进去（{error}）。程序开着的时候会继续试；要是在这之前关掉了程序，请以下面的原话为准。\n\n{said}"
        );
        let session = message["sessionId"].as_str().unwrap_or_default();
        let warning = tables::text_message(session, ("system", "验收记录"), "SYSTEM_EVENT", &told);
        emit(state, "MESSAGE_ADDED", "message", repo::message_value(warning));
    }
}

/// Stores `record`, tells the caller how the first seconds went, and does not end before it is stored or
/// the kernel ends.
async fn carry<T, F>(state: Shared, record: Record, kept: Kept, job: F, tell: tokio::sync::oneshot::Sender<ApiResult<T>>)
where
    T: Send + 'static,
    F: Fn(&Transaction, &Record) -> ApiResult<T> + Clone + Send + 'static,
{
    let ending = || state.orchestrator.shutting_down();
    // Before the try: a write that gets through right after it counts.
    let written = state.db.written();
    let to_store = record.clone();
    match state.db.write_late(ending, move |tx| job(tx, &to_store)).await {
        Ok(done) => {
            // First the file: the caller may look for it (`waits`).
            kept.done_with(&record);
            let _ = tell.send(Ok(done));
        }
        Err(NotStored::Refused(error)) if !error.status.is_server_error() && !matches!(record, Record::Run { .. }) => {
            dropped(&record, &error.message);
            kept.done_with(&record);
            let _ = tell.send(Err(error));
        }
        Err(NotStored::NotNow(error) | NotStored::Refused(error)) => {
            if let Kept::Memory(_, disk) = &kept {
                kept_nowhere(&state, &record, disk);
            }
            let _ = tell.send(Err(error));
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
        let to_store = record.clone();
        let done = match state.db.write_soon(move |tx| put(tx, &to_store)).await {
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
        if done.new {
            stored_late(&state, &record, done).await;
        }
        if !kept.done_with(&record) {
            (pause, refused) = (PAUSE, false);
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
async fn stored_late(state: &Shared, record: &Record, done: Put) {
    if let Record::Run { threads, .. } = record {
        for (id, _) in threads {
            super::managed::emit_thread(state, super::managed::get_thread(state, id).await);
        }
    }
    let Some((message, new)) = done.message else { return };
    let session = message["sessionId"].as_str().unwrap_or_default().to_string();
    if new {
        emit(state, "MESSAGE_ADDED", "message", message.clone());
    } else {
        emit(state, "MESSAGE_UPDATED", "message", super::plans::streaming(&message, false));
    }
    if let Record::Run { run_id, snapshot, .. } = record {
        let success = ["PUBLISHED", "NO_CHANGES"].contains(&snapshot["phase"].as_str().unwrap_or_default());
        let id = run_id.clone();
        let run = state.db.call(move |conn| runs::get_run(conn, &id)).await.ok().flatten().unwrap_or(Value::Null);
        // As after a restart for a run whose result is there but not wrapped up; it goes no further than
        // the session's status for a run without a plan or one that did not succeed.
        let content = message["content"].as_str().unwrap_or_default();
        if !success || !super::recovery_ops::settle(state, &run, content).await {
            super::finish::recompute(state, &session, Some((run_id, success))).await;
        }
    } else if let Ok(Some(session)) = state.db.call(move |conn| repo::get_session(conn, &session)).await {
        emit(state, "SESSION_UPDATED", "session", session);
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
    let record = Record::Run { run_id: run.run_id.clone(), snapshot, message: Some(message.clone()), threads: Vec::new() };
    emit(state, "MESSAGE_ADDED", "message", message.clone());
    match store(state, record.clone(), |tx, record| put(tx, record)).await {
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
