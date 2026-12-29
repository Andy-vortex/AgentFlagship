//! Takes one write-back out of the user's folder again (design 4.5), from the record kept under
//! `history/`: the same journal and the same comparison as a write-back. A file the user changed since is
//! left alone and named. The internal copy gets a commit of its own on top; its `main` never goes back.

use std::collections::{BTreeSet, HashSet};
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use super::drift::Now;
use super::held::{Held, denied, disk_error};
use super::journal::{Journal, JournalOp, OpKind, is_absent};
use super::mirror::MirrorError;
use super::mirror::out::{self, Back};
use super::names::twins;
use super::over::{Disk, undone_files, unknown_undo, unsure_undo};
use super::publish::{
    AWAY, COPY_BEHIND, Fate, Place, Theirs, UNDO, UNTOLD, WRITE, also, blocking, every, forward, half_undone, names, new_id, refusal_text,
    store, text, writer,
};
use super::receipt::{NOT_KEPT, put_back_words};
use super::registry::{self, LocalProject};
use super::said;
use super::settle::{self, By};
use super::writeback::{
    Conflict, ConflictReason, Outcome, Refusal, RefusalReason, Request, WritebackError, prune, undo_request, volume_ignores_case,
};
use super::{drift, work};
use crate::orchestrator::runs;
use crate::server::Shared;
use crate::{logging, repo, util};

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
            Now::Unreadable => {
                unread.push(c.path.clone());
                return true;
            }
            Now::Is(_) | Now::NoFile => kept.push(c.path.clone()),
        }
        false
    });
    if unread.is_empty() { Ok(kept) } else { Err(unread) }
}

const AS_IT_IS: &str = "没有撤销，你的文件夹保持原样。";

enum Took {
    /// The files left as the user has them, those that were put back, and what the user did meanwhile.
    Back(Vec<String>, usize, Theirs),
    /// Nothing of it is in the folder.
    Not(String),
    /// Its journal has still to be ended: the next try, or a restart, finds it by its id.
    Open(String),
}

/// That nothing came of an undo, and what the user did to its files meanwhile.
fn not_undone(theirs: &Theirs) -> String {
    if theirs.nothing_done() {
        AS_IT_IS.into()
    } else if theirs.is_empty() {
        format!("没有撤销。已经换回去的，又都退回到撤销之前的状态了：{}{NOT_KEPT}。", every(&theirs.back))
    } else {
        format!("没有撤销。除了下面点名的文件，已经换回去的，又都退回到撤销之前的状态了{NOT_KEPT}。{}", theirs.words("撤销"))
    }
}

/// Why nothing came of an undo (`not_undone`): these files could not be read or moved.
fn held_up(root: &Path, files: &[String], code: Option<i32>, not_undone: &str) -> String {
    let (denied, open, code) = denied(root, files, code, "处理好以后，再撤销一次。");
    let open = if open.is_empty() {
        String::new()
    } else {
        let said = said::sentence(code);
        format!("“{}”现在读不了，或者正被其他程序打开，请关掉用着它的程序，然后再撤销一次。{said}", every(&open))
    };
    format!("{not_undone}{denied}{open}")
}

/// Why the undo was refused, for each file: the backup of one that is only in use now can be read later, one that is
/// gone or damaged cannot.
fn refused(request: &Request, found: &[Refusal]) -> String {
    let mut out = String::new();
    for refusal in found.iter().take(20) {
        let source = request.changes.iter().find(|c| c.path == refusal.path).and_then(|c| c.new_source.as_ref());
        let (RefusalReason::SourceMismatch, Some(source)) = (&refusal.reason, source) else {
            let of = if refusal.path.is_empty() { String::new() } else { format!("“{}”：", refusal.path) };
            let why = refusal_text(&refusal.path, &refusal.reason).replacen("写回前", "撤销前", 1);
            out.push_str(&format!("{of}{why}。"));
            continue;
        };
        // As the system writes it.
        let at: PathBuf = source.components().collect();
        let (rel, at) = (&refusal.path, at.display());
        out.push_str(&match crate::workspace_files::try_open_regular(source) {
            Err(e) if !is_absent(&e) => {
                let said = said::aside(e.raw_os_error());
                format!("恢复“{rel}”要用的备份在“{at}”，现在读不了，多半是正被别的程序占用{said}：请关掉用着它的程序，然后再撤销一次。")
            }
            Err(_) => format!("“{rel}”写回之前的备份不在了，它本来在“{at}”。没有它，程序撤不了这次写回，请自己改回去。"),
            Ok(_) => format!("“{rel}”写回之前的备份坏了，它在“{at}”。没有它，程序撤不了这次写回，请自己改回去。"),
        });
    }
    out
}

/// Blocking: puts the old contents back.
fn put_back(place: &Place, record_id: &str, id: &str) -> Took {
    let mut request = match undo_request(&place.dir_of(record_id), id) {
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
    // Before any of them is left out: see `publish::still_to_write`.
    let root = &place.project.root_path;
    let all: Vec<(&str, bool)> = request.changes.iter().map(|c| (c.path.as_str(), c.new_hash.is_some())).collect();
    let same = twins(root, volume_ignores_case(root), &all, &BTreeSet::new());
    if !same.is_empty() {
        let pairs: Vec<String> = same.iter().map(|(a, b)| format!("“{a}”和“{b}”")).collect();
        return Took::Not(format!("{}在这个磁盘上是同一个文件，程序没法分开恢复，{AS_IT_IS}", pairs.join("、")));
    }
    let mut kept = match split(&mut request) {
        Ok(kept) => kept,
        Err(unread) => {
            // With the others that are in the way: the user is told of all at once.
            let writer = writer(root);
            let all = writer.all_in_the_way(&request, &unread);
            return Took::Not(held_up(root, &all, writer.refused(), AS_IT_IS));
        }
    };
    let mut theirs = Theirs::default();
    let held_by = |files: Vec<String>| place.held(id, files);
    // A file changed between the look above and the writer's own is left alone as well.
    for _ in 0..3 {
        if request.changes.is_empty() {
            return Took::Back(kept, 0, theirs);
        }
        // Not counted: what the user did to one of them in the meantime.
        let put_back = |theirs: &Theirs| request.changes.iter().filter(|c| !theirs.kept.contains(&c.path)).count();
        let writer = writer(root);
        let changed: Vec<Conflict> = match writer.apply(&place.journal(), &request) {
            Ok(Outcome::Applied(_)) => {
                place.put_away(id);
                let now = place.theirs(id);
                let count = put_back(&now);
                theirs.add(now);
                return Took::Back(kept, count, theirs);
            }
            Ok(Outcome::Conflicts(found)) => found,
            Ok(Outcome::Busy { busy, not_restored }) if not_restored.is_empty() => {
                // First: what is named after that is where it says.
                place.put_away(id);
                theirs.add(place.theirs(id));
                return Took::Not(held_up(root, &busy, writer.refused(), &not_undone(&theirs)));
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
                return Took::Not(format!("{}{}", not_undone(&theirs), refused(&request, &found)));
            }
            Ok(Outcome::Busy { not_restored, .. }) => {
                return Took::Open(format!("{}{}", halfway(&held_by(not_restored), true), theirs.words("撤销")));
            }
            Err(error) => {
                logging::error("LOCAL", "撤销出错", json!({ "project": place.project.id, "id": id, "error": format!("{error:?}") }));
                // The error says where it stopped, and the disk what it came to.
                match (place.after_error(id), error) {
                    (Disk::Over(Fate::Forward(now)), _) => {
                        prune(&request);
                        let count = put_back(&now);
                        theirs.add(now);
                        return Took::Back(kept, count, theirs);
                    }
                    (Disk::Over(Fate::Unsure { forward, theirs: now }), _) => {
                        return Took::Open(format!("{}{}", unsure_undo(forward, &now), theirs.without(&now).words("撤销")));
                    }
                    (Disk::Over(_), WritebackError::Unfinished { conflicts, .. }) if !conflicts.is_empty() => conflicts,
                    (Disk::Unreadable, _) => {
                        let files: Vec<String> = request.changes.iter().map(|c| c.path.clone()).collect();
                        return Took::Open(format!("{}{}", unknown_undo(&files, &place.set_aside(&files)), theirs.words("撤销")));
                    }
                    (Disk::Open | Disk::Nothing, WritebackError::Unfinished { not_restored, error, refused, .. }) => {
                        let left = Held { code: refused, ..held_by(not_restored).broken(error.as_ref()) };
                        return Took::Open(format!("{}{}", halfway(&left, error.is_none()), theirs.words("撤销")));
                    }
                    (Disk::Open, _) => {
                        return Took::Open(format!("{}{}", halfway(&place.half_done(id), false), theirs.words("撤销")));
                    }
                    (_, error) => {
                        theirs.add(place.theirs(id));
                        let why = if let WritebackError::Io { error, at, .. } = error {
                            let files: Vec<String> = request.changes.iter().map(|c| c.path.clone()).collect();
                            disk_error(root, &files, at.as_deref(), error)
                        } else {
                            HALF_BACK.into()
                        };
                        return Took::Not(format!("{why}{}请再撤销一次。", not_undone(&theirs)));
                    }
                }
            }
        };
        // Rolled back whole: out of the way before the next try uses the same id.
        place.put_away(id);
        theirs.add(place.theirs(id));
        // As with a write-back: that is for the user to change, and the undo is there to be asked for again. Without
        // these files it would be done, and they would stay as they are for good.
        let read_only: Vec<String> = changed.iter().filter(|c| c.reason == ConflictReason::ReadOnly).map(|c| c.path.clone()).collect();
        if !read_only.is_empty() {
            return Took::Not(format!("{}“{}”是只读的，请先去掉只读，然后再撤销一次。", not_undone(&theirs), every(&read_only)));
        }
        for conflict in changed {
            request.changes.retain(|c| c.path != conflict.path);
            kept.push(conflict.path);
        }
        if place.dir_of(id).exists() {
            break;
        }
    }
    let editing = names(kept.iter().map(String::as_str));
    Took::Not(format!("你正在改这些文件：{editing}，{}请停下来以后再撤销一次。", not_undone(&theirs)))
}

/// The files that the undo of `record_id` is about, whose own record cannot be read: they are those of the write-back.
fn named(place: &Place, record_id: &str) -> String {
    let files: Vec<String> = place.carried_out(record_id).into_iter().flat_map(|record| record.ops).map(|op| op.path).collect();
    undone_files(&files, &place.set_aside(&files))
}

const HALF_BACK: &str = "撤销中途出了问题。";
const HALF: &str = "撤销中途出了问题，没有做完，过程都记下来了。";

/// `held`: as far as is known, other programs or missing rights keep these files from being put back.
fn halfway(left: &Held, held: bool) -> String {
    let which = if held { left.words() } else { left.half_words() };
    format!("{HALF}{which}请再撤销一次，程序会先把没做完的接着理好；下次派工、刷新文件夹或重启程序时也会。")
}

fn done(id: &str, kept: &[String], restored: usize, later: bool, theirs: &Theirs) -> Value {
    let what = if restored == 0 && kept.is_empty() && theirs.kept.is_empty() {
        "这次写回的文件现在都已经是写回之前的内容，没有文件需要恢复。".to_string()
    } else if restored == 0 {
        "没有恢复文件。".to_string()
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
                (_, Some(blob), Some(mode)) => Some((mode, blob.clone(), op.post.as_ref().map(|b| place.dir_of(undo_id).join(b)))),
                _ => return None,
            };
            Some(Back { rel: op.path.clone(), old })
        })
        .collect()
}

/// [`done`] of an undo that was carried through later. `theirs`: what the user did meanwhile.
fn done_later(place: &Place, record_id: &str, undo_id: &str, theirs: &Theirs) -> Value {
    let (Some(undo), Some(kept)) = (place.carried_out(undo_id), left_alone(place, record_id, undo_id)) else {
        // It is known that it is done, and not of which files.
        let mut undo = done(undo_id, &[], 0, true, theirs);
        undo["message"] = json!(format!(
            "上次撤销被中断，现在已经接着做完：换过的文件都恢复成写回之前的内容了。但写回或撤销的记录现在读不出来，没能核对你后来又改过哪些文件、它们有没有动。{}",
            theirs.words("撤销")
        ));
        return undo;
    };
    let restored = undo.ops.iter().filter(|op| !theirs.kept.contains(&op.path)).count();
    done(undo_id, &kept, restored, true, theirs)
}

/// The files of a write-back that are not as before it, after an undo that was carried through later. `None`:
/// nobody can tell now.
fn left_alone(place: &Place, record_id: &str, undo_id: &str) -> Option<Vec<String>> {
    let root = &place.project.root_path;
    let ops = place.carried_out(record_id)?.ops;
    let undone = place.carried_out(undo_id)?.ops;
    let changed = |op: &&JournalOp| match drift::look(root, &op.path) {
        Now::Is(blob) => blob != op.old_hash,
        Now::NoFile => true,
        // The undo says which files it put back.
        Now::Unreadable => !undone.iter().any(|u| u.path == op.path),
    };
    Some(ops.iter().filter(changed).map(|op| op.path.clone()).collect())
}

/// The commit in the copy; whether it is there now. Without it the next sync brings the same content in
/// from the folder, but a stage planned on the undone result would pass for one that may start: that has to
/// be kept on the record (`with_copy`).
async fn record_in_copy(place: &Place, record_id: &str, undo_id: &str) -> bool {
    let files = backs(place, record_id, undo_id);
    if files.is_empty() {
        return false;
    }
    let taken = match place.area() {
        Ok(area) => out::take_back(&area, &files).await.map_err(|e| e.to_string()),
        Err(why) => Err(why),
    };
    taken.unwrap_or_else(|error| {
        logging::warn("LOCAL", "撤销没有记进内部副本，下次同步时会补上", json!({ "project": place.project.id, "error": error }));
        false
    })
}

/// `undo`, which is done, with what the copy has of it.
fn with_copy(mut undo: Value, recorded: bool) -> Value {
    if !recorded {
        undo[COPY_BEHIND] = json!(true);
    }
    undo
}

fn is_of(run: &Value, project: &LocalProject) -> bool {
    run["targetKind"] == work::LOCAL_FOLDER
        && registry::normalize(Path::new(text(run, "workspace"))) == registry::normalize(&project.mirror_path)
}

async fn runs_of(state: &Shared, project: &LocalProject) -> Result<Vec<Value>, String> {
    let all = state.db.call(|conn| repo::list_managed_runs(conn, None)).await.map_err(|e| e.message)?;
    Ok(all.into_iter().filter(|run| is_of(run, project)).collect())
}

/// Whether `previous`, the result a stage was planned on, was taken back, as far as the records say; the
/// copy itself may not know it. Only for the holder of the project's lock.
pub(super) async fn took_back(state: &Shared, project: &LocalProject, previous: &str) -> Result<bool, String> {
    // An undo that stopped in the middle is carried through first.
    settle::before_sync(state, project).await?;
    let undone = |run: &Value| {
        let undo = &run["writeBack"]["undo"];
        undo[COPY_BEHIND] == true || !undo.is_null() && run["candidateSha"] == previous
    };
    Ok(runs_of(state, project).await?.iter().any(undone))
}

/// Before the copy takes in the folder: the commit of every undo it does not have yet. Only for the holder
/// of the project's lock, and while no run needs the copy where it is; the error is for the user.
pub(super) async fn catch_up(state: &Shared, project: &LocalProject) -> Result<(), String> {
    settle::before_sync(state, project).await?;
    let runs = runs_of(state, project).await?;
    let behind: Vec<String> =
        runs.iter().filter(|run| run["writeBack"]["undo"][COPY_BEHIND] == true).map(|run| text(run, "runId").to_string()).collect();
    if behind.is_empty() {
        return Ok(());
    }
    let marked = match Place::new(&state.data_dir, project)?.area() {
        Ok(area) => out::mark_back(&area).await.map_err(|e| match e {
            // The user can wait for a git that was only silent.
            MirrorError::GitSilent { ref silent, .. } => (format!("{silent}，"), e.to_string()),
            e => (String::new(), e.to_string()),
        }),
        Err(why) => Err((String::new(), why)),
    };
    if let Err((why, error)) = marked {
        logging::warn("LOCAL", "撤销还是没有记进内部副本", json!({ "project": project.id, "error": error }));
        // No restart takes away what a Git that was killed left behind.
        let lock = project.mirror_path.join(".git").join("index.lock");
        let hint = match lock.exists() {
            true => format!("一直这样的话，请确认没有 Git 程序正在用它，再删掉留下的锁文件：{}", lock.display()),
            false => "一直这样的话，请重启程序。".into(),
        };
        return Err(format!("上次撤销还没有记进程序里保存的那一份；{why}这次也没记上，没有派工。你的文件夹没有改动，请重试；{hint}"));
    }
    let stored = state.db.call(move |conn| {
        let tx = conn.transaction()?;
        for id in &behind {
            let Some(mut run) = runs::get_run(&tx, id)? else { continue };
            if let Some(undo) = run["writeBack"]["undo"].as_object_mut() {
                undo.remove(COPY_BEHIND);
                runs::save_run(&tx, id, &run)?;
            }
        }
        Ok(tx.commit()?)
    });
    stored.await.map_err(|e| e.message)
}

/// The files that hold what the write-back `record_id` wrote, but maybe by another hand: a later write-back
/// wrote the same there and still counts, or this one was taken back before without its run being told
/// (`told`: the undos that runs know of). `counts`: whether a write-back is not undone.
fn unclear(place: &Place, record_id: &str, told: &HashSet<String>, counts: impl Fn(&str) -> bool) -> Result<Vec<String>, String> {
    let all = place.all_carried_out()?;
    let Some(record) = all.iter().find(|journal| journal.id == record_id) else { return Ok(Vec::new()) };
    let later = |journal: &&Journal| journal.id != record_id && journal.created_at_ms >= record.created_at_ms;
    let wrote = |journal: &Journal, op: &JournalOp| {
        journal.ops.iter().any(|o| o.path == op.path && o.new_hash == op.new_hash && o.old_hash != o.new_hash)
    };
    let again: Vec<&Journal> = all.iter().filter(later).filter(|journal| journal.id.starts_with(WRITE) && counts(&journal.id)).collect();
    let reverses = |journal: &Journal| {
        !journal.ops.is_empty()
            && journal
                .ops
                .iter()
                .all(|o| record.ops.iter().any(|op| op.path == o.path && op.old_hash == o.new_hash && op.new_hash == o.old_hash))
    };
    let undone: Vec<&Journal> =
        all.iter().filter(later).filter(|j| j.id.starts_with(UNDO) && !told.contains(&j.id) && reverses(j)).collect();
    let doubtful = |op: &&JournalOp| {
        (again.iter().any(|journal| wrote(journal, op)) || undone.iter().any(|journal| journal.ops.iter().any(|o| o.path == op.path)))
            && matches!(drift::look(&place.project.root_path, &op.path), Now::Is(blob) if blob == op.new_hash)
    };
    Ok(record.ops.iter().filter(doubtful).map(|op| op.path.clone()).collect())
}

/// Why nobody can say that `run`'s own result is what an undo would take out.
async fn not_its_own(state: &Shared, place: &Place, run: &Value) -> Result<Option<String>, String> {
    let runs = runs_of(state, &place.project).await?;
    let told: HashSet<String> = runs.iter().map(|r| text(&r["writeBack"]["undo"], "id").to_string()).collect();
    let gone: HashSet<String> =
        runs.iter().filter(|r| r["writeBack"]["undo"]["state"] == "undone").map(|r| text(&r["writeBack"], "id").to_string()).collect();
    let (p, id) = (place.clone(), text(&run["writeBack"], "id").to_string());
    let files = blocking(move || unclear(&p, &id, &told, |id| !gone.contains(id))).await??;
    if files.is_empty() {
        return Ok(None);
    }
    let files = names(files.iter().map(String::as_str));
    Ok(Some(format!(
        "分不清这些文件现在的内容是不是这一次写回的：{files}。这次写回可能已经撤销过，或者后来又写进去过同样的内容。{AS_IT_IS}要撤销的话，请从最近的那一次写回开始；没有更近的，就请自己改回去。"
    )))
}

/// The project whose folder `run` was written into.
async fn hold_for(state: &Shared, run: &Value) -> Result<work::Hold, String> {
    let hold = work::hold(state, text(run, "workspaceKey")).await?.filter(|hold| hold.is_of(run));
    hold.ok_or_else(|| format!("{AWAY}；或者它已经不是本地文件夹项目了。{AS_IT_IS}"))
}

/// An undo that is done and could not be stored: the next click finds it by its journal.
fn not_stored(why: String) -> String {
    format!("撤销已经做完，但没能记下来：{why}。请再点一次撤销，程序会把它记上。")
}

/// Undoes the write-back of `run`, by the user's own click only (`run_routes`). Returns what is stored
/// on the run as `writeBack`, or why nothing was undone.
pub async fn undo(state: &Shared, run: &Value) -> Result<Value, String> {
    let hold = hold_for(state, run).await?;
    // A run at work, or one that waits for the user, needs the copy where it is.
    hold.free(state, "撤销").await?;
    let place = Place::new(&state.data_dir, hold.project())?;
    let fates = settle::settle(&place, &state.db, By::Run(text(run, "runId"))).await?.told(state);
    let mut record = place.refiled(run["writeBack"].clone());
    let stuck = settle::stuck(&fates);
    if record["undo"]["state"] == "writing"
        && let Some(fate @ (Fate::Stuck(_) | Fate::Broken(_) | Fate::Away(_) | Fate::Unsure { .. } | Fate::Unreadable)) =
            fates.get(text(&record["undo"], "id"))
    {
        // In place of what the click before this one came to.
        record["undo"] = after(&place, text(&record, "id"), &record["undo"], Some(fate), false).0;
        let _ = store(&state.db, text(run, "runId"), &record).await;
    }
    if let Some(why) = stuck {
        return Err(why);
    }
    let (record_id, run_id) = (text(&record, "id").to_string(), text(run, "runId").to_string());
    let earlier = text(&record["undo"], "id").to_string();
    if matches!(fates.get(&earlier), Some(Fate::Forward(_))) || place.carried_out(&earlier).is_some() {
        // The last try stopped in the middle and has just been carried through.
        let undone = done_later(&place, &record_id, &earlier, &place.theirs(&earlier));
        let recorded = record_in_copy(&place, &record_id, &earlier).await;
        record["undo"] = with_copy(undone, recorded);
        store(&state.db, &run_id, &record).await.map_err(not_stored)?;
        return Ok(record);
    }
    // One that is damaged stays so, and says nothing for ever. Any other may be read again, and carried on, later:
    // what is done now would then be done again, or the other way round.
    let damaged = |read: &std::io::Result<Option<Journal>>| matches!(read, Err(e) if e.kind() == std::io::ErrorKind::InvalidData);
    let last = place.record_of(&earlier);
    if !damaged(&last) && (last.is_err() || fates.get(&earlier) == Some(&Fate::Unreadable)) {
        return Err(format!(
            "上次撤销的记录现在读不出来，没法确认撤到了哪一步，所以这次点击没有动你的文件夹。{}请过一会儿再撤销一次。",
            named(&place, &record_id)
        ));
    }
    match place.record_of(&record_id) {
        Ok(Some(journal)) if forward(&journal) => {}
        Ok(_) => return Err("这次写回的撤销记录已经过期（只保留最近 20 次、30 天内的），没法自动撤销。".into()),
        Err(error) => {
            logging::error(
                "LOCAL",
                "撤销要用的记录读不出来",
                json!({ "project": place.project.id, "id": record_id, "error": error.to_string() }),
            );
            let pre = place.dir_of(&record_id).join("pre");
            let by_hand = if pre.is_dir() {
                format!("一直这样的话，写回之前的文件内容还在“{}”里（名字是编号），可以自己拷回来。", pre.display())
            } else {
                String::new()
            };
            return Err(format!("撤销要用的记录现在读不出来，这次点击没有动你的文件夹。请过一会儿再撤销一次。{by_hand}"));
        }
    }
    // The last try stopped in the middle and gave way to the user: told together with this one.
    let last_damaged = damaged(&last);
    let mut before = if last_damaged { Theirs::default() } else { place.theirs(&earlier) };
    let said = |why: String| {
        if last_damaged {
            return format!("上次撤销的记录坏了，没法确认它撤到了哪一步。这次点击：{why}");
        }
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
    if let Some(why) = not_its_own(state, &place, run).await.map_err(&said)? {
        return Err(said(why));
    }
    let id = new_id(UNDO);
    // With the new id nothing leads to the last try any more.
    also(&mut record, &before);
    record["undo"] = json!({ "id": id, "state": "writing", "at": util::now_ms() });
    store(&state.db, &run_id, &record).await.map_err(|why| said(format!("没法先记下这次撤销：{why}。{AS_IT_IS}")))?;
    let (p, of, at) = (place.clone(), record_id.clone(), id.clone());
    let (kept, restored, mut theirs) = match blocking(move || put_back(&p, &of, &at)).await? {
        Took::Back(kept, restored, theirs) => (kept, restored, theirs),
        Took::Not(why) => {
            place.put_away(&id);
            record["undo"] = Value::Null;
            also(&mut record, &place.theirs(&id));
            let _ = store(&state.db, &run_id, &record).await;
            return Err(said(why));
        }
        Took::Open(why) => {
            record["undo"]["message"] = json!(why);
            let _ = store(&state.db, &run_id, &record).await;
            return Err(said(why));
        }
    };
    if restored == 0 && !kept.is_empty() {
        record["undo"] = Value::Null;
        also(&mut record, &theirs);
        let _ = store(&state.db, &run_id, &record).await;
        let all = names(kept.iter().map(String::as_str));
        return Err(said(format!("这次写回的文件你后来都改过：{all}。{}", not_undone(&theirs))));
    }
    let recorded = record_in_copy(&place, &record_id, &id).await;
    // What the last try did is told too, but for the files that this one wrote.
    before.written_over(&theirs);
    theirs.add(before);
    record["undo"] = with_copy(done(&id, &kept, restored, false, &theirs), recorded);
    store(&state.db, &run_id, &record).await.map_err(not_stored)?;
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
    // A run of today works from where the copy is now: then the commit waits for the next sync.
    let recorded = hold.free(state, "撤销").await.is_ok() && record_in_copy(&place, &of, &id).await;
    let mut untold = false;
    if let Some(undo) = record["undo"].as_object_mut() {
        untold = undo.remove(UNTOLD).is_some();
        if recorded {
            undo.remove(COPY_BEHIND);
        }
    }
    store(&state.db, text(run, "runId"), &record).await?;
    if untold {
        tell(state, run, &record).await;
    }
    Ok(())
}

/// What became of an undo that stopped in the middle. At a `start` the copy follows once everything is
/// up; at any other time before the next sync. With what to say of it.
pub(super) fn after(place: &Place, record_id: &str, undo: &Value, fate: Option<&Fate>, start: bool) -> (Value, String) {
    let id = text(undo, "id");
    let open = |message: String| json!({ "id": id, "state": "writing", "message": message });
    let now = match fate {
        Some(Fate::Forward(theirs)) => {
            let mut now = with_copy(done_later(place, record_id, id, theirs), false);
            if start {
                // For `recovery_ops::reconcile`.
                now[UNTOLD] = json!(true);
            }
            now
        }
        Some(Fate::Stuck(left)) => open(halfway(left, true)),
        Some(Fate::Broken(left)) => open(halfway(left, false)),
        Some(Fate::Away(left)) => open(format!(
            "上次撤销停在了半路。{AWAY}，程序没有动任何文件。{}文件夹回到原来的位置以后，程序会先接着做完。",
            half_undone(left)
        )),
        Some(Fate::Unsure { forward, theirs }) => open(unsure_undo(*forward, theirs)),
        Some(Fate::Unreadable) => open(format!(
            "上次撤销的记录读不出来了，没法确认撤到了哪一步。{}请看一眼文件夹里的内容，需要的话再撤销一次。",
            named(place, record_id)
        )),
        // Nothing of it is in the folder: it can be asked for again.
        Some(Fate::Back(theirs)) => {
            return (Value::Null, format!("上次撤销被中断，{}需要的话请再撤销一次。", not_undone(theirs)));
        }
        None => Value::Null,
    };
    let told = text(&now, "message").to_string();
    (now, told)
}

#[cfg(test)]
#[path = "undo_tests.rs"]
mod tests;
