//! Takes one write-back out of the user's folder again (design 4.5), from the record kept under
//! `history/`: the same journal and the same comparison as a write-back. A file the user changed since is
//! left alone and named. The internal copy gets a commit of its own on top; its `main` never goes back.

use serde_json::{Value, json};

use super::drift::Now;
use super::journal::{JournalOp, OpKind};
use super::mirror::out::{self, Back};
use super::publish::{AWAY, Fate, Held, Place, Theirs, UNDO, also, blocking, every, half, names, new_id, store, text, writer};
use super::receipt::put_back_words;
use super::settle::{self, By};
use super::writeback::{Conflict, Outcome, RefusalReason, Request, WritebackError, undo_request};
use super::{drift, journal, work};
use crate::server::Shared;
use crate::{logging, util};

/// The files of `request` that are not as the write-back left them; those it finds as they were before
/// the write-back already need nothing and are dropped silently. The error names files that cannot be read
/// now: nobody may say of them that the user changed them.
fn split(request: &mut Request) -> Result<Vec<String>, Vec<String>> {
    let root = request.root.clone();
    let (mut kept, mut unread) = (Vec::new(), Vec::new());
    request.changes.retain(|c| {
        let now = drift::look(&root, &c.path);
        if matches!(&now, Now::Is(blob) if *blob == c.old_hash) {
            return true;
        }
        match now {
            Now::Is(blob) if blob == c.new_hash => {}
            Now::Unreadable => unread.push(c.path.clone()),
            Now::Is(_) | Now::NoFile => kept.push(c.path.clone()),
        }
        false
    });
    if unread.is_empty() { Ok(kept) } else { Err(unread) }
}

const AS_IT_IS: &str = "没有撤销，你的文件夹保持原样。";

enum Took {
    Back(Vec<String>, Theirs),
    Not(String),
}

/// That nothing came of an undo, and what the user did to its files meanwhile.
fn not_undone(theirs: &Theirs) -> String {
    if theirs.nothing_done() {
        AS_IT_IS.into()
    } else if theirs.is_empty() {
        format!("没有撤销。已经换回去的又都恢复了：{}。", every(&theirs.back))
    } else {
        format!("没有撤销。除了下面点名的文件，已经换回去的又都恢复了。{}", theirs.words("撤销"))
    }
}

fn held(files: &[String]) -> String {
    format!("“{}”现在读不了，或者正被其他程序打开，", every(files))
}

/// After the names of files that are [`held`].
const FREED: &str = "请关掉用着它的程序；没有读写权限的，请先加上权限。然后";

/// Blocking: puts the old contents back. `Took::Back` names the files left as the user has them.
fn put_back(place: &Place, record_id: &str, id: &str) -> Took {
    let mut request = match undo_request(&place.history(record_id), id) {
        Ok(request) => request,
        Err(error) => {
            logging::error(
                "LOCAL",
                "撤销记录读不出来",
                json!({ "project": place.project.id, "id": record_id, "error": format!("{error:?}") }),
            );
            return Took::Not(format!("撤销要用的记录读不出来了，{AS_IT_IS}"));
        }
    };
    let mut kept = match split(&mut request) {
        Ok(kept) => kept,
        Err(unread) => return Took::Not(format!("{}{AS_IT_IS}{FREED}再撤销一次。", held(&unread))),
    };
    let mut theirs = Theirs::default();
    let held_by = |files: Vec<String>| place.held(id, files);
    // A file changed between the look above and the writer's own is left alone as well.
    for _ in 0..3 {
        if request.changes.is_empty() {
            return Took::Back(kept, theirs);
        }
        let changed: Vec<Conflict> = match writer(&place.project.root_path).apply(&place.journal(), &request) {
            Ok(Outcome::Applied(_)) => {
                theirs.add(place.theirs(id));
                return Took::Back(kept, theirs);
            }
            Ok(Outcome::Conflicts(found)) => found,
            Ok(Outcome::Busy { busy, not_restored }) if not_restored.is_empty() => {
                theirs.add(place.theirs(id));
                return Took::Not(format!("{}{}{FREED}再撤销一次。", held(&busy), not_undone(&theirs)));
            }
            Ok(Outcome::Refused(found)) if found.iter().any(|r| r.reason == RefusalReason::Elsewhere) => {
                return Took::Not(format!("{AWAY}。{}", not_undone(&theirs)));
            }
            Ok(Outcome::Refused(found)) => {
                logging::warn(
                    "LOCAL",
                    "撤销被拒绝",
                    json!({ "refusals": found.iter().take(20).map(|r| format!("{r:?}")).collect::<Vec<_>>() }),
                );
                return Took::Not(format!("撤销前的核对没有通过，{}", not_undone(&theirs)));
            }
            Ok(Outcome::Busy { not_restored, .. }) => {
                return Took::Not(format!("{}{}", halfway(&held_by(not_restored)), theirs.words("撤销")));
            }
            Err(error) => {
                logging::error("LOCAL", "撤销出错", json!({ "project": place.project.id, "id": id, "error": format!("{error:?}") }));
                let dir = place.journal().join(id);
                let journal = journal::read(&dir).ok();
                let open = journal.as_ref().map_or(dir.exists(), |j| j.is_open());
                theirs.add(place.theirs(id));
                return Took::Not(match error {
                    WritebackError::Io { error, .. } if !open => {
                        format!("磁盘报错：{error}。{}请再撤销一次。", not_undone(&theirs))
                    }
                    WritebackError::Unfinished { not_restored, .. } => {
                        format!("{}{}", halfway(&held_by(not_restored)), theirs.words("撤销"))
                    }
                    _ => format!("{}{}", halfway(&place.half_done(id)), theirs.words("撤销")),
                });
            }
        };
        theirs.add(place.theirs(id));
        // Rolled back whole: out of the way before the next try uses the same id.
        if place.journal().join(id).exists() && place.file(id).is_err() {
            return Took::Not(format!("{}{}", halfway(&Held::default()), theirs.words("撤销")));
        }
        for conflict in changed {
            request.changes.retain(|c| c.path != conflict.path);
            kept.push(conflict.path);
        }
        if place.history(id).exists() {
            break;
        }
    }
    let editing = names(kept.iter().map(String::as_str));
    Took::Not(format!("你正在改这些文件：{editing}，{}请停下来以后再撤销一次。", not_undone(&theirs)))
}

const UNREADABLE: &str = "上次撤销的记录读不出来了，没法确认撤到了哪一步。请看一眼文件夹里的内容，需要的话再撤销一次。";
const HALF: &str = "撤销中途出了问题，没有做完，过程都记下来了。";

fn halfway(left: &Held) -> String {
    format!("{HALF}{}请再撤销一次，程序会先把没做完的接着理好；下次派工、刷新文件夹或重启程序时也会。", left.half_words())
}

fn done(id: &str, kept: &[String], restored: usize, later: bool, theirs: &Theirs) -> Value {
    let what = if restored == 0 {
        "没有文件需要恢复。".to_string()
    } else {
        format!("已撤销这次写回，{restored} 个文件恢复成写回之前的内容。")
    };
    let left = if kept.is_empty() {
        String::new()
    } else {
        format!("这些文件你后来又改过，没有动：{}。", names(kept.iter().map(String::as_str)))
    };
    let start = if later { "上次撤销被中断，现在已经接着做完。" } else { "" };
    let more = [theirs.words("撤销"), put_back_words(&theirs.back, "上次撤销")].concat();
    let mut undo =
        json!({ "id": id, "state": "undone", "at": util::now_ms(), "kept": kept, "message": format!("{start}{what}{left}{more}") });
    if !theirs.rescued.is_empty() {
        undo["rescued"] = json!(theirs.rescued.iter().map(|(_, at)| at.to_string_lossy()).collect::<Vec<_>>());
    }
    undo
}

/// What to commit in the copy: the files an undo really put back.
fn backs(place: &Place, record_id: &str, undo_id: &str) -> Vec<Back> {
    let Some(undone) = place.carried_out(undo_id) else { return Vec::new() };
    let Some(record) = place.carried_out(record_id) else { return Vec::new() };
    let was = |path: &str| -> Option<&JournalOp> { record.ops.iter().find(|op| op.path == path) };
    undone
        .ops
        .iter()
        .filter_map(|op| {
            let before = was(&op.path)?;
            let old = match (before.kind, &before.old_hash, before.old_mode) {
                (OpKind::Add, _, _) => None,
                // The bytes of the undo's own journal: what it wrote. A change of the mode alone has none.
                (_, Some(blob), Some(mode)) => Some((mode, blob.clone(), op.post.as_ref().map(|b| place.history(undo_id).join(b)))),
                _ => return None,
            };
            Some(Back { rel: op.path.clone(), old })
        })
        .collect()
}

/// The files of a write-back that are not as before it, after an undo that was carried through later.
fn left_alone(place: &Place, record_id: &str, undo_id: &str) -> Vec<String> {
    let root = &place.project.root_path;
    let ops = place.carried_out(record_id).map(|record| record.ops).unwrap_or_default();
    let undone = place.carried_out(undo_id).map(|undo| undo.ops).unwrap_or_default();
    let changed = |op: &&JournalOp| match drift::look(root, &op.path) {
        Now::Is(blob) => blob != op.old_hash,
        Now::NoFile => true,
        // The undo says which files it put back.
        Now::Unreadable => !undone.iter().any(|u| u.path == op.path),
    };
    ops.iter().filter(changed).map(|op| op.path.clone()).collect()
}

/// The commit in the copy. When it fails, the next sync brings the same content in from the folder.
async fn record_in_copy(place: &Place, record_id: &str, undo_id: &str) {
    let files = backs(place, record_id, undo_id);
    if files.is_empty() {
        return;
    }
    let taken = match place.area() {
        Ok(area) => out::take_back(&area, &files).await.map_err(|e| e.to_string()),
        Err(why) => Err(why),
    };
    if let Err(error) = taken {
        logging::warn("LOCAL", "撤销没有记进内部副本，下次同步时会补上", json!({ "project": place.project.id, "error": error }));
    }
}

/// The project whose folder `run` was written into.
async fn hold_for(state: &Shared, run: &Value) -> Result<work::Hold, String> {
    let hold = work::hold(state, text(run, "workspaceKey")).await?.filter(|hold| hold.is_of(run));
    hold.ok_or_else(|| format!("{AWAY}；或者它已经不是本地文件夹项目了。{AS_IT_IS}"))
}

/// Undoes the write-back of `run`, by the user's own click only (`run_routes`). Returns what is stored
/// on the run as `writeBack`, or why nothing was undone.
pub async fn undo(state: &Shared, run: &Value) -> Result<Value, String> {
    let hold = hold_for(state, run).await?;
    // A run at work, or one that waits for the user, needs the copy where it is.
    hold.free(state, "撤销").await?;
    let place = Place::new(&state.data_dir, hold.project())?;
    let fates = settle::settle(&place, &state.db, By::Run(text(run, "runId"))).await?.told(state);
    if let Some(why) = settle::stuck(&fates) {
        return Err(why);
    }
    let mut record = run["writeBack"].clone();
    let (record_id, run_id) = (text(&record, "id").to_string(), text(run, "runId").to_string());
    if place.carried_out(&record_id).is_none() {
        return Err("这次写回的撤销记录已经过期（只保留最近 20 次、30 天内的），没法自动撤销。".into());
    }
    let earlier = text(&record["undo"], "id").to_string();
    if place.carried_out(&earlier).is_some() {
        // The last try stopped in the middle and has just been carried through.
        let (restored, kept) = (backs(&place, &record_id, &earlier).len(), left_alone(&place, &record_id, &earlier));
        record_in_copy(&place, &record_id, &earlier).await;
        record["undo"] = done(&earlier, &kept, restored, true, &place.theirs(&earlier));
        store(&state.db, &run_id, &record).await?;
        return Ok(record);
    }
    // The last try stopped in the middle and gave way to the user: told together with this one.
    let mut before = place.theirs(&earlier);
    let said = |why: String| {
        if before.nothing_done() {
            return why;
        }
        let why = why.replacen(AS_IT_IS, "没有撤销。", 1);
        let told = [before.words("撤销"), put_back_words(&before.back, "上次撤销")].concat();
        format!("上次撤销停在半路，已经收拾好了。{told}{why}")
    };
    let p = place.clone();
    if !blocking(move || p.folder_there()).await? {
        return Err(said(format!("{AWAY}。{AS_IT_IS}")));
    }
    let id = new_id(UNDO);
    // With the new id nothing leads to the last try any more.
    also(&mut record, &before);
    record["undo"] = json!({ "id": id, "state": "writing", "at": util::now_ms() });
    store(&state.db, &run_id, &record).await.map_err(|why| format!("没法先记下这次撤销：{why}。{AS_IT_IS}"))?;
    let (p, of, at) = (place.clone(), record_id.clone(), id.clone());
    let (kept, mut theirs) = match blocking(move || put_back(&p, &of, &at)).await? {
        Took::Back(kept, theirs) => (kept, theirs),
        Took::Not(why) => {
            // An open journal keeps its id on the run: the next try, or a restart, ends it. One that is over
            // is filed, for what it set aside.
            if journal::read(&place.journal().join(&id)).is_ok_and(|journal| !journal.is_open())
                && let Err(error) = place.file(&id)
            {
                logging::warn("LOCAL", "撤销记录没有归档", json!({ "project": place.project.id, "id": id, "error": error }));
            }
            if !place.journal().join(&id).exists() {
                record["undo"] = Value::Null;
                also(&mut record, &place.theirs(&id));
                let _ = store(&state.db, &run_id, &record).await;
            }
            return Err(said(why));
        }
    };
    if place.journal().join(&id).exists()
        && let Err(error) = place.file(&id)
    {
        logging::warn("LOCAL", "撤销记录没有归档", json!({ "project": place.project.id, "id": id, "error": error }));
    }
    let restored = backs(&place, &record_id, &id).len();
    if restored == 0 && !kept.is_empty() {
        record["undo"] = Value::Null;
        also(&mut record, &theirs);
        let _ = store(&state.db, &run_id, &record).await;
        let all = names(kept.iter().map(String::as_str));
        return Err(said(format!("这次写回的文件你后来都改过：{all}。{}", not_undone(&theirs))));
    }
    record_in_copy(&place, &record_id, &id).await;
    // What the last try did is told too, but for the files that this one wrote.
    before.written_over(&theirs);
    theirs.add(before);
    record["undo"] = done(&id, &kept, restored, false, &theirs);
    store(&state.db, &run_id, &record).await?;
    logging::info(
        "LOCAL",
        "已撤销写回",
        json!({ "project": place.project.id, "run": run_id, "id": id, "files": restored, "kept": kept.len() }),
    );
    Ok(record)
}

/// Says in the session what an undo came to, and shows the run as it is now.
pub async fn tell(state: &Shared, run: &Value, record: &Value) {
    let (sid, message) = (text(run, "sessionId").to_string(), text(&record["undo"], "message").to_string());
    let told = state.db.call(move |conn| crate::orchestrator::store::add_message(conn, &sid, ("system", "写回"), "SYSTEM_EVENT", &message));
    if let Ok(message) = told.await {
        crate::orchestrator::managed::emit(state, "MESSAGE_ADDED", "message", message);
    }
}

/// After a restart that carried an undo through: the commit in the copy, and what to tell.
pub async fn record_after_restart(state: &Shared, run: &Value) -> Result<(), String> {
    let hold = hold_for(state, run).await?;
    let place = Place::new(&state.data_dir, hold.project())?;
    let mut record = run["writeBack"].clone();
    let (of, id) = (text(&record, "id").to_string(), text(&record["undo"], "id").to_string());
    // A run of today works from where the copy is now; the next sync brings the same content in.
    if hold.free(state, "撤销").await.is_ok() {
        record_in_copy(&place, &of, &id).await;
    }
    if let Some(undo) = record["undo"].as_object_mut() {
        undo.remove("copyBehind");
    }
    store(&state.db, text(run, "runId"), &record).await?;
    tell(state, run, &record).await;
    Ok(())
}

/// What became of an undo that stopped in the middle. At a `start` the copy follows once everything is
/// up; at any other time the sync that comes next brings the same content in. With what to say of it.
pub(super) fn after(place: &Place, record_id: &str, undo: &Value, fate: Option<&Fate>, start: bool) -> (Value, String) {
    let id = text(undo, "id");
    let open = |message: String| json!({ "id": id, "state": "writing", "message": message });
    let now = match fate {
        Some(Fate::Forward(theirs)) => {
            let mut now = done(id, &left_alone(place, record_id, id), backs(place, record_id, id).len(), true, theirs);
            if start {
                // For `recovery_ops::reconcile`.
                now["copyBehind"] = json!(true);
            }
            now
        }
        Some(Fate::Stuck(left) | Fate::Broken(left)) => open(halfway(left)),
        Some(Fate::Away(left)) => {
            open(format!("上次撤销停在了半路。{AWAY}，程序没有动任何文件。{}文件夹回到原来的位置以后，程序会先接着做完。", half(left)))
        }
        Some(Fate::Unreadable) => open(UNREADABLE.into()),
        // Nothing of it is in the folder: it can be asked for again.
        Some(Fate::Back(theirs)) => {
            return (Value::Null, format!("上次撤销被中断，{}需要的话请再撤销一次。", not_undone(theirs)));
        }
        None => Value::Null,
    };
    let told = text(&now, "message").to_string();
    (now, told)
}
