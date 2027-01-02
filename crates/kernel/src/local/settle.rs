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

use super::held::WHY;
use super::over::{self, ENDED, SET_ASIDE, unknown_write, unsure_write};
use super::publish::{
    AGAIN, AWAY, EARLIER, Fate, Held, Place, TAKE_BACK, Theirs, also, blocking, failed, files_of, half, names, onto, paused_half,
    settle_journals_with, still, tell, text, unfinished_half, unfinished_stuck, waiting, written,
};
use super::recognize::{Meant, Stranger, recognize};
use super::registry::{self, LocalProject};
use super::stranger::{unfinished_away, unfinished_stranger};
use super::work::{self, Turn};
use super::{lock, lost, undo};
use crate::error::{ApiError, ApiResult};
use crate::orchestrator::still_allowed::{self, JournalPolicy};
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

/// Journals left untouched because grants were revoked or unreadable: writeBack id -> (reason, unreadable).
type PausedMap = HashMap<String, (String, bool)>;

#[derive(Default)]
pub(super) struct Settled {
    fates: HashMap<String, Fate>,
    paused: PausedMap,
    messages: Vec<Value>,
}

impl Settled {
    /// Deterministic truthful message if any open journal of this project was left paused.
    pub(super) fn paused_reason(&self) -> Option<String> {
        let mut ids: Vec<&String> = self.paused.keys().collect();
        ids.sort_unstable();
        ids.first().map(|id| {
            let (why, unreadable) = &self.paused[*id];
            paused_half(why, *unreadable)
        })
    }

    /// The same for the write-back `id` alone.
    pub(super) fn paused(&self, id: &str) -> Option<String> {
        self.paused.get(id).map(|(why, unreadable)| paused_half(why, *unreadable))
    }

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
    let mut all: Vec<(&String, &Fate)> = fates.iter().collect();
    all.sort_unstable_by_key(|(id, _)| *id);
    let mut away: Vec<String> =
        all.iter().filter_map(|(_, fate)| if let Fate::Away(files) = fate { Some(files) } else { None }).flatten().cloned().collect();
    let stranger = all.iter().find_map(|(_, fate)| if let Fate::Stranger(why, _) = fate { Some(*why) } else { None });
    let what = if let Some(why) = stranger {
        let files = all.iter().filter_map(|(_, fate)| if let Fate::Stranger(_, files) = fate { Some(files) } else { None });
        let mut files: Vec<String> = files.flatten().cloned().collect();
        files.sort_unstable();
        format!("{}，程序没有动这里的任何文件。{}{}，然后再试一次。", why.words(), half(&files), why.way_out())
    } else if all.iter().any(|(_, fate)| matches!(fate, Fate::Away(_))) {
        away.sort_unstable();
        format!("{AWAY}，程序没有动任何文件。{}请先把文件夹放回原来的位置。", half(&away))
    } else {
        let (mut words, mut again) = (String::new(), "请再试一次。");
        for (_, fate) in all {
            match fate {
                Fate::Broken(held) => words.push_str(&held.half_words()),
                Fate::Stuck(held) => words.push_str(&held.words()),
                _ => continue,
            }
            if matches!(fate, Fate::Stuck(_)) || matches!(fate, Fate::Broken(held) if !held.gone.is_empty()) {
                again = "然后再试一次。";
            }
        }
        if !fates.values().any(|fate| matches!(fate, Fate::Broken(_) | Fate::Stuck(_))) {
            return Some(over::unsure(fates).to_string()).filter(|why| !why.is_empty());
        }
        format!("{words}{again}")
    };
    Some(format!("上一次写回或撤销停在半路，还没收拾完。{what}{}", over::unsure(fates)))
}

fn is_of(run: &Value, mirror: &Path) -> bool {
    run["targetKind"] == work::LOCAL_FOLDER && registry::normalize(Path::new(text(run, "workspace"))) == mirror
}

/// Ends every open journal of the project. Only for the holder of its lock.
pub(super) async fn settle(place: &Place, db: &Db, by: By<'_>) -> Result<Settled, String> {
    let mirror = registry::normalize(&place.project.mirror_path);
    let ending = if let By::Ending(id) = by { Some(id.to_string()) } else { None };
    let nothing_more = by == By::Deletion;
    let (of, at) = (mirror.clone(), place.clone());
    let (wanted, mut paused, told, undoing): (HashSet<String>, PausedMap, HashSet<String>, bool) = db
        .call(move |conn| {
            let runs = repo::list_managed_runs(conn, None)?;
            let runs: Vec<&Value> = runs.iter().filter(|run| is_of(run, &of)).collect();
            // Only stored once the end of its journal was sure.
            let written = runs.iter().map(|run| &run["writeBack"]).filter(|record| record["state"] == "written");
            let undone = runs.iter().map(|run| &run["writeBack"]["undo"]).filter(|undo| undo["state"] == "undone");
            let told: HashSet<String> = written.chain(undone).map(|record| text(record, "id").to_string()).collect();
            let undoing = runs.iter().any(|run| run["writeBack"]["undo"]["state"] == "writing");
            let mut wanted = HashSet::new();
            let mut paused = HashMap::new();
            for run in runs {
                let wb = &run["writeBack"];
                let id = text(wb, "id").to_string();
                if nothing_more || run["cancelled"] == true || Some(text(run, "runId")) == ending.as_deref() {
                    continue;
                }
                if ["writing", "unfinished"].contains(&text(wb, "state")) && !id.is_empty() && !told.contains(&id) {
                    match still_allowed::check_journal_policy(conn, run) {
                        JournalPolicy::Forward => {
                            wanted.insert(id);
                        }
                        JournalPolicy::Rollback => {}
                        JournalPolicy::Pause { why, unreadable } => {
                            let why = if at.record_of(&id).is_err() { String::new() } else { why };
                            paused.insert(id, (why, unreadable));
                        }
                    }
                } else if recovery::assert_approved(conn, run).is_ok() {
                    wanted.insert(id);
                }
            }
            Ok((wanted, paused, told, undoing))
        })
        .await
        .map_err(|e| e.message)?;
    let (p, mut wanted_now, asked): (Place, HashSet<String>, HashSet<String>) = (place.clone(), wanted, paused.keys().cloned().collect());
    let (of, told_of, not_now) = (place.clone(), told.clone(), asked.clone());
    let halfway = blocking(move || {
        of.close_what_was_told(&told_of)?;
        Ok::<_, String>(of.is_any_open(&not_now))
    });
    // With nothing to end in it the folder is not asked about: it may be on a disk that takes minutes to answer.
    let known = if halfway.await?? { recognize(db, place, Meant::Registered).await } else { Err(Stranger::Away) };
    let settled = move || {
        // Only a journal that is open stops halfway. One that is over, or was never begun, is told as what it came to:
        // nothing is written for it any more. What cannot be read may be open.
        let (hold, over): (HashSet<String>, HashSet<String>) = asked.into_iter().partition(|id| p.is_open_or_unknown(id));
        wanted_now.extend(over);
        let mut fates = settle_journals_with(known.as_ref().map_err(|why| *why), &p, &wanted_now, &hold)?;
        for (id, fate) in &mut fates {
            // It was sure before that was stored.
            if told.contains(id)
                && let Fate::Unsure { forward: true, theirs } = fate
            {
                *fate = Fate::Forward(std::mem::take(theirs));
            }
        }
        Ok::<_, String>((fates, wanted_now, hold))
    };
    let (fates, wanted, hold) = blocking(settled).await??;
    paused.retain(|id, _| hold.contains(id));
    // The journal of an undo may be gone altogether: what is said of it is looked at all the same.
    if by != By::Start && fates.is_empty() && paused.is_empty() && !undoing {
        return Ok(Settled::default());
    }
    if !fates.is_empty() {
        logging::info("LOCAL", "处理了没做完的写回", json!({ "project": place.project.id, "journals": fates.len() }));
    }
    let own = if let By::Run(id) | By::Ending(id) = by { id.to_string() } else { String::new() };
    let (start, place, found, paused_info) = (by == By::Start, place.clone(), fates.clone(), paused.clone());
    let only_lost = !start && fates.is_empty() && paused.is_empty();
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
                    let before = &place.found_at(run["writeBack"].clone());
                    // Without any journal, only what the files say of an undo is new.
                    let lost = || lost::known(&place, before, place.filed(text(&before["undo"], "id")));
                    if only_lost && !undo::is_unseen(&before["undo"]) && lost() != Some(Fate::Unreadable) {
                        continue;
                    }
                    // A journal that is filed by now has taken the places with it that were named in it.
                    let refiled = place.refiled(before.clone());
                    let mut record = refiled.clone();
                    let (told, silent) = if ["writing", "unfinished"].contains(&text(before, "state")) {
                        let id = text(before, "id");
                        if let Some((why, unreadable)) = paused_info.get(id) {
                            record = super::publish::still(
                                &Theirs::of(&refiled),
                                EARLIER,
                                onto(refiled.clone(), waiting("unfinished", paused_half(why, *unreadable))),
                            );
                            record[ENDED] = if why.is_empty() { json!("unknown") } else { Value::Null };
                            (text(&record, "message").to_string(), false)
                        } else {
                            let given_up = !wanted.contains(id);
                            let came = fate(id);
                            record = after(place.beside(refiled.clone(), came.as_ref()), came.as_ref(), given_up);
                            // At a start, `runs::recover` or the reconciliation says it, but for a run that is over.
                            let recovered = ["PREPARING", "RUNNING", "REVIEWING", "PUBLISHING"].contains(&text(&run, "phase"));
                            (text(&record, "message").to_string(), start && (!given_up || recovered))
                        }
                    } else if before["undo"]["state"] == "writing" {
                        let found = lost::known(&place, before, fate(text(&before["undo"], "id")));
                        // The reconciliation leaves out the run of a cancelled batch.
                        let later = start && run["cancelled"] != true;
                        let (undo, told) = undo::after(&place, text(before, "id"), &before["undo"], found.as_ref(), later);
                        record["undo"] = undo;
                        if let Some(Fate::Back(theirs)) = &found {
                            also(&mut record, theirs);
                        }
                        // Nothing says an undo that gave way later on, there is no record of it left, nor one that is
                        // still not done: only what is done waits for the copy.
                        (told, later && record["undo"]["state"] == "undone")
                    } else {
                        (String::new(), true)
                    };
                    let same = |a: &Value, b: &Value| a["state"] == b["state"] && a["message"] == b["message"];
                    if refiled == *before && same(&record, before) && same(&record["undo"], &before["undo"]) {
                        continue;
                    }
                    let mut next = run;
                    next["writeBack"] = place.named_at(record);
                    let told = if silent { json!("") } else { place.named_at(json!(told)) };
                    all.push((next, told.as_str().unwrap_or_default().to_string()));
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
    Ok(Settled { fates, paused, messages })
}

impl Place {
    /// `record` with what [`after`] cannot find out by itself: nothing but the disk tells it once the journal cannot be
    /// read.
    fn beside(&self, mut record: Value, fate: Option<&Fate>) -> Value {
        if let Some(Fate::Unreadable) = fate {
            record[SET_ASIDE] = json!(self.set_aside(&files_of(&record)));
        }
        record
    }
}

/// What a write-back that stopped in the middle came to. `given_up`: its run was cancelled or ended.
pub(super) fn after(record: Value, fate: Option<&Fate>, given_up: bool) -> Value {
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
        Some(Fate::Away(left)) => onto(record, unfinished_away(&id, left, given_up)),
        Some(Fate::Stranger(why, left)) => onto(record, unfinished_stranger(*why, &id, left, given_up)),
        Some(Fate::Unsure { forward, theirs }) => onto(record, unsure_write(&id, *forward, theirs, given_up)),
        Some(Fate::Unreadable) => {
            let aside: Vec<String> = serde_json::from_value(record[SET_ASIDE].clone()).unwrap_or_default();
            let unknown = unknown_write(&files_of(&record), &aside, given_up);
            onto(record, unknown)
        }
    }
}

/// `held`: as far as is known, other programs keep these files from being put back.
fn given_up_halfway(record: Value, left: &Held, held: bool) -> Value {
    let id = text(&record, "id").to_string();
    let which = if left.files.is_empty() && left.seen.is_empty() && !left.rest {
        let error = left.error.as_deref().unwrap_or_default();
        format!("有的文件可能已经写进去了。{error}{}{}", left.copies(|_| true), left.place(""))
    } else if held {
        left.words()
    } else {
        left.half_words()
    };
    let mut record = onto(record, if held { unfinished_stuck(&id, left) } else { unfinished_half(&id, left) });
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
            if let Some(record) = over::given_up(&record) {
                return record;
            }
            let left = Held::of(&record);
            if let Some(why) = Stranger::of_key(text(&record, WHY)) {
                let id = text(&record, "id").to_string();
                let mut away = onto(record.clone(), unfinished_stranger(why, &id, &left.files, true));
                away["message"] = json!(format!("这一轮已经取消。{}", text(&away, "message")));
                return still(&Theirs::of(&record), EARLIER, away);
            }
            let held = match text(&record, WHY) {
                "half" => false,
                "stuck" => true,
                _ => left.error.is_none(),
            };
            still(&Theirs::of(&record), EARLIER, given_up_halfway(record, &left, held))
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
        // Recover any unfinished `purge.json` first (before write-back journals and orchestrator recovery).
        if let Err(error) = super::purge::recover::recover_if_unfinished(data_dir, db, &project).await {
            logging::error("LOCAL", "重启后没能收拾没做完的清理", json!({ "project": project.id, "error": error }));
        }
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
    let settled = settle(&place, &state.db, By::Sync).await?;
    let paused_msg = settled.paused_reason();
    let fates = settled.told(state);
    stuck(&fates).map_or(Ok(()), Err)?;
    if let Some(why) = paused_msg {
        return Err(why);
    }
    lost::nothing_unknown(state, project, &fates).await
}

/// What a run may be ended with: the lock to keep until that is stored, and its `writeBack` then.
pub struct PutAway {
    _turn: Option<Turn>,
    pub record: Value,
}

/// Ends the write-back of a run that the user ends now: what it has half written is taken back first.
/// Refused while that is not done, because a later start would find it open. `None`: it has none.
pub async fn before_end(state: &Shared, run: &Value) -> Result<Option<PutAway>, String> {
    let run_id = text(run, "runId");
    let id = text(&run["writeBack"], "id");
    if id.is_empty() {
        return Ok(None);
    }
    let said = |record: Value, turn: Option<Turn>| Ok(Some(PutAway { _turn: turn, record }));
    let half = ["writing", "unfinished"].contains(&text(&run["writeBack"], "state"));
    let Some((project, turn)) = work::lock_for(state, Path::new(text(run, "workspace"))).await? else {
        // The copy was deleted, and nothing of it is left to put away.
        return Ok(None);
    };
    let Ok(place) = Place::new(&state.data_dir, &project) else { return Ok(None) };
    let fates = settle(&place, &state.db, By::Ending(run_id)).await?.told(state);
    let fate = fates.get(id).cloned().or_else(|| if half { place.filed(id) } else { None });
    let record = &place.refiled(run["writeBack"].clone());
    let away = match &fate {
        Some(Fate::Away(left)) => Some((Stranger::Away, left)),
        Some(Fate::Stranger(why, left)) => Some((*why, left)),
        _ => None,
    };
    if let Some((why, left)) = away {
        // Waiting for a folder that may never come back would keep the run for ever.
        let away = onto(record.clone(), unfinished_stranger(why, id, left, true));
        return said(still(&Theirs::of(record), EARLIER, away), Some(turn));
    }
    if let Some(Fate::Unsure { .. }) = &fate {
        return Err(format!("现在还不能结束这一轮：{}", stuck(&fates).unwrap_or_default()));
    }
    if let Some(Fate::Stuck(_) | Fate::Broken(_)) = &fate {
        let why = stuck(&fates).unwrap_or_default();
        return Err(format!("现在还不能结束这一轮：{why}收拾完之前结束，文件夹里会留下写到一半的内容。"));
    }
    if half {
        return said(after(place.beside(record.clone(), fate.as_ref()), fate.as_ref(), true), Some(turn));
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

/// Before the internal copy is actually deleted (after user confirmation): with it go the old contents of
/// whatever is half written. What cannot be put right blocks the deletion, and so does a version of the user's own that
/// was put into the copy just now: they were not told of it when they agreed. `base`: where the copy is meanwhile.
pub(super) async fn before_deletion_at(state: &Shared, project: &LocalProject, base: &Path) -> ApiResult<()> {
    let Ok(place) = Place::at(base.to_path_buf(), project) else { return Ok(()) };
    let mut fates = settle(&place, &state.db, By::Deletion).await.map_err(ApiError::internal)?.told(state);
    let mut theirs: Vec<&str> = fates.values().filter_map(Fate::theirs).flat_map(|t| &t.rescued).map(|(rel, _)| rel.as_str()).collect();
    if !theirs.is_empty() {
        theirs.sort_unstable();
        let said = format!(
            "先没有删。上一次写回或撤销停在了半路，刚才收拾的时候，你后来改过的文件要给它让位，程序把你的版本另存在了这个项目里：{}。现在删除会把它们一起删掉。请再看一遍删除前的说明，需要的先拷出来，再决定要不要删",
            names(theirs)
        );
        return Err(ApiError::conflict(said, Some("LOCAL_PROJECT_IN_USE")));
    }
    // Every file is as it is to stay, and the journal that is not sure goes with the copy.
    fates.retain(|_, fate| !matches!(fate, Fate::Unsure { .. }));
    match stuck(&fates).filter(|_| fates.values().any(|fate| matches!(fate, Fate::Stuck(_) | Fate::Broken(_)))) {
        Some(why) => {
            let said = format!("{why}现在删除这个项目，这些文件原来的内容就找不回来了");
            Err(ApiError::conflict(said, Some("LOCAL_PROJECT_IN_USE")))
        }
        None => Ok(()),
    }
}
