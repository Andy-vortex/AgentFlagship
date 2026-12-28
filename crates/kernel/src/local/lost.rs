//! An undo that stopped in the middle, and whose journal nobody can read. What it did to the files of the user is
//! told from the files themselves then, and from the record of the write-back it was to take out:
//!
//! - a file that is there with neither the content from before nor the member's is the user's: it is left alone and
//!   named;
//! - a file that is not there is never said to be the user's doing. An undo moves a file aside before it puts the
//!   old one there, and here nobody knows whether it did. The old content is put back from a copy that is compared
//!   first, never over anything, and the file is named: one that the user did delete can be deleted again;
//! - as long as that cannot be done, the undo is not over: it stays on the record, can be tried again, and says of
//!   every file what it is now and where both versions are. Nothing starts from a folder like that
//!   ([`nothing_unknown`]) until an undo is done, or the user says that the folder is to stay as it is ([`leave`]).
//!
//! Nothing of the user's folder is deleted here: what is still there under a name of the program is only named.

use std::collections::HashMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use super::drift::{self, Now};
use super::journal::{self, Journal, JournalOp, OpKind};
use super::publish::{Fate, HISTORY, Place, blocking, every, store, text};
use super::registry::LocalProject;
use super::settle::{self, By};
use super::undo::{hold_for, runs_of};
use super::writeback::{Change, is_our_name};
use crate::server::Shared;
use crate::{logging, util};

/// On an undo nobody can read: the user has been told of every file, and may keep the folder as it is.
pub(super) const MAY_LEAVE: &str = "mayLeave";
/// They have said so.
pub(super) const LEFT: &str = "left";
/// The undos before this one that nobody could read, the oldest first. Until this one is done, they are not over.
pub(super) const INSTEAD_OF: &str = "insteadOf";

/// The ids of `undo` and of all that it stands for.
pub(super) fn ids(undo: &Value) -> Vec<String> {
    let before = undo[INSTEAD_OF].as_array().into_iter().flatten().filter_map(Value::as_str);
    before.chain(undo["id"].as_str()).filter(|id| !id.is_empty()).map(str::to_string).collect()
}

/// The undo that `undo` was to take the place of, when nothing came of it.
pub(super) fn before(undo: &Value) -> Value {
    let mut all = ids(undo);
    all.pop();
    let Some(id) = all.pop() else { return Value::Null };
    let mut then = json!({ "id": id, "state": "writing" });
    if !all.is_empty() {
        then[INSTEAD_OF] = json!(all);
    }
    then
}

/// Whether the user knows of `undo` what there is to know, so that a look at the journals has nothing to add.
pub(super) fn is_told(undo: &Value) -> bool {
    undo[MAY_LEAVE] == true || undo[LEFT] == true
}

/// What there is of the journal says nothing, now or ever.
pub(super) fn is_damaged(read: &io::Result<Option<Journal>>) -> bool {
    matches!(read, Err(e) if e.kind() == io::ErrorKind::InvalidData)
}

fn blob(path: &Path) -> Option<String> {
    journal::blob_id_file(path).ok().flatten()
}

fn below(dir: &Path, rel: &str) -> PathBuf {
    rel.split('/').filter(|part| !part.is_empty()).fold(dir.to_path_buf(), |p, part| p.join(part))
}

fn above(rel: &str) -> &str {
    rel.rsplit_once('/').map_or("", |(dir, _)| dir)
}

/// A file under a name of the program next to one of the user's.
struct Beside {
    rel: String,
    path: PathBuf,
    blob: Option<String>,
}

fn beside(root: &Path, rel: &str) -> Vec<Beside> {
    if drift::behind_a_link(root, rel) {
        return Vec::new();
    }
    let dir = below(root, above(rel));
    let names = fs::read_dir(&dir).into_iter().flatten().flatten().map(|entry| entry.file_name().to_string_lossy().into_owned());
    let mut names: Vec<String> = names.filter(|name| is_our_name(name)).collect();
    names.sort_unstable();
    let one = |name: String| {
        let path = dir.join(&name);
        Beside { rel: if above(rel).is_empty() { name } else { format!("{}/{name}", above(rel)) }, blob: blob(&path), path }
    };
    names.into_iter().map(one).collect()
}

/// Whether what `change` is to write is there and whole.
fn has_source(change: &Change) -> bool {
    change.new_source.as_ref().is_none_or(|from| blob(from) == change.new_hash)
}

/// What is left to go by: the record of the write-back, and what the undos that nobody can read had staged.
pub(super) struct Traces {
    root: PathBuf,
    dir: PathBuf,
    ops: Vec<JournalOp>,
    undos: Vec<PathBuf>,
}

impl Traces {
    /// `None`: the record of the write-back is not there, or cannot be read.
    pub fn of(place: &Place, record_id: &str, undos: &[String]) -> Option<Traces> {
        let record = place.record_of(record_id).ok().flatten()?;
        let undos = undos.iter().map(|id| place.dir_of(id)).collect();
        Some(Traces { root: place.project.root_path.clone(), dir: place.dir_of(record_id), ops: record.ops, undos })
    }

    /// A copy in the data folder that has this content now: the one of the record, or what an undo staged in `kind`.
    fn kept(&self, own: Option<&String>, kind: &str, hash: &str) -> Option<PathBuf> {
        let staged = self.undos.iter().flat_map(|dir| fs::read_dir(dir.join(kind)).into_iter().flatten().flatten());
        let mut all = own.map(|rel| below(&self.dir, rel)).into_iter().chain(staged.map(|entry| entry.path()));
        all.find(|path| blob(path).as_deref() == Some(hash))
    }

    fn next_to(&self, op: &JournalOp, hash: &str) -> Option<PathBuf> {
        beside(&self.root, &op.path).into_iter().find(|one| one.blob.as_deref() == Some(hash)).map(|one| one.path)
    }

    /// Where the content from before the write-back is, but for the file itself.
    fn original(&self, op: &JournalOp) -> Option<PathBuf> {
        let hash = op.old_hash.as_deref()?;
        self.kept(op.pre.as_ref(), "new", hash).or_else(|| self.next_to(op, hash))
    }

    /// The same of the member's version.
    fn member(&self, op: &JournalOp) -> Option<PathBuf> {
        let hash = op.new_hash.as_deref()?;
        self.kept(op.post.as_ref(), "pre", hash).or_else(|| self.next_to(op, hash))
    }

    /// Makes good the backups of the record that are damaged or gone, as far as another copy has the very same
    /// content.
    pub fn mend(&self) {
        for op in &self.ops {
            let (Some(rel), Some(hash)) = (&op.pre, &op.old_hash) else { continue };
            let pre = below(&self.dir, rel);
            if blob(&pre).as_ref() == Some(hash) {
                continue;
            }
            let Some(from) = self.original(op) else { continue };
            let make = || -> io::Result<()> {
                let again = pre.with_extension("again");
                let _ = fs::remove_file(&again);
                crate::fsutil::ensure_private_dir(pre.parent().unwrap_or(&self.dir))?;
                let mut file = fs::File::open(&from)?;
                let len = file.metadata()?.len();
                if journal::copy_hashed(&mut file, len, &again)? != *hash {
                    return Err(io::Error::other("changed while it was copied"));
                }
                fs::rename(&again, &pre)
            };
            if let Err(error) = make() {
                logging::warn("LOCAL", "备份没有补好", json!({ "error": error.to_string() }));
            }
        }
    }

    /// The program itself has moved the file away that is not in its place: the member's version is still next to
    /// it, under a name of the program.
    fn moved_aside(&self, rel: &str) -> bool {
        let Some(op) = self.ops.iter().find(|op| op.path == rel) else { return false };
        beside(&self.root, rel).iter().any(|one| one.rel.ends_with(".old") && one.blob.is_some() && one.blob == op.new_hash)
    }

    /// Whose doing it is that the file of `change`, which an undo is to replace, is not there. `None`: the user's.
    /// Otherwise whether `change` puts it back now. `lost`: nobody can read what the last undo did.
    pub fn puts_back(&self, change: &mut Change, lost: bool) -> Option<bool> {
        // Only a file that is replaced is moved aside first.
        if change.kind != OpKind::Modify || !lost && !self.moved_aside(&change.path) {
            return None;
        }
        if !below(&self.root, above(&change.path)).is_dir() || !has_source(change) {
            return Some(false);
        }
        // As a new one: it is never put over anything.
        (change.kind, change.old_hash, change.old_mode) = (OpKind::Add, None, None);
        // With the name and the marks it had.
        change.traits.spelled = self.ops.iter().find(|op| op.path == change.path).and_then(|op| op.traits.spelled.clone());
        if let Some(back) = &mut change.traits.back {
            back.from = None;
        }
        Some(true)
    }

    /// Where the content from before is of `files`, in words.
    pub fn places(&self, files: &[String]) -> String {
        let of = self.ops.iter().filter(|op| files.contains(&op.path));
        let each: Vec<String> = of.filter_map(|op| Some(format!("“{}”的在“{}”", op.path, self.original(op)?.display()))).collect();
        if each.is_empty() {
            String::new()
        } else {
            format!("它们写回之前的内容还留着，需要时可以拷回来：{}。", each.join("，"))
        }
    }

    /// Every file as it is now, and where its two versions are.
    pub fn words(&self) -> String {
        const OLD: usize = 0;
        const NEW: usize = 1;
        const WHAT: [&str; 6] = [
            "这些文件现在和写回之前一样",
            "这些文件现在是成员写的版本",
            "这些文件现在的内容和写回之前、成员写的都不一样",
            "这些文件现在不在原处",
            "这些文件的位置上现在是文件夹或链接",
            "这些文件现在读不了",
        ];
        let mut files: [Vec<String>; 6] = Default::default();
        let mut at = Vec::new();
        for op in &self.ops {
            let now = match drift::look(&self.root, &op.path) {
                Now::Is(blob) if blob == op.old_hash => OLD,
                Now::Is(blob) if blob == op.new_hash => NEW,
                Now::Is(Some(_)) => 2,
                Now::Is(None) => 3,
                Now::NoFile => 4,
                Now::Unreadable => 5,
            };
            files[now].push(op.path.clone());
            if now == OLD {
                continue;
            }
            let version = |what: &str, copy: Option<PathBuf>| match copy {
                Some(copy) => format!("{what}在“{}”", copy.display()),
                None => format!("{what}没有找到完好的一份"),
            };
            let mut both = Vec::new();
            if op.old_hash.is_some() {
                both.push(version("原内容", self.original(op)));
            }
            // Where the file itself has it, nobody needs another one.
            if op.new_hash.is_some() && now != NEW {
                both.push(version("成员版", self.member(op)));
            }
            if !both.is_empty() {
                at.push(format!("“{}”的{}", op.path, both.join("，")));
            }
        }
        let said = files.iter().zip(WHAT).filter(|(files, _)| !files.is_empty());
        let mut out: String = said.map(|(files, what)| format!("{what}：{}。", every(files))).collect();
        if !at.is_empty() {
            out.push_str(&format!("{}。", at.join("；")));
        }
        out
    }

    /// The files of the program that are still next to those of the user, in words, but for those that `said` has.
    pub fn strays(&self, said: &str) -> String {
        let (mut spare, mut only) = (Vec::new(), Vec::new());
        let mut dirs: Vec<&str> = Vec::new();
        for op in &self.ops {
            if dirs.contains(&above(&op.path)) {
                continue;
            }
            dirs.push(above(&op.path));
            for one in beside(&self.root, &op.path).into_iter().filter(|one| !said.contains(&one.rel)) {
                let copied = one.blob.as_deref().is_some_and(|blob| {
                    self.ops.iter().any(|op| {
                        op.old_hash.as_deref() == Some(blob) && self.kept(op.pre.as_ref(), "new", blob).is_some()
                            || op.new_hash.as_deref() == Some(blob) && self.kept(op.post.as_ref(), "pre", blob).is_some()
                    })
                });
                if copied { spare.push(one.rel) } else { only.push(one.rel) }
            }
        }
        let mut out = String::new();
        if !spare.is_empty() {
            out.push_str(&format!(
                "文件旁边还留着程序的临时文件，里面的内容程序都另有一份，可以自己删掉：{}。断电或拔过盘的，请先给这个磁盘做一次“检查错误”再删。",
                every(&spare)
            ));
        }
        if !only.is_empty() {
            out.push_str(&format!("这些也是程序的临时文件，但没能确认里面的内容有没有另一份，请先看一眼再决定删不删：{}。", every(&only)));
        }
        out
    }
}

/// Takes the journals of `ids` out of the way of whoever carries journals on: were one of them readable some day,
/// it would do again what has been done since, or the other way round.
pub(super) fn set_aside(place: &Place, ids: &[String]) -> Result<(), String> {
    for id in ids {
        let from = place.journal().join(id);
        if fs::symlink_metadata(&from).is_err() {
            continue;
        }
        let history = place.base.join(HISTORY);
        if let Err(error) = crate::fsutil::ensure_private_dir(&history).and_then(|()| fs::rename(&from, history.join(id))) {
            logging::warn(
                "LOCAL",
                "读不出来的撤销记录没有挪开",
                json!({ "project": place.project.id, "id": id, "error": error.to_string() }),
            );
            return Err(format!("上次撤销的记录挪不开：{error}。"));
        }
    }
    Ok(())
}

/// That `undo` is still not done, `why`, and every file as it is now. It goes on the record as it is there, and the
/// user may decide that the folder is to stay like this. Returns what to answer.
pub(super) async fn not_yet(state: &Shared, place: &Place, run_id: &str, record: &mut Value, mut undo: Value, why: &str) -> String {
    let (p, of, all) = (place.clone(), text(record, "id").to_string(), ids(&undo));
    let look = move || {
        if let Some(traces) = Traces::of(&p, &of, &all) {
            return [traces.words(), traces.strays("")].concat();
        }
        let dirs = all.iter().map(|id| p.dir_of(id)).filter(|dir| dir.is_dir());
        let dirs: Vec<String> = dirs.map(|dir| format!("“{}”", dir.display())).collect();
        let backups = if dirs.is_empty() {
            String::new()
        } else {
            format!("撤销动手之前存的两份内容可能还在这里：{}，里面“new”是写回之前的，“pre”是成员写的，名字是编号。", dirs.join("、"))
        };
        format!("这次写回的记录读不出来或者不在了，列不出是哪些文件，请自己看一眼文件夹里的内容。{backups}")
    };
    let seen = blocking(look).await.unwrap_or_default();
    let next = if undo[LEFT] == true {
        "可以再撤销一次。"
    } else {
        undo[MAY_LEAVE] = json!(true);
        "可以再撤销一次。一直撤不了、而你看过这些文件觉得没问题，也可以选“就按现在的样子继续”；在那之前，不会从这个文件夹开始新的任务。"
    };
    let said = format!("{why}{seen}{next}");
    undo["at"] = json!(util::now_ms());
    undo["message"] = json!(said);
    record["undo"] = undo;
    match store(&state.db, run_id, record).await {
        Ok(_) => format!("{why}每个文件现在的样子、两份内容在哪，都写在这次写回的结果里。"),
        Err(error) => {
            logging::error("LOCAL", "没做完的撤销没有记下来", json!({ "run": run_id, "error": error }));
            said
        }
    }
}

/// Before anything starts from what the user's folder has: refused while an undo of the project stopped in the
/// middle and nobody can say how far it came. `found`: what became of the journals just now. The error is for the
/// user.
pub(super) async fn nothing_unknown(state: &Shared, project: &LocalProject, found: &HashMap<String, Fate>) -> Result<(), String> {
    let runs = runs_of(state, project).await?;
    let open = runs.iter().filter(|run| run["writeBack"]["undo"]["state"] == "writing" && run["writeBack"]["undo"][LEFT] != true);
    let open: Vec<(Value, String)> = open.map(|run| (run["writeBack"]["undo"].clone(), text(run, "goal").trim().to_string())).collect();
    if open.is_empty() {
        return Ok(());
    }
    let (place, found) = (Place::new(&state.data_dir, project)?, found.clone());
    let unknown = move || {
        open.into_iter().find(|(undo, _)| {
            let id = text(undo, "id");
            match found.get(id).cloned().or_else(|| place.filed(id)) {
                Some(Fate::Unreadable) => true,
                Some(Fate::Forward(_)) => false,
                // Nothing came of it, and what it was to take the place of is as unknown as before.
                _ => undo[INSTEAD_OF].is_array(),
            }
        })
    };
    let Some((_, goal)) = blocking(unknown).await? else { return Ok(()) };
    let goal = crate::orchestrator::text::js_head(if goal.is_empty() { "任务批次" } else { &goal }, 40).to_string();
    Err(format!(
        "上次撤销的记录现在读不出来，没法确认撤到了哪一步，所以先不从这个文件夹开始别的。请到“{goal}”那次写回的结果里再撤销一次；还是撤不了的话，那里会列出每个文件现在的样子，由你决定要不要就这样继续。"
    ))
}

const NOT_KEPT: &str = "这次没有记下你的决定，也没有动你的文件夹。";

/// The user has seen what is where, and the folder is to stay as it is. `undo_id`: the undo they were told of.
/// Changes no file, and it can still be undone later. Returns what is stored on the run as `writeBack`.
pub async fn leave(state: &Shared, run: &Value, undo_id: &str) -> Result<Value, String> {
    let hold = hold_for(state, run).await?;
    hold.free(state, "决定").await?;
    let place = Place::new(&state.data_dir, hold.project())?;
    let run_id = text(run, "runId").to_string();
    let fates = settle::settle(&place, &state.db, By::Run(&run_id)).await?.told(state);
    let mut record = run["writeBack"].clone();
    let undo = record["undo"].clone();
    if undo["state"] != "writing" || undo["id"] != undo_id || undo[MAY_LEAVE] != true {
        return Err(format!("状态已变化，请刷新。{NOT_KEPT}"));
    }
    let (p, id) = (place.clone(), undo_id.to_string());
    if blocking(move || fates.get(&id).cloned().or_else(|| p.filed(&id))).await? != Some(Fate::Unreadable) {
        return Err(format!("上次撤销的记录现在又读得出来了，请再撤销一次，程序会接着做完。{NOT_KEPT}"));
    }
    let (p, all) = (place.clone(), ids(&undo));
    blocking(move || set_aside(&p, &all)).await?.map_err(|why| format!("{why}{NOT_KEPT}请再试一次。"))?;
    if let Some(undo) = record["undo"].as_object_mut() {
        undo.remove(MAY_LEAVE);
        undo.insert(LEFT.into(), json!(true));
        undo.insert("at".into(), json!(util::now_ms()));
        let was = undo.get("message").and_then(Value::as_str).unwrap_or_default();
        let was = was.rsplit_once("可以再撤销一次。").map_or(was, |(was, _)| was);
        let now = format!("你已经确认就按文件夹那时的样子继续，上次撤销没有做完；以后仍然可以再撤销一次。你确认之前看到的是：{was}");
        undo.insert("message".into(), json!(now));
    }
    let record = place.refiled(record);
    store(&state.db, &run_id, &record).await.map_err(|why| format!("{why}。{NOT_KEPT}请再试一次。"))?;
    logging::info("LOCAL", "用户决定保留撤到一半的文件夹", json!({ "project": place.project.id, "run": run_id, "id": undo_id }));
    Ok(record)
}
