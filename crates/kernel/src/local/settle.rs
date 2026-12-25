//! Ends the write-backs and undos that stopped in the middle, and says on their runs what became of
//! them: when the kernel starts, and before anything else reads or changes the project (a sync, the next
//! write-back or undo, the end of the run, the deletion of the copy). Until then the user's folder holds
//! half a change that nobody made.
//!
//! What goes on forward is only what its user still wants: the write-back of a run that was cancelled or
//! ended meanwhile, no longer matches its approval, or has no record is taken back instead. One that was in the folder in full
//! already stays there, and can be undone.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use rusqlite::{Connection, TransactionBehavior};
use serde_json::{Value, json};

use super::publish::{
    AGAIN, AWAY, EARLIER, FREE, Fate, Place, Theirs, also, blocking, failed, half, not_back, onto, settle_journals, still, tell, text,
    unfinished_away, unfinished_half, unfinished_stuck, waiting, written,
};
use super::registry::{self, LocalProject};
use super::work::{self, Turn};
use super::{lock, undo};
use crate::error::{ApiError, ApiResult};
use crate::orchestrator::{managed, recovery, runs, store};
use crate::server::Shared;
use crate::{db::Db, logging, repo};

/// On whose behalf the journals are looked at.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum By<'a> {
    /// The kernel starts: no client is there yet, and `recovery_ops::reconcile` follows.
    Start,
    /// The copy is about to take in what the folder has.
    Sync,
    /// This run is written back or undone now; the caller stores what becomes of it.
    Run(&'a str),
    /// The user ends this run: nothing more of it is written. The caller stores what became of it.
    Ending(&'a str),
    /// The copy is deleted, and with it whatever its runs still wait for.
    Deletion,
}

#[derive(Default)]
pub(super) struct Settled {
    fates: HashMap<String, Fate>,
    messages: Vec<Value>,
}

impl Settled {
    /// Shows the clients what was said in the sessions.
    pub fn told(self, state: &Shared) -> HashMap<String, Fate> {
        for message in self.messages {
            managed::emit(state, "MESSAGE_ADDED", "message", message);
        }
        self.fates
    }
}

/// Why nothing else may go on in this folder, when something could not be ended.
pub(super) fn stuck(fates: &HashMap<String, Fate>) -> Option<String> {
    let of = |which: fn(&Fate) -> Option<&Vec<String>>| {
        let found: Vec<&Vec<String>> = fates.values().filter_map(which).collect();
        let mut left: Vec<String> = found.iter().flat_map(|files| files.iter().cloned()).collect();
        left.sort_unstable();
        (!found.is_empty()).then_some(left)
    };
    let away = of(|fate| if let Fate::Away(files) = fate { Some(files) } else { None });
    let broken = of(|fate| if let Fate::Broken(files) = fate { Some(files) } else { None });
    let held = of(|fate| if let Fate::Stuck(files) = fate { Some(files) } else { None });
    let what = match (away, broken, held) {
        (Some(left), ..) => format!("{AWAY}，程序没有动任何文件。{}请先把文件夹放回原来的位置。", half(&left)),
        (None, broken, Some(left)) => {
            format!("{}{}{FREE}然后再试一次。", half(&broken.unwrap_or_default()), not_back(&left))
        }
        (None, Some(left), None) => format!("{}请再试一次。", half(&left)),
        (None, None, None) => return None,
    };
    Some(format!("上一次写回或撤销停在半路，还没收拾完。{what}"))
}

/// What the program does with a half-written run that nobody wants any more.
const TAKE_BACK: &str = "把写进去的恢复原样";

fn is_of(run: &Value, mirror: &Path) -> bool {
    run["targetKind"] == work::LOCAL_FOLDER && registry::normalize(Path::new(text(run, "workspace"))) == mirror
}

/// Ends every open journal of the project. Only for the holder of its lock.
pub(super) async fn settle(place: &Place, db: &Db, by: By<'_>) -> Result<Settled, String> {
    let mirror = registry::normalize(&place.project.mirror_path);
    let ending = if let By::Ending(id) = by { Some(id.to_string()) } else { None };
    let nothing_more = by == By::Deletion;
    let of = mirror.clone();
    let wanted: HashSet<String> = db
        .call(move |conn| {
            let runs = repo::list_managed_runs(conn, None)?;
            // As in `work::undecided`: a run that no longer matches its approval can never be merged.
            let wants = |run: &&Value| {
                !nothing_more
                    && run["cancelled"] != true
                    && Some(text(run, "runId")) != ending.as_deref()
                    && recovery::assert_approved(conn, run).is_ok()
            };
            Ok(runs.iter().filter(|run| is_of(run, &of)).filter(wants).map(|run| text(&run["writeBack"], "id").to_string()).collect())
        })
        .await
        .map_err(|e| e.message)?;
    let (p, still) = (place.clone(), wanted.clone());
    let fates = blocking(move || settle_journals(&p, &still)).await??;
    if by != By::Start && fates.is_empty() {
        return Ok(Settled::default());
    }
    if !fates.is_empty() {
        logging::info("LOCAL", "处理了没做完的写回", json!({ "project": place.project.id, "journals": fates.len() }));
    }
    let own = if let By::Run(id) | By::Ending(id) = by { id.to_string() } else { String::new() };
    let (start, place, found) = (by == By::Start, place.clone(), fates.clone());
    let messages = db
        .call(move |conn| {
            // The runs to store, each with what its session is told. Only reads.
            let changed = |conn: &Connection| -> ApiResult<Vec<(Value, String)>> {
                let mut all = Vec::new();
                for run in repo::list_managed_runs(conn, None)? {
                    if !is_of(&run, &mirror) || text(&run, "runId") == own {
                        continue;
                    }
                    // Filed already, but the run was not told any more.
                    let fate = |id: &str| found.get(id).cloned().or_else(|| place.filed(id));
                    let before = &run["writeBack"];
                    let mut record = before.clone();
                    let (told, silent) = if ["writing", "unfinished"].contains(&text(before, "state")) {
                        let id = text(before, "id");
                        let given_up = !wanted.contains(id);
                        record = after(before.clone(), fate(id).as_ref(), given_up);
                        // At a start, `runs::recover` or the reconciliation says it, but for a run that is over.
                        let recovered = ["PREPARING", "RUNNING", "REVIEWING", "PUBLISHING"].contains(&text(&run, "phase"));
                        (text(&record, "message").to_string(), start && (!given_up || recovered))
                    } else if before["undo"]["state"] == "writing" {
                        let found = fate(text(&before["undo"], "id"));
                        // The reconciliation leaves out the run of a cancelled batch.
                        let later = start && run["cancelled"] != true;
                        let (undo, told) = undo::after(&place, text(before, "id"), &before["undo"], found.as_ref(), later);
                        record["undo"] = undo;
                        if let Some(Fate::Back(theirs)) = &found {
                            also(&mut record, theirs);
                        }
                        // Nothing says an undo that gave way later on: there is no record of it left.
                        (told, later && !record["undo"].is_null())
                    } else {
                        continue;
                    };
                    let same = |a: &Value, b: &Value| a["state"] == b["state"] && a["message"] == b["message"];
                    if same(&record, before) && same(&record["undo"], &before["undo"]) {
                        continue;
                    }
                    let mut next = run;
                    next["writeBack"] = record;
                    all.push((next, if silent { String::new() } else { told }));
                }
                Ok(all)
            };
            // At a start there is mostly nothing to store: then no other process that writes is waited for.
            if changed(&*conn.transaction_with_behavior(TransactionBehavior::Deferred)?)?.is_empty() {
                return Ok(Vec::new());
            }
            let tx = conn.transaction()?;
            let mut messages = Vec::new();
            // Read again: the runs may have changed while this waited for the write lock.
            for (next, told) in changed(&tx)? {
                runs::save_run(&tx, text(&next, "runId"), &next)?;
                let sid = text(&next, "sessionId");
                if !told.is_empty() && repo::get_session(&tx, sid)?.is_some() {
                    messages.push(store::add_message(&tx, sid, ("system", "写回"), "SYSTEM_EVENT", &told)?);
                }
            }
            tx.commit()?;
            Ok(messages)
        })
        .await
        .map_err(|e| e.message)?;
    Ok(Settled { fates, messages })
}

const NOT_KNOWN: &str = "上次写回的记录读不出来了，没法确认写到了哪一步。请自己看一眼文件夹里的内容";

/// What a write-back that stopped in the middle came to. `given_up`: its run was cancelled or ended.
fn after(record: Value, fate: Option<&Fate>, given_up: bool) -> Value {
    still(&Theirs::of(&record), EARLIER, came_to(record, fate, given_up))
}

/// [`after`], but for what an earlier try left to the user.
fn came_to(record: Value, fate: Option<&Fate>, given_up: bool) -> Value {
    let id = text(&record, "id").to_string();
    match fate {
        // Interrupted between the record and the journal, or every file was there already.
        None if record["state"] == "writing" && given_up => failed("上次还没开始写就中断了，这一轮已经结束。"),
        None if record["state"] == "writing" => failed(format!("上次还没开始写就中断了。{AGAIN}")),
        None => record,
        Some(Fate::Forward(theirs)) => {
            let mut record = record;
            tell(&mut record, theirs);
            let record = written(record, true);
            if given_up { over(record) } else { record }
        }
        Some(Fate::Back(theirs)) => {
            let (put_back, more) = (theirs.taken_back(), theirs.words("写回"));
            let mut back = waiting(
                "restored",
                if given_up {
                    format!("这一轮不再继续了，写回停在了半路：{put_back}，没有写回。{more}")
                } else {
                    format!("上次写回被中断，{put_back}，没有写回。{more}{AGAIN}")
                },
            );
            theirs.list(&mut back);
            back
        }
        Some(Fate::Stuck(left)) if given_up => given_up_halfway(record, left, true),
        Some(Fate::Broken(left)) if given_up => given_up_halfway(record, left, false),
        Some(Fate::Stuck(left)) => onto(record, unfinished_stuck(&id, left)),
        Some(Fate::Broken(left)) => onto(record, unfinished_half(&id, left)),
        Some(Fate::Away(left)) => onto(record, unfinished_away(&id, left, if given_up { TAKE_BACK } else { "把没做完的接着理好" })),
        Some(Fate::Unreadable) => {
            let mut record = onto(record, unfinished_half(&id, &[]));
            record["message"] =
                json!(if given_up { format!("{NOT_KNOWN}。") } else { format!("{NOT_KNOWN}；确认没问题就结束这一轮。") });
            record
        }
    }
}

/// `held`: as far as is known, other programs keep these files from being put back.
fn given_up_halfway(record: Value, left: &[String], held: bool) -> Value {
    let id = text(&record, "id").to_string();
    let which = match (left.is_empty(), held) {
        (true, _) => "有的文件可能已经写进去了。".to_string(),
        (false, true) => format!("{}{FREE}", not_back(left)),
        (false, false) => half(left),
    };
    let mut record = onto(record, unfinished_stuck(&id, left));
    record["message"] =
        json!(format!("这一轮已经取消，写回停在了半路。{which}下次派工、刷新文件夹、写回、撤销或重启程序时，会先{TAKE_BACK}。"));
    record
}

/// A result that is in the folder of a run which is over: said, with the way back.
fn over(mut record: Value) -> Value {
    let done = text(&record, "done").to_string();
    record["message"] =
        json!(format!("这一轮已经取消或结束，但在那之前成果已经写进你的文件夹。{done}不想要的话，可以在这里撤销这次写回。"));
    record
}

/// What `record`, the end of a write-back that ran while its run was cancelled, says to the user. The
/// recovery list no longer shows such a run, so nothing may point there.
pub fn cancelled(record: Value) -> Value {
    match text(&record, "state") {
        "written" => over(record),
        "unfinished" => {
            let left: Vec<String> = serde_json::from_value(record["notRestored"].clone()).unwrap_or_default();
            still(&Theirs::of(&record), EARLIER, given_up_halfway(record, &left, true))
        }
        "stopped" => record,
        // Where the user came first in the middle of it, that is still to be told.
        _ => still(&Theirs::of(&record), "写回", waiting("stopped", "本轮已取消，没有写回，你的文件夹保持原样。".into())),
    }
}

/// Before anything else looks at the runs: ends what the last kernel left in the middle. The copies are
/// brought forward later (`recovery_ops::reconcile`).
pub async fn recover_all(data_dir: &Path, db: &Db) -> Result<(), String> {
    let rows = db.call(|conn| Ok(registry::list(conn)?)).await.map_err(|e| e.message)?;
    for project in rows {
        let Ok(place) = Place::new(data_dir, &project) else { continue };
        // Another process on this data folder is at work on it: what is open there is its own.
        let turn = match lock::project(data_dir, &project.id) {
            Ok(Some(turn)) => turn,
            Ok(None) => continue,
            Err(error) => {
                logging::error("LOCAL", "没法占住内部副本", json!({ "project": project.id, "error": error.to_string() }));
                continue;
            }
        };
        // One project that cannot be looked at keeps none of the others from it.
        if let Err(error) = settle(&place, db, By::Start).await {
            logging::error("LOCAL", "重启后没能处理没做完的写回", json!({ "project": project.id, "error": error }));
        }
        drop(turn);
    }
    Ok(())
}

/// Before the copy takes in what the folder has: half a write-back must not pass for the user's own
/// edit. Only for the holder of the project's lock; the error is for the user.
pub(super) async fn before_sync(state: &Shared, project: &LocalProject) -> Result<(), String> {
    let Ok(place) = Place::new(&state.data_dir, project) else { return Ok(()) };
    let fates = settle(&place, &state.db, By::Sync).await?.told(state);
    stuck(&fates).map_or(Ok(()), Err)
}

/// What a run may be ended with: the lock to keep until that is stored, and its `writeBack` then.
pub struct PutAway {
    _turn: Option<Turn>,
    pub record: Value,
}

/// Ends the write-back of a run that the user ends now: what it has half written is taken back first.
/// Refused while that is not done, because a later start would find it open. `None`: it has none.
pub async fn before_end(state: &Shared, run: &Value) -> Result<Option<PutAway>, String> {
    let (record, run_id) = (&run["writeBack"], text(run, "runId"));
    let id = text(record, "id");
    if id.is_empty() {
        return Ok(None);
    }
    let said = |record: Value, turn: Option<Turn>| Ok(Some(PutAway { _turn: turn, record }));
    let half = ["writing", "unfinished"].contains(&text(record, "state"));
    let Some((project, turn)) = work::lock_for(state, Path::new(text(run, "workspace"))).await? else {
        // The copy was deleted, and nothing of it is left to put away.
        return Ok(None);
    };
    let Ok(place) = Place::new(&state.data_dir, &project) else { return Ok(None) };
    let fates = settle(&place, &state.db, By::Ending(run_id)).await?.told(state);
    let fate = fates.get(id).cloned().or_else(|| if half { place.filed(id) } else { None });
    if let Some(Fate::Away(left)) = &fate {
        // Waiting for a folder that may never come back would keep the run for ever.
        let away = onto(record.clone(), unfinished_away(id, left, TAKE_BACK));
        return said(still(&Theirs::of(record), EARLIER, away), Some(turn));
    }
    if let Some(Fate::Stuck(_) | Fate::Broken(_)) = &fate {
        let why = stuck(&fates).unwrap_or_default();
        return Err(format!("现在还不能结束这一轮：{why}收拾完之前结束，文件夹里会留下写到一半的内容。"));
    }
    if half {
        return said(after(record.clone(), fate.as_ref(), true), Some(turn));
    }
    match text(record, "state") {
        "written" => said(over(record.clone()), Some(turn)),
        // Says where the user finds what was set aside for them.
        "restored" => Ok(None),
        _ => {
            let stopped = waiting("stopped", "这一轮已经结束，没有写回，你的文件夹保持原样。".into());
            said(still(&Theirs::of(record), "写回", stopped), Some(turn))
        }
    }
}

/// Before the internal copy is deleted: with it go the old contents of whatever is half written. `asked`:
/// the user was told and deletes anyway.
pub(super) async fn before_deletion(state: &Shared, project: &LocalProject, asked: bool) -> ApiResult<()> {
    let Ok(place) = Place::new(&state.data_dir, project) else { return Ok(()) };
    let fates = settle(&place, &state.db, By::Deletion).await.map_err(ApiError::internal)?.told(state);
    let why = stuck(&fates);
    if let Some(why) = why.as_ref().filter(|_| fates.values().any(|fate| matches!(fate, Fate::Stuck(_) | Fate::Broken(_)))) {
        return Err(ApiError::conflict(format!("{why}现在删除这个项目，这些文件原来的内容就找不回来了"), Some("LOCAL_PROJECT_IN_USE")));
    }
    if !asked && (why.is_some() || fates.values().any(|fate| *fate == Fate::Unreadable)) {
        let message = format!(
            "上一次写回或撤销停在了半路，现在没法收拾。被换下来的原来的文件还在“{}”里，请先看一眼，需要的拷出来。确定不要了，请再确认一次",
            place.journal().display()
        );
        return Err(ApiError::conflict(message, Some("LOCAL_PROJECT_UNMERGED")));
    }
    Ok(())
}
