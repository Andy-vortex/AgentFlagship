//! What already happened and must not be lost because another process keeps the database's write lock.
//!
//! The end of a run (its verdict and the message that says so) may have cost a paid review, and a merge
//! may be done. When it cannot be stored ([`keep`]):
//!
//! 1. the user is told at once: the message goes to the clients before it is stored;
//! 2. it is tried again for some seconds (`Db::write_late`);
//! 3. then it is put down in a file of its own under `<data>/late-verdicts`, which needs no lock, and
//!    stored from there as soon as the database takes it: by a task of this process, or at the next start
//!    before `runs::recover` ([`replay`]), which would take the run for an interrupted one;
//! 4. when there is no file either, the user is told that the verdict is not kept, with its words.
//!
//! Stored late never means stored over something newer ([`put`]): only while the run is at the revision
//! it had when its end could not be stored, and still at work there.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use rusqlite::Connection;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::managed::{Run, emit};
use super::runs;
use crate::db::Db;
use crate::error::ApiResult;
use crate::server::Shared;
use crate::{logging, repo, util};

const DIR: &str = "late-verdicts";

/// Between two tries once the file is there; the last one is used from then on.
const PAUSES: [Duration; 4] = [Duration::from_secs(2), Duration::from_secs(5), Duration::from_secs(15), Duration::from_secs(60)];

/// The end of a run as it is to be stored.
#[derive(Clone, Debug, PartialEq)]
pub struct End {
    run_id: String,
    /// The stored run's revision when this could not be stored.
    base: i64,
    /// What `save_run` gets.
    snapshot: Value,
    message: Value,
}

#[derive(Debug, PartialEq)]
pub enum Put {
    /// Stored now or earlier: the message, and whether the run belongs to a plan.
    Stored(Value, bool),
    /// Not stored, because something newer is there; why.
    Outdated(&'static str),
}

/// Stores `end` in the caller's transaction, once.
pub fn put(conn: &Connection, end: &End) -> ApiResult<Put> {
    let Some(run) = runs::get_run(conn, &end.run_id)? else { return Ok(Put::Outdated("运行已经不在了")) };
    if run["feedbackId"] == end.message["id"] {
        return Ok(Put::Stored(end.message.clone(), runs::truthy(&run["planId"])));
    }
    if run["revision"] != end.base {
        return Ok(Put::Outdated("运行已经被别的操作改过了"));
    }
    if !["PREPARING", "RUNNING", "REVIEWING", "PUBLISHING"].contains(&run["phase"].as_str().unwrap_or_default()) {
        return Ok(Put::Outdated("运行已经结束了"));
    }
    if repo::get_session(conn, end.snapshot["sessionId"].as_str().unwrap_or_default())?.is_none() {
        return Ok(Put::Outdated("会话已经不在了"));
    }
    repo::insert_message(conn, &end.message)?;
    let saved = runs::save_run(conn, &end.run_id, &end.snapshot)?;
    Ok(Put::Stored(end.message.clone(), runs::truthy(&saved["planId"])))
}

// ---- the files ----

fn file_of(data_dir: &Path, run_id: &str) -> PathBuf {
    let hash = util::hex(&Sha256::digest(run_id.as_bytes()));
    data_dir.join(DIR).join(format!("{}.json", &hash[..32]))
}

/// Whole or not at all: written and flushed under another name first.
fn put_down(data_dir: &Path, end: &End) -> io::Result<()> {
    crate::fsutil::ensure_private_dir(&data_dir.join(DIR))?;
    let target = file_of(data_dir, &end.run_id);
    let temp = target.with_extension(format!("{}.tmp", util::uuid_prefix(8)));
    let text = json!({ "runId": end.run_id, "base": end.base, "snapshot": end.snapshot, "message": end.message }).to_string();
    let written = crate::fsutil::write_new_private_file(&temp, text.as_bytes()).and_then(|()| fs::rename(&temp, &target));
    if written.is_err() {
        let _ = fs::remove_file(&temp);
    }
    written
}

/// The end in a file; `None` for anything that is not a whole one.
fn read(path: &Path) -> Option<End> {
    let value: Value = serde_json::from_slice(&fs::read(path).ok()?).ok()?;
    let whole = value["snapshot"].is_object() && value["message"]["id"].is_string() && value["message"]["sessionId"].is_string();
    let end = End {
        run_id: value["runId"].as_str()?.to_string(),
        base: value["base"].as_i64()?,
        snapshot: value["snapshot"].clone(),
        message: value["message"].clone(),
    };
    whole.then_some(end)
}

fn dropped(end: &End, why: &str) {
    logging::warn("REVIEW", "晚到的验收结论没有补记", json!({ "run": end.run_id, "reason": why, "phase": end.snapshot["phase"] }));
}

/// At a start, before anything looks at the runs: stores the ends that were put down. A file that cannot
/// be read, or whose end the database refuses, is left where it is and stops nothing. A write lock that
/// stays taken is an error, as it is for `runs::recover`, which must not see these runs without their ends.
pub async fn replay(data_dir: &Path, db: &Db) -> ApiResult<usize> {
    let mut count = 0;
    let files = fs::read_dir(data_dir.join(DIR)).into_iter().flatten().flatten().map(|entry| entry.path());
    for path in files.filter(|path| path.extension().is_some_and(|e| e == "json")) {
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned());
        let Some(end) = read(&path) else {
            logging::warn("REVIEW", "跳过一份不完整的验收结论记录", json!({ "file": name }));
            continue;
        };
        let stored = end.clone();
        let done = db.write_late(
            || false,
            move |tx| {
                tx.execute_batch("SAVEPOINT late_end")?;
                let done = put(tx, &stored);
                if done.is_err() {
                    tx.execute_batch("ROLLBACK TO late_end")?;
                }
                Ok(done)
            },
        );
        match done.await? {
            Ok(Put::Stored(..)) => count += 1,
            Ok(Put::Outdated(why)) => dropped(&end, why),
            Err(error) => {
                logging::error(
                    "REVIEW",
                    "一份验收结论补记不进去，先留着",
                    json!({ "file": name, "run": end.run_id, "error": error.message }),
                );
                continue;
            }
        }
        let _ = fs::remove_file(&path);
    }
    Ok(count)
}

// ---- in a running kernel ----

/// The snapshot of a run, stored with patience: for a step that must not be taken unrecorded, or for
/// what was paid for.
pub async fn persist(state: &Shared, run: &Run, phase: &str) -> ApiResult<Value> {
    let (id, snapshot) = (run.run_id.clone(), run.snapshot(phase, None));
    state.db.write_late(|| state.orchestrator.shutting_down(), move |tx| runs::save_run(tx, &id, &snapshot)).await
}

/// The end of `run`, which could not be stored a moment ago. `Some`, the message and whether the run
/// belongs to a plan, when it is stored after all: the caller goes on as if nothing had been. `None` when
/// it is not: this module goes on with it, and the caller only gives the run back.
#[cfg_attr(not(test), expect(dead_code, reason = "`finish::finish` calls it once WU1 is merged"))]
pub async fn keep(state: &Shared, run: &Run, phase: &str, result: &str, sender: (&str, &str)) -> Option<(Value, bool)> {
    let mut message = repo::message_value(repo::NewMessage {
        session_id: run.session_id.clone(),
        sender_id: sender.0.into(),
        sender_name: Some(sender.1.into()),
        kind: "EXECUTION_FEEDBACK",
        content: result.into(),
        attachments: Vec::new(),
        skill_used: None,
    });
    if let Some(thread) = run.thread_ids.first() {
        message["linkedThreadId"] = json!(thread);
    }
    let mut snapshot = run.snapshot(phase, Some(result));
    snapshot["feedbackId"] = message["id"].clone();
    let id = run.run_id.clone();
    // Reading needs no lock. A run that is not there is found out by `put`.
    let base = state.db.call(move |conn| runs::get_run(conn, &id)).await.ok().flatten().and_then(|r| r["revision"].as_i64()).unwrap_or(0);
    let end = End { run_id: run.run_id.clone(), base, snapshot, message };
    emit(state, "MESSAGE_ADDED", "message", end.message.clone());
    match try_now(state, &end).await {
        Some(Put::Stored(message, planned)) => return Some((message, planned)),
        Some(Put::Outdated(why)) => {
            dropped(&end, why);
            return None;
        }
        None => {}
    }
    let (dir, put_away) = (state.data_dir.clone(), end.clone());
    let kept = tokio::task::spawn_blocking(move || put_down(&dir, &put_away)).await.unwrap_or_else(|e| Err(io::Error::other(e)));
    if let Err(error) = kept {
        logging::error(
            "REVIEW",
            "验收结论没能保存",
            json!({ "run": end.run_id, "phase": phase, "result": result, "error": error.to_string() }),
        );
        let told = format!(
            "这一轮的结论没能保存：数据库和磁盘现在都写不进去（{error}）。程序开着的时候会继续试；要是在这之前关掉了程序，请以下面的原话为准。\n\n{result}"
        );
        let warning = repo::NewMessage {
            session_id: run.session_id.clone(),
            sender_id: "system".into(),
            sender_name: Some("验收记录".into()),
            kind: "SYSTEM_EVENT",
            content: told,
            attachments: Vec::new(),
            skill_used: None,
        };
        emit(state, "MESSAGE_ADDED", "message", repo::message_value(warning));
    }
    tokio::spawn(store_later(state.clone(), end));
    None
}

/// `None`: the database does not take it now.
async fn try_now(state: &Shared, end: &End) -> Option<Put> {
    let stored = end.clone();
    match state.db.write_late(|| state.orchestrator.shutting_down(), move |tx| put(tx, &stored)).await {
        Ok(put) => Some(put),
        Err(error) => {
            logging::warn("REVIEW", "验收结论还没存进数据库", json!({ "run": end.run_id, "error": error.message }));
            None
        }
    }
}

async fn store_later(state: Shared, end: End) {
    for pause in PAUSES.into_iter().chain(std::iter::repeat(PAUSES[PAUSES.len() - 1])) {
        tokio::time::sleep(pause).await;
        if state.orchestrator.shutting_down() {
            return;
        }
        if stored_later(&state, &end).await {
            return;
        }
    }
}

/// One try of [`store_later`]; `true` when there is nothing left to do.
async fn stored_later(state: &Shared, end: &End) -> bool {
    match try_now(state, end).await {
        None => return false,
        Some(Put::Outdated(why)) => dropped(end, why),
        Some(Put::Stored(..)) => {
            let success = ["PUBLISHED", "NO_CHANGES"].contains(&end.snapshot["phase"].as_str().unwrap_or_default());
            let id = end.run_id.clone();
            let run = state.db.call(move |conn| runs::get_run(conn, &id)).await.ok().flatten().unwrap_or(Value::Null);
            // As after a restart for a run whose result is there but not wrapped up; it goes no further than
            // the session's status for a run without a plan or one that did not succeed.
            let content = end.message["content"].as_str().unwrap_or_default();
            if !success || !super::recovery_ops::settle(state, &run, content).await {
                let session = end.message["sessionId"].as_str().unwrap_or_default();
                super::finish::recompute(state, session, Some((&end.run_id, success))).await;
            }
        }
    }
    let _ = fs::remove_file(file_of(&state.data_dir, &end.run_id));
    true
}

#[cfg(test)]
#[path = "late_tests.rs"]
mod tests;
