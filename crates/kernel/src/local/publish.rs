//! Puts a delivery that passed its review into the user's folder (design 4.5). The order is fixed: the
//! folder first, from a journal that is on disk before anything is touched, then the internal copy goes
//! forward to the same commit, then the journal is filed under `history/` for an undo. Whatever stops in
//! between, the journal says afterwards what happened.
//!
//! Only two places may call [`land`]: the end of a run whose plan the user approved themself, and the
//! user's own click in the recovery list. `publish_tests.rs` reads the sources to hold that.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::journal::{self, End, JournalState, Mark, Now, OpKind, OpStatus, Phase};
use super::mirror::out::{self, Recorded};
use super::mirror::{Area, MirrorError};
use super::names::twins;
use super::over::{Disk, ENDED, unknown_write, unsure_write};
use super::receipt::{About, NOTES, Note, PUT_BACK, put_back_words};
pub(super) use super::receipt::{EARLIER, Theirs, still};
use super::registry::{self, LocalProject};
use super::scan::Native;
use super::settle::{self, By};
use super::work;
use super::writeback::{Change, Conflict, ConflictReason, MODE_FILE, MODE_LINK, MODE_SUBMODULE, Outcome, Refusal, RefusalReason, Request};
use super::writeback::{WritebackError, Writer, half_written, is_unsafe_path, prune as prune_folders, volume_ignores_case};
use super::{drift, files, jobs};
use crate::orchestrator::git_run::{RunIntegration, is_full_sha};
use crate::orchestrator::runs;
use crate::server::Shared;
use crate::{db::Db, logging, util};

const JOURNAL: &str = "journal";
pub(super) const HISTORY: &str = "history";
const REPLACED: &str = "replaced";
/// Undone at most this many write-backs back, or this long ago (ruling D9).
const KEPT: usize = 20;
const KEPT_MS: i64 = 30 * 24 * 60 * 60 * 1000;
const LISTED: usize = 500;
pub(super) const WRITE: &str = "wb-";
pub(super) const UNDO: &str = "un-";

/// On an undo that is done: the copy has no commit of it yet, so nothing planned on the copy as it is may
/// start (`Hold::continues`). The next sync makes the commit first (`undo::catch_up`).
pub const COPY_BEHIND: &str = "copyBehind";
/// On an undo that a start carried through: the session is not told yet (`undo::record_after_restart`).
pub const UNTOLD: &str = "untold";

/// How a write-back ended, with what is stored on the run (`writeBack`).
pub enum Landing {
    /// In the user's folder and in the copy.
    Done(Value),
    /// The user has to decide or try again; the record says what is where.
    Waiting(Value),
}

/// The folders of one project a write-back works in, all inside `<data>/local/<id>`.
#[derive(Clone)]
pub(super) struct Place {
    pub project: LocalProject,
    pub base: PathBuf,
}

impl Place {
    pub fn new(data_dir: &Path, project: &LocalProject) -> Result<Place, String> {
        let base = files::base(data_dir, &project.id).ok_or("程序里保存的那一份位置不对。")?;
        // With the user's folder away nothing outside `base` is touched, wherever its place leads now.
        let ours = if registry::in_place(&project.root_path) { files::is_ours(&base, &project.root_path) } else { files::stands(&base) };
        match ours {
            Ok(true) => Ok(Place { project: project.clone(), base }),
            Ok(false) => Err("程序里保存的那一份不见了，请先在项目里重新导入。".into()),
            Err(e) => Err(format!("程序里保存的那一份位置不对：{e}。")),
        }
    }

    /// Whether the user's folder is where it was imported from (`registry::in_place`).
    pub fn folder_there(&self) -> bool {
        registry::in_place(&self.project.root_path)
    }

    pub fn journal(&self) -> PathBuf {
        self.base.join(JOURNAL)
    }

    pub fn history(&self, id: &str) -> PathBuf {
        self.base.join(HISTORY).join(id)
    }

    fn replaced(&self) -> PathBuf {
        self.base.join(REPLACED)
    }

    pub fn area(&self) -> Result<Area, String> {
        Area::new(&self.base, &self.project.root_path).map_err(told)
    }

    /// The record of `id`, when it can be read, was carried out and can be taken back.
    pub fn carried_out(&self, id: &str) -> Option<journal::Journal> {
        self.record_of(id).ok().flatten().filter(forward)
    }

    /// What became of `id`, when it is over already; `None`: nothing was begun.
    pub fn filed(&self, id: &str) -> Option<Fate> {
        match self.record_of(id) {
            Ok(journal) => journal.filter(|journal| !journal.is_open()).map(|journal| self.ended(id, &journal)),
            Err(_) => Some(Fate::Unreadable),
        }
    }

    /// What the journal of `id`, which is over, says it came to: by the last look at every file, which is in
    /// it, and nothing else. The names are read from the journal every time and never only passed on:
    /// whatever is cut off before they are told, they are still there.
    pub(super) fn ended(&self, id: &str, journal: &journal::Journal) -> Fate {
        let mut theirs = Theirs::default();
        let dir = self.dir_of(id);
        let mine = |rel: &str| rel.split('/').fold(dir.clone(), |p, part| p.join(part));
        for op in &journal.ops {
            theirs.rescued.extend(op.rescued.iter().map(|rel| (op.path.clone(), mine(rel))));
            theirs.left.extend(op.left.iter().cloned());
        }
        let forward = forward(journal);
        let ends: Vec<Option<End>> = if forward || journal.ops.iter().all(|op| op.end.is_some()) {
            journal.ops.iter().map(|op| op.end.clone()).collect()
        } else {
            // From before there was a last look: now, then.
            let looked = writer(&self.project.root_path).look_again(&dir, &mut journal.clone());
            looked.into_iter().map(Some).collect()
        };
        for (op, end) in journal.ops.iter().zip(ends) {
            let rel = || op.path.clone();
            let strays = end.iter().flat_map(|end| &end.strays);
            theirs.notes.extend(strays.map(|name| Note { about: About::Stray, rel: name.clone(), at: None }));
            if let Some(name) = end.as_ref().and_then(|end| end.taken_along.as_ref()) {
                theirs.notes.push(Note { about: About::TakenAlong, rel: rel(), at: Some(PathBuf::from(name)) });
            }
            if forward {
                theirs.wrote.push(rel());
                if end.is_some_and(|end| end.now == Now::Other) {
                    theirs.kept.push(rel());
                }
                continue;
            }
            let Some(end) = end else { continue };
            let gone = op.old_hash.is_some() && matches!(end.now, Now::Absent | Now::Unseen);
            let old = end.copy.as_deref().map(mine).or_else(|| end.aside.as_deref().map(PathBuf::from));
            let note = |about: About, at: Option<PathBuf>| Note { about, rel: rel(), at };
            let mut named = true;
            match end.now {
                Now::New if op.mark == Some(Mark::Lost) => {
                    theirs.notes.push(note(About::Member, None));
                    named = false;
                }
                Now::Absent if gone && old.is_none() => {
                    theirs.lost.push(rel());
                    named = false;
                }
                _ if gone => theirs.notes.push(note(if end.untouched { About::Untouched } else { About::Later }, None)),
                Now::Other => theirs.kept.push(rel()),
                Now::New => theirs.notes.push(note(About::Same, None)),
                Now::Old | Now::Absent | Now::Unseen | Now::Unreadable => {
                    named = false;
                    if op.mark == Some(Mark::FromBackup) && end.now == Now::Old {
                        theirs.from_backup.push(rel());
                    } else if end.now == Now::Old && (!end.untouched || op.kind == OpKind::Chmod && op.phase == Phase::C1) {
                        theirs.back.push(rel());
                    }
                }
            }
            if named && op.old_hash.is_some() {
                let without = if end.now == Now::Unseen { About::OnlyThere } else { About::NoBackup };
                theirs.notes.push(if old.is_some() { note(About::Backup, old) } else { note(without, None) });
            }
        }
        if forward {
            return Fate::Forward(theirs);
        }
        for probe in &journal.probes {
            let names =
                [&probe.src, &probe.dst].map(|name| if probe.dir.is_empty() { name.clone() } else { format!("{}/{name}", probe.dir) });
            theirs.notes.extend(names.map(|rel| Note { about: About::Stray, rel, at: None }));
        }
        let folders = journal.created_dirs.iter().filter(|dir| target(&self.project.root_path, dir).is_dir());
        theirs.notes.extend(folders.map(|dir| Note { about: About::Folder, rel: dir.clone(), at: None }));
        Fate::Back(theirs)
    }

    /// What is known now of the files of the open journal `id`, of which `files` could not be ended.
    pub fn held(&self, id: &str, files: Vec<String>) -> Held {
        let dir = self.journal().join(id);
        let Ok(mut journal) = journal::read(&dir) else { return Held { files, ..Held::default() } };
        let ends = writer(&self.project.root_path).look_again(&dir, &mut journal);
        let seen = journal.ops.iter().zip(ends).map(|(op, mut end)| {
            end.copy = end.copy.map(|rel| rel.split('/').fold(dir.clone(), |p, part| p.join(part)).to_string_lossy().into_owned());
            Seen { path: op.path.clone(), was: op.old_hash.is_some(), end }
        });
        let gone = gone(&journal);
        let new_there = |seen: &Seen| !seen.was && parents(&seen.path).any(|above| gone.iter().any(|dir| dir == above));
        let changed = |seen: &Seen| seen.end.now != Now::Old && (seen.was || matches!(seen.end.now, Now::New | Now::Other));
        let (seen, as_before): (Vec<Seen>, Vec<Seen>) =
            seen.partition(|seen| files.contains(&seen.path) || changed(seen) || new_there(seen));
        let rest = as_before.iter().any(|seen| seen.end.now == Now::Old);
        Held { files, gone, seen, rest, undo: id.starts_with(UNDO) }
    }

    /// What the journal `id`, which is open, may have half written.
    pub fn half_done(&self, id: &str) -> Held {
        let half = journal::read(&self.journal().join(id)).map(|journal| half_written(&journal)).unwrap_or_default();
        self.held(id, half)
    }

    /// What the user did to the files of `id` while it was carried out, once it is over.
    pub fn theirs(&self, id: &str) -> Theirs {
        match self.filed(id) {
            Some(Fate::Forward(theirs) | Fate::Back(theirs)) => theirs,
            // Nobody may keep silent about that.
            Some(_) => Theirs { notes: vec![Note { about: About::Unread, rel: String::new(), at: None }], ..Theirs::default() },
            None => Theirs::default(),
        }
    }

    /// The records that were carried out, by their ids: of write-backs and of undos.
    pub fn all_carried_out(&self) -> Result<Vec<journal::Journal>, String> {
        let mut ids = BTreeSet::new();
        for dir in [self.base.join(HISTORY), self.journal()] {
            let entries = match std::fs::read_dir(dir) {
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                entries => entries.map_err(|e| e.to_string())?,
            };
            for entry in entries {
                ids.insert(entry.map_err(|e| e.to_string())?.file_name().to_string_lossy().into_owned());
            }
        }
        Ok(ids.iter().filter_map(|id| self.carried_out(id)).collect())
    }

    pub fn file(&self, id: &str) -> Result<(), String> {
        journal::archive(&self.journal(), id, &self.base.join(HISTORY)).map(|_| ()).map_err(|e| e.to_string())
    }
}

pub(super) fn forward(journal: &journal::Journal) -> bool {
    journal.state == JournalState::Applied || (journal.state == JournalState::Recovered && journal.outcome.as_deref() == Some("forward"))
}

fn told(error: MirrorError) -> String {
    format!("程序里保存的那一份出了问题：{error}。")
}

pub(super) fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value[key].as_str().unwrap_or_default()
}

pub(super) fn new_id(prefix: &str) -> String {
    format!("{prefix}{}", util::hex(&util::random_bytes::<12>()))
}

pub(super) async fn blocking<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> Result<T, String> {
    tokio::task::spawn_blocking(work).await.map_err(|e| format!("程序内部出错：{e}"))
}

#[cfg(not(test))]
pub(super) fn writer(root: &Path) -> Writer {
    Writer::new().only_at(root)
}

/// The faults a test wants while something is written into this folder.
#[cfg(test)]
pub(crate) static FAULTS: std::sync::LazyLock<std::sync::Mutex<HashMap<PathBuf, super::writeback::TestHooks>>> =
    std::sync::LazyLock::new(Default::default);

#[cfg(test)]
pub(super) fn writer(root: &Path) -> Writer {
    let hooks = FAULTS.lock().unwrap().get(root).cloned().unwrap_or_default();
    Writer::with_test_tuning(
        super::writeback::Tuning { busy_delay: std::time::Duration::from_millis(1), ..super::writeback::Tuning::DEFAULT },
        hooks,
    )
    .only_at(root)
}

// ---- what was left unfinished ----

/// A file of an open journal, as the last look found it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(super) struct Seen {
    pub path: String,
    /// There was a file before.
    pub was: bool,
    /// With the whole path of a copy.
    pub end: End,
}

/// Files of a write-back or an undo that could not be ended, and what keeps it from that.
#[derive(Debug, Clone, Default, PartialEq)]
pub(super) struct Held {
    pub files: Vec<String>,
    /// The folders that are not where they were, or gave way to a link. An empty name: the user's folder itself.
    pub gone: Vec<String>,
    /// Those of `files`, and every other one that is not as it was.
    pub seen: Vec<Seen>,
    /// There are others, and they are as they were.
    pub rest: bool,
    pub undo: bool,
}

impl Held {
    /// As [`unfinished`] has put it on the record.
    pub fn of(record: &Value) -> Held {
        let all = |key: &str| record[key].as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_string).collect();
        let seen = serde_json::from_value(record[SEEN].clone()).unwrap_or_default();
        Held { files: all("notRestored"), gone: all(GONE), seen, rest: record[REST] == true, undo: false }
    }

    fn now(&self, rel: &str) -> Option<Now> {
        self.seen.iter().find(|seen| seen.path == rel).map(|seen| seen.end.now)
    }

    /// Which files are not back, what they are now, and what the user can do about it.
    pub fn words(&self) -> String {
        let below = |rel: &String| self.gone.iter().any(|dir| dir.is_empty() || parents(rel).any(|above| above == dir));
        let away = |rel: &String| below(rel) && matches!(self.now(rel), None | Some(Now::Unseen | Now::Absent));
        let (inside, held): (Vec<String>, Vec<String>) = self.files.iter().cloned().partition(away);
        let unknown = |rel: &&String| matches!(self.now(rel), None | Some(Now::Unreadable | Now::Unseen));
        let unread: Vec<String> = held.iter().filter(unknown).cloned().collect();
        let beside: Vec<String> = held.iter().filter(|rel| matches!(self.now(rel), Some(Now::Old | Now::Other))).cloned().collect();
        let beside = if beside.is_empty() {
            String::new()
        } else {
            format!("这些文件旁边的临时文件还没收拾掉：{}。", every(&beside))
        };
        let free = if held.is_empty() { "" } else { FREE };
        let inside = if inside.is_empty() {
            String::new()
        } else {
            format!("这些文件跟着它不见了，还没恢复：{}。", every(&inside))
        };
        let unread = if self.undo && !unread.is_empty() {
            format!("这些文件现在读不了、改不了或者被别的程序占用，撤销还没做完：{}。", every(&unread))
        } else {
            not_back(&unread)
        };
        format!("{unread}{}{beside}{free}{}{}{}", self.known(&held), self.others(&self.files), self.place(&inside), self.originals())
    }

    /// The same when something else than a program that has the files open is in the way.
    pub fn half_words(&self) -> String {
        let touched = |rel: &&String| !matches!(self.now(rel), Some(Now::Old | Now::Other));
        let files: Vec<String> = self.files.iter().filter(touched).cloned().collect();
        let new: Vec<String> = self
            .others_are(&files, |seen| !seen.was && !matches!(seen.end.now, Now::New | Now::Other))
            .map(|seen| seen.path.clone())
            .collect();
        let new = if new.is_empty() {
            String::new()
        } else {
            format!("这些新文件要放在它里面，还没有写进去：{}。", every(&new))
        };
        format!("{}{}{}{}{}", half(&files), self.known(&files), self.others(&files), self.place(&new), self.originals())
    }

    fn others_are<'a>(&'a self, told: &'a [String], which: impl Fn(&Seen) -> bool + 'a) -> impl Iterator<Item = &'a Seen> {
        self.seen.iter().filter(move |seen| !told.contains(&seen.path) && which(seen))
    }

    /// What the files are now that are not `told` of otherwise: whoever is told that it stopped in the middle has to
    /// know it of every one of them.
    fn others(&self, told: &[String]) -> String {
        let which = |now: Now| {
            let these = self.others_are(told, |seen| seen.end.now == now && (seen.was || now != Now::Absent));
            these.map(|seen| seen.path.clone()).collect::<Vec<_>>()
        };
        let (new, other, absent) = (which(Now::New), which(Now::Other), which(Now::Absent));
        let (what, act) = if self.undo { ("写回之前的内容", "撤销") } else { ("成员写的版本", "写回") };
        let mut out = String::new();
        if !new.is_empty() {
            out.push_str(&format!("这些文件现在是{what}：{}。", every(&new)));
        }
        if !other.is_empty() {
            out.push_str(&format!("这些文件你在{act}过程中改过，保留了你的内容：{}。", every(&other)));
        }
        if !absent.is_empty() {
            out.push_str(&format!("这些文件现在不在原来的位置：{}。", every(&absent)));
        }
        if self.rest {
            out.push_str(&format!("这次{act}要动的其他文件，内容都和{act}之前一样。"));
        }
        out
    }

    /// Those of `files` that are known not to be back.
    fn known(&self, files: &[String]) -> String {
        let which = |now: Now| files.iter().filter(|rel| self.now(rel) == Some(now)).cloned().collect::<Vec<_>>();
        let (new, absent) = (which(Now::New), which(Now::Absent));
        let mut out = String::new();
        if !new.is_empty() {
            let (what, now) =
                if self.undo { ("撤销还没做完", "写回之前的内容") } else { ("还没恢复", "成员写的版本") };
            out.push_str(&format!("这些文件{what}：{}，它们现在是{now}。", every(&new)));
        }
        if !absent.is_empty() {
            // An undo may be about to take that file away.
            let what = if self.undo { "撤销还没做完" } else { "还没恢复" };
            out.push_str(&format!("这些文件{what}：{}，它们现在不在原来的位置。", every(&absent)));
        }
        out
    }

    /// Where the version from before is of every file that is not that one now.
    fn originals(&self) -> String {
        let (mut there, mut lost) = (Vec::new(), Vec::new());
        for seen in self.seen.iter().filter(|seen| seen.was && seen.end.now != Now::Old) {
            match (&seen.end.aside, &seen.end.copy) {
                (Some(rel), _) => there.push(format!("“{}”的是你的文件夹里的“{rel}”", seen.path)),
                (None, Some(at)) => there.push(format!("“{}”的在“{at}”", seen.path)),
                (None, None) => lost.push(seen.path.clone()),
            }
        }
        let which = if self.undo { "撤销之前的那份" } else { "写回之前的那份" };
        let mut out = String::new();
        if !there.is_empty() {
            out.push_str(&format!("{which}还在：{}。", there.join("，")));
        }
        if !lost.is_empty() {
            out.push_str(&format!("这些文件{which}找不到了，备份也坏了或不在了：{}。", every(&lost)));
        }
        out
    }

    /// Which folder is missing, `inside` it, and the ways out. What a new folder of the same name brings back
    /// is what `local_gone_tests.rs` holds: the files that the write-back had touched, and none of the others.
    pub fn place(&self, inside: &str) -> String {
        if self.gone.is_empty() {
            return String::new();
        }
        if self.gone.iter().any(String::is_empty) {
            return format!("{AWAY}。{inside}请先把它放回原来的位置。");
        }
        let dirs: Vec<String> = self.gone.iter().map(|dir| format!("“{dir}”")).collect();
        format!(
            "你的文件夹里，子文件夹{}不在原来的位置了：可能被挪走、改名、删掉，或者换成了链接。{inside}请把它放回原来的位置（换成了链接的，先把链接挪开）。实在找不回来，可以在原处新建一个同名的空文件夹，程序就能收尾，但里面的文件只补得回一部分：程序动过的会用备份补回来，别的补不回来。",
            dirs.join("、")
        )
    }
}

/// Without these folders the journal cannot be ended. A folder the write-back makes itself is none of them.
fn gone(journal: &journal::Journal) -> Vec<String> {
    if !registry::in_place(&journal.root) {
        return vec![String::new()];
    }
    let there = |dir: &str| match fs::symlink_metadata(target(&journal.root, dir)) {
        Ok(meta) => meta.is_dir(),
        Err(e) => !journal::is_absent(&e),
    };
    let open = journal.ops.iter().filter(|op| !matches!(op.status, OpStatus::RolledBack | OpStatus::Kept));
    let first = open.filter_map(|op| parents(&op.path).find(|dir| !there(dir)));
    let all: BTreeSet<&str> = first.filter(|dir| !journal.planned_dirs.iter().any(|ours| ours == dir)).collect();
    all.into_iter().map(str::to_string).collect()
}

/// What a journal that was still open came to.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum Fate {
    /// Everything is in the folder.
    Forward(Theirs),
    /// The folder is as before, except for what the user did meanwhile.
    Back(Theirs),
    /// Over, one way or the other, but the disk did not confirm its end: after a power cut it may be open again.
    /// Nothing else may be begun, and nothing is told as done, until it does.
    Unsure { forward: bool, theirs: Theirs },
    /// Not ended yet: these files are not known to be as before. What the user did to others is still in
    /// the journal, and told once it is ended.
    Stuck(Held),
    /// Not ended yet for another reason than a file in use. These files may be half written.
    Broken(Held),
    /// Not ended yet, and nothing was touched: the folder is not where it was imported from. These files
    /// may be half written.
    Away(Vec<String>),
    /// Nobody can tell now what became of it.
    Unreadable,
}

/// Ends what an earlier write-back or undo of this project left open, and files what is over. A
/// write-back goes on only when it is `wanted`; any other is taken back, and an undo is always carried
/// through. Only for `settle.rs`, which knows what the runs say, under the project's lock.
pub(super) fn settle_journals(place: &Place, wanted: &HashSet<String>) -> Result<HashMap<String, Fate>, String> {
    let root = place.journal();
    let (mut fates, mut sure) = (HashMap::new(), HashSet::new());
    let goes_on = |id: &str| id.starts_with(UNDO) || wanted.contains(id);
    let unseen = |why: String| {
        logging::error("LOCAL", "没法查看写回日志", json!({ "project": place.project.id, "error": why }));
        "没法查看上一次写回的记录，请重试。".to_string()
    };
    let each = writer(&place.project.root_path).recover_each(&root, goes_on).map_err(|e| unseen(format!("{e:?}")))?;
    for (id, result) in each {
        let fate = match result {
            Ok(done) if !done.not_restored.is_empty() => Fate::Stuck(place.held(&id, done.not_restored)),
            // Over: what it came to is in its journal, see below. This is for one that cannot be read there.
            Ok(_) => {
                sure.insert(id.clone());
                Fate::Unreadable
            }
            Err(WritebackError::Elsewhere(half)) => {
                logging::warn("LOCAL", "用户的文件夹不在原来的位置，没做完的写回没有动", json!({ "project": place.project.id, "id": id }));
                Fate::Away(half)
            }
            Err(error) => {
                logging::error(
                    "LOCAL",
                    "写回日志没有处理完",
                    json!({ "project": place.project.id, "id": id, "error": format!("{error:?}") }),
                );
                let unreadable = matches!(&error, WritebackError::Journal(why) if why == super::writeback::UNREADABLE);
                match journal::read(&root.join(&id)) {
                    Ok(journal) if journal.is_open() && !unreadable => Fate::Broken(place.half_done(&id)),
                    // Its end was on the disk before that went wrong: it is over like the others. Or nobody knows.
                    _ => Fate::Unreadable,
                }
            }
        };
        fates.insert(id, fate);
    }
    let entries = match fs::read_dir(&root) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(fates),
        entries => entries.and_then(|entries| entries.collect::<io::Result<Vec<_>>>()).map_err(|e| unseen(e.to_string()))?,
    };
    for entry in entries {
        let id = entry.file_name().to_string_lossy().into_owned();
        match journal::read(&entry.path()) {
            // The disk has the last word, whatever went wrong on the way there.
            Ok(journal) if !journal.is_open() => {
                let fate = place.over(&id, &journal, sure.contains(&id));
                fates.insert(id, fate);
            }
            Err(e) if !journal::is_absent(&e) => {
                fates.entry(id).or_insert(Fate::Unreadable);
            }
            _ => {}
        }
    }
    Ok(fates)
}

/// Deletes what can no longer be undone (ruling D9), with the user's versions kept for it.
fn prune(place: &Place, now: i64) {
    let mut writes = Vec::new();
    let mut old = Vec::new();
    for entry in fs::read_dir(place.base.join(HISTORY)).into_iter().flatten().flatten() {
        let Ok(journal) = journal::read(&entry.path()) else { continue };
        let id = entry.file_name().to_string_lossy().into_owned();
        if now - journal.created_at_ms > KEPT_MS {
            old.push(id);
        } else if id.starts_with(WRITE) && forward(&journal) {
            writes.push((journal.created_at_ms, id));
        }
    }
    writes.sort();
    let extra = writes.len().saturating_sub(KEPT);
    old.extend(writes.into_iter().take(extra).map(|(_, id)| id));
    for id in old {
        for dir in [place.history(&id), place.replaced().join(&id)] {
            if let Err(error) = fs::remove_dir_all(&dir)
                && error.kind() != io::ErrorKind::NotFound
            {
                logging::warn(
                    "LOCAL",
                    "过期的写回记录没有删掉",
                    json!({ "project": place.project.id, "id": id, "error": error.to_string() }),
                );
            }
        }
    }
}

// ---- in words ----

pub(super) fn names<'a>(paths: impl IntoIterator<Item = &'a str>) -> String {
    let all: Vec<&str> = paths.into_iter().collect();
    let shown = all.iter().take(8).copied().collect::<Vec<_>>().join("、");
    if all.len() > 8 { format!("{shown} 等 {} 个文件", all.len()) } else { shown }
}

/// Every one of them: files the user has to look after themself.
pub(super) fn every(paths: &[String]) -> String {
    paths.join("、")
}

fn conflict_text(reason: &ConflictReason) -> String {
    match reason {
        ConflictReason::Changed | ConflictReason::ChangedBeforeRename => "你也改了它".into(),
        // Not that the user made it now: it may be one that the import left out, unread or too large.
        ConflictReason::AlreadyExists => "你的文件夹里已经有同名的文件，成员没有拿到它（你后来放进去的，或者导入时没有纳入）".into(),
        ConflictReason::Missing => "你已经把它删掉或改名了".into(),
        ConflictReason::ParentMissing(dir) => format!("它所在的文件夹“{dir}”已经不在了"),
        ConflictReason::ParentIsFile(dir) => format!("“{dir}”现在不是文件夹了"),
        ConflictReason::ReadOnly => "它是只读的，请先去掉只读".into(),
        ConflictReason::HardLinked => "它和别处的文件是同一份（硬链接），写它会连带改到那边".into(),
    }
}

fn refusal_text(path: &str, reason: &RefusalReason) -> String {
    match reason {
        RefusalReason::SymlinkMode => "成员新建的是链接，链接不写回".into(),
        RefusalReason::Submodule => "成员放进来的是另一个 Git 仓库，不写回".into(),
        RefusalReason::Sensitive => "名字像密钥或隐私文件，不写回".into(),
        RefusalReason::Link => "这个位置现在是链接，不顺着链接写".into(),
        RefusalReason::OutsideRoot => "这个位置现在通向文件夹外面".into(),
        RefusalReason::Elsewhere => AWAY.into(),
        RefusalReason::NotRegularFile => "这个位置现在不是普通文件".into(),
        RefusalReason::CaseCollision(other) if path.to_lowercase() == other.to_lowercase() => {
            format!("和“{other}”只差大小写，在这个磁盘上会互相覆盖")
        }
        RefusalReason::CaseCollision(other) => format!("和“{other}”是同一个名字的两种写法，在这个磁盘上是同一个文件"),
        RefusalReason::UnsafePath => "这个文件名在这台电脑上不能用".into(),
        RefusalReason::HardLinksUnsupported { message, .. } => message.clone(),
        RefusalReason::BadMode | RefusalReason::Duplicate | RefusalReason::SourceMismatch | RefusalReason::BadRequest(_) => {
            "写回前的核对没有通过".into()
        }
    }
}

/// "已写回你的文件夹：改了 5 个文件、新建 2 个。"
fn summary(changes: &[Recorded]) -> String {
    let count = |of: fn(&Recorded) -> bool| changes.iter().filter(|c| of(c)).count();
    let parts: Vec<String> = [
        ("改了", count(|c| c.before.is_some() && c.after.is_some())),
        ("新建", count(|c| c.before.is_none())),
        ("删除", count(|c| c.after.is_none())),
    ]
    .into_iter()
    .filter(|(_, n)| *n > 0)
    .map(|(what, n)| format!("{what} {n} 个"))
    .collect();
    if parts.is_empty() {
        return "你的文件夹里已经是这些内容，没有需要写的。".into();
    }
    format!("已写回你的文件夹：{}。", parts.join("、").replacen(" 个", " 个文件", 1))
}

fn elsewhere_text(elsewhere: Option<&[String]>) -> String {
    match elsewhere {
        None => "没能核对你这段时间有没有改别的文件；检查和复核针对的是派工时的版本。".into(),
        Some([]) => String::new(),
        Some(files) => {
            format!("检查和复核针对的是你改动之前的版本；你同期还改了这些文件，都原样保留：{}。", names(files.iter().map(String::as_str)))
        }
    }
}

/// The user's folder is not where it was imported from.
pub(super) const AWAY: &str = "你的文件夹不在原来的位置了：可能被移动、改名，磁盘没有接上，或者原来的位置换成了指向别处的链接";
const AS_BEFORE: &str = "没有写回，你的文件夹保持原样。";
pub(super) const AGAIN: &str = "请在恢复区点“写回文件夹”再试。";

/// What the user has no right to do with this file, as opposed to another program that has it open: that denies it
/// with another error.
#[derive(Clone, Copy, PartialEq)]
enum NoRight {
    Read,
    /// To rename it or delete it, and that is how it is replaced.
    Replace,
}

fn no_right(root: &Path, rel: &str) -> Option<NoRight> {
    let (path, denied) = (target(root, rel), |e: &io::Error| e.kind() == io::ErrorKind::PermissionDenied);
    if crate::workspace_files::try_open_regular(&path).is_err_and(|e| denied(&e)) {
        return Some(NoRight::Read);
    }
    contain::volume::hold(&path).is_err_and(|e| denied(&e)).then_some(NoRight::Replace)
}

/// Why nothing was done with those of `busy` that the user has no right to, and what helps; and the others, which
/// another program has open. `then`: what to do after that.
pub(super) fn denied(root: &Path, busy: &[String], then: &str) -> (String, Vec<String>) {
    // Asked once: each file is told in one way.
    let rights: Vec<(&String, Option<NoRight>)> = busy.iter().map(|rel| (rel, no_right(root, rel))).collect();
    let of = |right: Option<NoRight>| rights.iter().filter(|(_, known)| *known == right).map(|(rel, _)| (*rel).clone()).collect::<Vec<_>>();
    let mut out = String::new();
    for (files, what, needed) in [
        (of(Some(NoRight::Read)), "读取“{}”的权限，程序没法核对里面的内容", "读取和写入"),
        (of(Some(NoRight::Replace)), "改名或删除“{}”的权限，程序没法换掉它", "读取、写入和删除"),
    ] {
        if !files.is_empty() {
            let what = what.replace("{}", &every(&files));
            out.push_str(&format!("你没有{what}。请先加上你自己的{needed}权限（文件属于别的用户时，请那个用户或管理员来加），{then}"));
        }
    }
    (out, of(None))
}

/// Nothing was written because of these files, which could not be read or moved.
fn held_up(root: &Path, busy: Vec<String>) -> Value {
    let (denied, open) = denied(root, &busy, "再在恢复区点“写回文件夹”。");
    let close = format!("“{}”正被其他程序打开，请关掉后在恢复区点“写回文件夹”。", every(&open));
    if !denied.is_empty() {
        return failed(if open.is_empty() { denied } else { format!("{denied}{close}") });
    }
    let mut record = waiting("busy", format!("{AS_BEFORE}{close}"));
    record["busy"] = json!(busy);
    record
}

pub(super) fn waiting(state: &str, message: String) -> Value {
    json!({ "state": state, "at": util::now_ms(), "message": message })
}

pub(super) fn failed(why: impl std::fmt::Display) -> Value {
    waiting("failed", format!("{AS_BEFORE}{why}"))
}

/// What the user is shown of a stored record: no hash, and no path into the data folder but those of
/// files kept for them.
pub fn shown(record: &Value) -> Value {
    let mut out = record.clone();
    if let Some(out) = out.as_object_mut() {
        if out.get(ENDED).is_some_and(Value::is_string) {
            out.insert("unconfirmed".into(), json!(true));
        }
        // In the words of the message.
        for key in ["rescuedFiles", "lost", "fromBackup", "leftFiles", PUT_BACK, GONE, SEEN, REST, ENDED, NOTES] {
            out.remove(key);
        }
    }
    if let Some(undo) = out.get_mut("undo").and_then(Value::as_object_mut) {
        undo.remove(COPY_BEHIND);
        undo.remove(UNTOLD);
    }
    for conflict in out.get_mut("conflicts").and_then(Value::as_array_mut).into_iter().flatten() {
        if let Some(c) = conflict.as_object_mut() {
            c.remove("hash");
        }
    }
    out
}

/// Whether `run` has a write-back that is over and may be taken back: that of a run which was cancelled
/// or ended after its result was in the folder counts as much as any other.
pub fn is_over(run: &Value) -> bool {
    let at_work = ["PREPARING", "RUNNING", "REVIEWING", "PUBLISHING"].contains(&text(run, "phase"));
    run["writeBack"]["state"] == "written" && (run["phase"] == "PUBLISHED" || run["cancelled"] == true && !at_work)
}

/// Whether a stored write-back can still be taken back, as far as the disk says.
pub fn can_undo(run: &Value) -> bool {
    let record = &run["writeBack"];
    let mirror = Path::new(text(run, "workspace"));
    let known = is_over(run) && record["undo"]["state"] != "undone" && !text(record, "id").is_empty();
    // A journal that could not be filed is still among the others.
    let there =
        |dir: &str| mirror.parent().is_some_and(|base| base.join(dir).join(text(record, "id")).join(journal::JOURNAL_FILE).is_file());
    known && (there(HISTORY) || there(JOURNAL))
}

/// Stores the record on the run, before or after something happened in the folder.
pub(super) async fn store(db: &Db, run_id: &str, record: &Value) -> Result<Value, String> {
    let (id, record) = (run_id.to_string(), record.clone());
    db.call(move |conn| {
        let mut run = runs::get_run(conn, &id)?.unwrap_or(Value::Null);
        run["writeBack"] = record;
        runs::save_run(conn, &id, &run)
    })
    .await
    .map_err(|e| e.message)
}

// ---- the write-back ----

/// The user's version of a file, when the member's is to replace it: its content now, `None` when it is
/// not there.
type Mine = BTreeMap<String, Option<String>>;

fn target(root: &Path, rel: &str) -> PathBuf {
    rel.split('/').fold(root.to_path_buf(), |p, part| p.join(part))
}

fn parents(rel: &str) -> impl Iterator<Item = &str> {
    rel.match_indices('/').map(|(at, _)| &rel[..at])
}

/// The mode of the user's file as git would record it.
fn mode_now(path: &Path) -> u32 {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if fs::symlink_metadata(path).is_ok_and(|m| m.permissions().mode() & 0o111 != 0) {
            return super::writeback::MODE_EXEC;
        }
    }
    let _ = path;
    MODE_FILE
}

/// The folder has this result already: written by an earlier try, or the user made the same change.
fn already_there(root: &Path, change: &Recorded) -> bool {
    let path = target(root, &change.rel);
    if drift::behind_a_link(root, &change.rel) {
        return false;
    }
    match (&change.after, drift::blob_of(&path, &Native)) {
        (None, Ok(None)) => true,
        (Some((mode, blob)), Ok(Some(now))) => now == *blob && (!cfg!(unix) || mode_now(&path) == *mode),
        _ => false,
    }
}

/// What of `changes` is still to be written. The error: names that cannot be told apart from another one here.
/// They are looked at in all changes, before one is left out as done already: with a renaming in the case alone the
/// new name finds the old file, and the deletion left alone would take the only copy. `stays`: files of the result.
fn still_to_write(root: &Path, mut changes: Vec<Recorded>, mut stays: BTreeSet<String>) -> Result<Vec<Recorded>, Vec<Refusal>> {
    let mut found: Vec<Refusal> = changes
        .iter()
        .filter(|c| cfg!(windows) && is_unsafe_path(&c.rel))
        .map(|c| Refusal { path: c.rel.clone(), reason: RefusalReason::UnsafePath })
        .collect();
    if found.is_empty() {
        let all: Vec<(&str, bool)> = changes.iter().map(|c| (c.rel.as_str(), c.after.is_some())).collect();
        for (rel, _) in &all {
            stays.remove(*rel);
        }
        let twins = twins(root, volume_ignores_case(root), &all, &stays);
        found = twins.into_iter().map(|(path, other)| Refusal { path, reason: RefusalReason::CaseCollision(other) }).collect();
    }
    if !found.is_empty() {
        return Err(found);
    }
    changes.retain(|c| !already_there(root, c));
    Ok(changes)
}

struct Plan {
    changes: Vec<Recorded>,
    contents: BTreeMap<String, PathBuf>,
    folders_before: BTreeSet<String>,
    folders_after: BTreeSet<String>,
    mine: Mine,
}

fn request(id: &str, place: &Place, plan: &Plan) -> Request {
    let root = &place.project.root_path;
    let mut changes = Vec::new();
    let mut new_dirs = BTreeSet::new();
    for c in &plan.changes {
        let mine = plan.mine.get(&c.rel);
        let old = match mine {
            Some(Some(hash)) => Some((mode_now(&target(root, &c.rel)), hash.clone())),
            Some(None) => None,
            None => c.before.clone(),
        };
        let kind = match (&old, &c.after) {
            (None, None) => continue,
            (None, Some(_)) => OpKind::Add,
            (Some(_), None) => OpKind::Delete,
            (Some((was, a)), Some((will, b))) if a == b && was == will => continue,
            (Some((_, a)), Some((_, b))) if a == b => OpKind::Chmod,
            _ => OpKind::Modify,
        };
        if kind == OpKind::Add {
            // Folders of the run itself, or, over the user's version, all of them. Any other folder that
            // is not there was taken away by the user.
            new_dirs.extend(parents(&c.rel).filter(|dir| mine.is_some() || !plan.folders_before.contains(*dir)).map(str::to_string));
        }
        let source = matches!(kind, OpKind::Add | OpKind::Modify)
            .then(|| c.after.as_ref().and_then(|(_, b)| plan.contents.get(b)).cloned())
            .flatten();
        changes.push(Change {
            path: c.rel.clone(),
            keep_replaced: matches!(mine, Some(Some(_))) && kind != OpKind::Chmod,
            old_hash: old.as_ref().map(|(_, b)| b.clone()),
            old_mode: old.map(|(m, _)| m),
            new_hash: c.after.as_ref().map(|(_, b)| b.clone()),
            new_mode: c.after.as_ref().map(|(m, _)| *m),
            new_source: source,
            traits: Default::default(),
            kind,
        });
    }
    let mut prune_dirs: Vec<String> = plan.folders_before.difference(&plan.folders_after).cloned().collect();
    prune_dirs.sort_by_key(|dir| std::cmp::Reverse(dir.matches('/').count()));
    Request {
        id: id.into(),
        root: root.clone(),
        changes,
        new_dirs,
        // The user put these into the copy themself.
        allow_sensitive: plan.changes.iter().filter(|c| c.before.is_some()).map(|c| c.rel.clone()).collect(),
        replaced_dir: Some(place.replaced()),
        prune_dirs,
    }
}

fn listed(changes: &[Recorded]) -> Value {
    let kind = |c: &Recorded| match (&c.before, &c.after) {
        (None, _) => "added",
        (_, None) => "deleted",
        _ => "modified",
    };
    changes.iter().take(LISTED).map(|c| json!({ "path": c.rel, "kind": kind(c) })).collect()
}

fn conflicts(root: &Path, id: &str, found: &[Conflict]) -> Value {
    let mut all_can = true;
    let rows: Vec<Value> = found
        .iter()
        .map(|c| {
            let now = (!drift::behind_a_link(root, &c.path)).then(|| drift::blob_of(&target(root, &c.path), &Native).ok()).flatten();
            let can = now.is_some()
                && matches!(
                    c.reason,
                    ConflictReason::Changed
                        | ConflictReason::ChangedBeforeRename
                        | ConflictReason::AlreadyExists
                        | ConflictReason::Missing
                        | ConflictReason::ParentMissing(_)
                );
            all_can &= can;
            json!({ "path": c.path, "text": conflict_text(&c.reason), "hash": now.flatten() })
        })
        .collect();
    let lines: Vec<String> = rows.iter().take(20).map(|r| format!("- {}：{}", text(r, "path"), text(r, "text"))).collect();
    let next = if all_can {
        "可以改用成员的版本（你的版本会先存一份，也能撤销），或者结束这一轮，按你现在的内容重新派工。"
    } else {
        "处理好以后，请在恢复区点“写回文件夹”再试，或者结束这一轮。"
    };
    let mut record = waiting("conflict", format!("{AS_BEFORE}成员要改的这些文件，现在不能直接写：\n{}\n{next}", lines.join("\n")));
    record["id"] = json!(id);
    record["conflicts"] = json!(rows);
    record["canOverwrite"] = json!(all_can);
    record
}

fn refusals(found: &[Refusal]) -> Value {
    let lines: Vec<String> = found
        .iter()
        .take(20)
        .map(|r| {
            if r.path.is_empty() {
                format!("- {}", refusal_text(&r.path, &r.reason))
            } else {
                format!("- {}：{}", r.path, refusal_text(&r.path, &r.reason))
            }
        })
        .collect();
    logging::warn("LOCAL", "写回被拒绝", json!({ "refusals": found.iter().take(20).map(|r| format!("{r:?}")).collect::<Vec<_>>() }));
    waiting("refused", format!("{AS_BEFORE}这次的成果里有不能写回的内容：\n{}\n可以结束这一轮，换个说法重新派工。", lines.join("\n")))
}

/// `now` in place of what `record` said; what it said of the files stays for when they are written. The
/// user's own files are not named by `now`: see [`still`].
pub(super) fn onto(mut record: Value, now: Value) -> Value {
    Theirs::default().list(&mut record);
    if let (Some(record), Value::Object(now)) = (record.as_object_mut(), now) {
        record.extend(now);
    }
    record
}

/// What the end of a run says in the session of the user's files, when there is anything to say.
pub fn said_of_theirs(record: &Value) -> Option<String> {
    let theirs = Theirs::of(record);
    (!theirs.is_empty()).then(|| theirs.words("写回"))
}

/// Files that could not be put back: nobody may take them for the user's own.
pub(super) fn not_back(left: &[String]) -> String {
    if left.is_empty() {
        return String::new();
    }
    format!("这些文件现在读不了、改不了或者被别的程序占用，还没恢复：{}，它们现在可能是成员写的内容。", every(left))
}

/// What the user can do about files that are [`not_back`].
pub(super) const FREE: &str = "请关掉正在用这些文件的程序；没有读写权限的，请先加上权限。";
/// Where a record has [`Held::gone`].
const GONE: &str = "goneFolders";
/// Where it has [`Held::seen`].
const SEEN: &str = "filesSeen";
/// Where it has [`Held::rest`].
const REST: &str = "restAsBefore";

/// Files of a write-back that stopped, for whatever reason.
pub(super) fn half(left: &[String]) -> String {
    if left.is_empty() {
        return String::new();
    }
    format!("这些文件可能写了一半，或者已经是成员写的内容：{}。", every(left))
}

/// `which` says what is known of the files, all of them in `left`. The run still waits for the user: until it
/// is written or ended, a dispatch and a refresh are refused before they look at the journal (`work::busy`),
/// so nothing here may promise that they go on with it.
fn unfinished(id: &str, which: &str, left: &Held) -> Value {
    let mut record = waiting(
        "unfinished",
        format!(
            "写回中途出了问题，没有做完，过程都记下来了。{which}{AGAIN}程序会先把没做完的接着理好；重启本软件时也会。不想要这次的成果，就结束这一轮，程序会先把已经写进去的恢复原样。"
        ),
    );
    record["id"] = json!(id);
    record["notRestored"] = json!(left.files);
    record[GONE] = json!(left.gone);
    record[SEEN] = json!(left.seen);
    record[REST] = json!(left.rest);
    // In place of what was said before.
    record[ENDED] = Value::Null;
    record
}

pub(super) fn unfinished_stuck(id: &str, left: &Held) -> Value {
    unfinished(id, &left.words(), left)
}

pub(super) fn unfinished_half(id: &str, left: &Held) -> Value {
    unfinished(id, &left.half_words(), left)
}

/// What the program does with a half-written run that nobody wants any more.
pub(super) const TAKE_BACK: &str = "把写进去的恢复原样";

/// Not ended because the folder is away. `given_up`: its run is over, and keeps no dispatch or refresh out.
pub(super) fn unfinished_away(id: &str, left: &[String], given_up: bool) -> Value {
    let mut record = unfinished(id, "", &Held { files: left.to_vec(), ..Held::default() });
    let then = if given_up {
        format!("下次派工、刷新文件夹、写回、撤销或重启程序时，会先{TAKE_BACK}")
    } else {
        "请在恢复区点“写回文件夹”，或者重启本软件，程序会先把没做完的接着理好".to_string()
    };
    record["message"] =
        json!(format!("{AWAY}。上次写回停在了半路，现在没法收拾，程序没有动任何文件。{}文件夹回到原来的位置以后，{then}。", half(left)));
    record
}

/// Why nothing could be begun for `run`. A write-back that is in the folder stays there, and undoable. One
/// that stopped in the middle earlier stays what its record says: nobody may say then that the folder is as
/// it was, or forget whose journal it is.
pub fn not_begun(run: &Value, why: impl std::fmt::Display) -> Value {
    let earlier = &run["writeBack"];
    if earlier["state"] == "written" && earlier["undo"].is_null() {
        let mut record = earlier.clone();
        record["message"] = json!(format!("{}但程序里保存的那一份没有跟上：{why}", text(earlier, "done")));
        return record;
    }
    if !["writing", "unfinished"].contains(&text(earlier, "state")) || text(earlier, "id").is_empty() {
        return still(&Theirs::of(earlier), EARLIER, failed(why));
    }
    let half = if text(earlier, ENDED).is_empty() {
        "上次写回停在了半路，现在还没法接着收拾"
    } else {
        "上次写回还没有确认收尾，现在也没法接着确认"
    };
    let now = waiting("unfinished", format!("{half}：{why}{AGAIN}"));
    still(&Theirs::of(earlier), EARLIER, onto(earlier.clone(), now))
}

/// Adds what the user did meanwhile to what is said of a write-back that is in the folder, and what
/// earlier tries left to them. A file it wrote has the member's content now.
pub(super) fn tell(record: &mut Value, theirs: &Theirs) {
    let mut before = Theirs::of(record);
    before.written_over(theirs);
    let mut all = before.without(theirs);
    let more = [theirs.words("写回"), all.words(EARLIER), put_back_words(&all.back, EARLIER)].concat();
    record["done"] = json!(format!("{}{more}", text(record, "done")));
    all.add(theirs.clone());
    all.list(record);
}

/// Adds to the record of a write-back that stays in the folder what an undo that gave way left to the user.
pub(super) fn also(record: &mut Value, theirs: &Theirs) {
    let mut all = Theirs::of(record);
    let words = theirs.without(&all).words("撤销");
    for key in ["done", "message"] {
        record[key] = json!(format!("{}{words}", text(record, key)));
    }
    // `back` is about the write-back, which is still in the folder.
    all.add(Theirs { back: Vec::new(), ..theirs.clone() });
    all.list(record);
}

/// A try that did not write the plan into the folder.
struct Stopped {
    record: Value,
    /// It may be tried again at once: the user has not to look at anything before.
    again: bool,
    /// What it did, for the next one to tell with its own.
    theirs: Box<Theirs>,
}

impl Stopped {
    /// `record` says all there is.
    fn at(record: Value) -> Stopped {
        Stopped { record, again: false, theirs: Box::default() }
    }
}

/// `record` of a write-back that was taken back whole, with what the user did meanwhile.
fn given_way(place: &Place, id: &str, mut record: Value) -> Stopped {
    // First: what is named after that is where it says.
    place.put_away(id);
    let theirs = place.theirs(id);
    if !theirs.nothing_done() {
        let words = theirs.words("写回");
        let rest = text(&record, "message").replacen(AS_BEFORE, "", 1);
        record["message"] = json!(format!("没有写回。{}。{words}{rest}", theirs.taken_back_by_name()));
        theirs.list(&mut record);
    }
    Stopped { record, again: false, theirs: Box::new(theirs) }
}

/// One try to write `plan` into the folder. The journal's folder is gone again unless it was carried out
/// or could not be ended.
fn carry_out(id: &str, place: &Place, plan: &Plan) -> Result<(), Stopped> {
    let root = &place.project.root_path;
    let request = request(id, place, plan);
    if request.changes.is_empty() {
        return Ok(());
    }
    match writer(root).apply(&place.journal(), &request) {
        Ok(Outcome::Applied(_)) => Ok(()),
        Ok(Outcome::Conflicts(found)) => Err(given_way(place, id, conflicts(root, id, &found))),
        Ok(Outcome::Refused(found)) if found.iter().any(|r| r.reason == RefusalReason::Elsewhere) => {
            Err(Stopped::at(failed(format!("{AWAY}。放回去以后，{AGAIN}"))))
        }
        Ok(Outcome::Refused(found)) => Err(Stopped::at(refusals(&found))),
        Ok(Outcome::Busy { busy, not_restored }) if not_restored.is_empty() => Err(given_way(place, id, held_up(root, busy))),
        Ok(Outcome::Busy { not_restored, .. }) => Err(Stopped::at(unfinished_stuck(id, &place.held(id, not_restored)))),
        Err(error) => {
            logging::error("LOCAL", "写回出错", json!({ "project": place.project.id, "id": id, "error": format!("{error:?}") }));
            // The error says where it stopped, and the disk what it came to.
            let disk = place.after_error(id);
            match (disk, error) {
                (Disk::Over(Fate::Forward(_)), _) => {
                    prune_folders(&request);
                    Ok(())
                }
                (Disk::Over(Fate::Unsure { forward, theirs }), _) => Err(Stopped::at(unsure_write(id, forward, &theirs, false))),
                (Disk::Over(_), WritebackError::Unfinished { conflicts: found, .. }) if !found.is_empty() => {
                    Err(given_way(place, id, conflicts(root, id, &found)))
                }
                (Disk::Unreadable, _) => {
                    let files: Vec<String> = request.changes.iter().map(|c| c.path.clone()).collect();
                    Err(Stopped::at(unknown_write(&files, false)))
                }
                // A journal that is still open may be carried out later: nobody may say nothing is written.
                (Disk::Open | Disk::Nothing, WritebackError::Unfinished { not_restored, .. }) => {
                    Err(Stopped::at(unfinished_stuck(id, &place.held(id, not_restored))))
                }
                (Disk::Open, _) => Err(Stopped::at(unfinished_half(id, &place.half_done(id)))),
                (_, WritebackError::Io { error, .. }) => {
                    // A file taken away in the middle: looked at again from the start, it is a conflict.
                    let gone = error.kind() == io::ErrorKind::NotFound;
                    let stopped = given_way(place, id, failed(format!("磁盘报错：{error}。{AGAIN}")));
                    // What the user has to look at first, the next try could write over.
                    let again = gone && !stopped.theirs.has_to_be_seen();
                    Err(Stopped { again, ..stopped })
                }
                _ => Err(given_way(place, id, failed(AGAIN))),
            }
        }
    }
}

/// Writes the result of `run` into the user's folder and moves the copy to it. `run` is the stored run
/// (or a snapshot of it) with its candidate; with `overwrite` the member's version replaces the ones the
/// user was shown as conflicts, as long as they are still what was shown. `stopped` is asked once the
/// project's lock is there, and only that once: its answer may be the leave to go on.
pub async fn land(state: &Shared, integration: &RunIntegration, run: &Value, overwrite: bool, stopped: impl FnOnce() -> bool) -> Landing {
    let hold = match work::hold(state, text(run, "workspaceKey")).await {
        Ok(Some(hold)) if hold.is_of(run) => hold,
        Ok(_) => return Landing::Waiting(not_begun(run, format!("{AWAY}；或者它已经不是本地文件夹项目了。"))),
        Err(why) => return Landing::Waiting(not_begun(run, why)),
    };
    let earlier = &run["writeBack"];
    if stopped() {
        // Whatever an earlier try left in the folder is still to be ended, or to be taken back by the user.
        if ["writing", "unfinished", "written"].contains(&text(earlier, "state")) {
            return Landing::Waiting(not_begun(run, "本轮已取消。"));
        }
        return Landing::Waiting(still(&Theirs::of(earlier), EARLIER, waiting("stopped", format!("本轮已取消，{AS_BEFORE}"))));
    }
    let place = match Place::new(&state.data_dir, hold.project()) {
        Ok(place) => place,
        Err(why) => return Landing::Waiting(not_begun(run, why)),
    };
    let landed = landed(state, &place, integration, run, overwrite).await;
    // Journals may have been filed since those names were told.
    let earlier = Theirs::of(&place.refiled(earlier.clone()));
    match landed {
        Ok(record) => Landing::Done(place.refiled(record)),
        Err(record) => Landing::Waiting(still(&earlier, EARLIER, place.refiled(record))),
    }
}

async fn landed(state: &Shared, place: &Place, integration: &RunIntegration, run: &Value, overwrite: bool) -> Result<Value, Value> {
    let (from, to, run_id) = (text(run, "originalSha"), text(run, "candidateSha"), text(run, "runId"));
    if !is_full_sha(from) || !is_full_sha(to) || integration.original_head != from || integration.source_ref().await != to {
        return Err(not_begun(run, "成员交回的版本和复核过的对不上，请重新核对。"));
    }
    // The copy must still be where the run began, before anything is written.
    if let Err(error) = integration.assert_ready().await {
        logging::warn("LOCAL", "写回前核对没有通过", json!({ "run": run_id, "error": error.to_string() }));
        return Err(not_begun(run, "程序里保存的那一份和派工时不一样了，请重新核对。"));
    }
    let fates = settle::settle(place, &state.db, By::Run(run_id)).await.map_err(|why| not_begun(run, why))?.told(state);
    let earlier = place.refiled(run["writeBack"].clone());
    let id = text(&earlier, "id");
    // What the record says was written is never written a second time, whatever the user did since. Nor is what the
    // journal says: whether it could be filed, or be read a second time, has no part in that.
    let written_before = earlier["undo"].is_null()
        && (earlier["state"] == "written"
            || match fates.get(id) {
                Some(Fate::Forward(_)) => true,
                // In the folder, and not sure to stay there: not done yet.
                Some(Fate::Unsure { .. }) => false,
                _ => place.carried_out(id).is_some(),
            });
    let in_folder = written_before.then(|| {
        // Filed by the start already: that it was cut off is still said.
        let mut record = earlier.clone();
        if record["state"] != "written" {
            tell(&mut record, &place.theirs(id));
        }
        written(record, fates.contains_key(id) || earlier["completedAfterRestart"] == true)
    });
    // Its own first: whatever becomes of the others, this record leads to its journal, and to the undo.
    if in_folder.is_none() {
        let now = match fates.get(id).cloned().or_else(|| place.filed(id)) {
            Some(Fate::Stuck(left)) => Some(unfinished_stuck(id, &left)),
            Some(Fate::Broken(left)) => Some(unfinished_half(id, &left)),
            Some(Fate::Away(left)) => Some(unfinished_away(id, &left, false)),
            Some(Fate::Unsure { forward, theirs }) => Some(unsure_write(id, forward, &theirs, false)),
            Some(Fate::Unreadable) => Some(unknown_write(&[], false)),
            Some(Fate::Forward(_) | Fate::Back(_)) | None => None,
        };
        if let Some(now) = now {
            return Err(onto(earlier, now));
        }
    }
    if let Some(why) = settle::stuck(&fates) {
        let Some(mut record) = in_folder else {
            let theirs = if let Some(Fate::Back(theirs)) = fates.get(id) { theirs.clone() } else { Theirs::default() };
            return Err(still(&theirs, EARLIER, waiting("failed", format!("这次的成果没有写回。{why}"))));
        };
        record["message"] = json!(format!("{}但程序里保存的那一份还没有跟上：{why}{AGAIN}", text(&record, "message")));
        return Err(record);
    }
    let record = if let Some(record) = in_folder {
        record
    } else {
        // An earlier try of this run gave way to the user, just now, at the start or before: told with this one.
        let mut before = Theirs::of(&earlier);
        if ["writing", "unfinished"].contains(&text(&earlier, "state")) {
            before.add(place.theirs(id));
        }
        write(state, place, run, overwrite, &before).await.map_err(|record| still(&before, EARLIER, record))?
    };
    // Said before the copy moves: after a crash here only the copy is behind.
    let _ = store(&state.db, run_id, &record).await;
    if let (false, note) = integration.publish(to).await {
        logging::error("LOCAL", "写回之后内部副本没有跟上", json!({ "run": run_id, "error": note }));
        let mut record = record;
        record["message"] = json!(format!("{}但程序里保存的那一份没有跟上，还要再核对一次。{AGAIN}", text(&record, "message")));
        return Err(record);
    }
    let p = place.clone();
    let _ = blocking(move || prune(&p, util::now_ms())).await;
    Ok(record)
}

/// The record of a write-back that is in the folder.
pub(super) fn written(mut record: Value, later: bool) -> Value {
    record["state"] = json!("written");
    if let Some(record) = record.as_object_mut() {
        record.remove("notRestored");
        record.remove(GONE);
        record.remove(SEEN);
        record.remove(REST);
        record.remove(ENDED);
    }
    if later {
        record["completedAfterRestart"] = json!(true);
        record["message"] = json!(format!("上次写回被中断，现在已经接着做完。{}", text(&record, "done")));
    } else {
        record["message"] = record["done"].clone();
    }
    record
}

/// The tries of one click, one after the other. Whatever each of them did is told by the end of the last.
struct Tries {
    plan: std::sync::Arc<Plan>,
    /// What is said when it is written.
    done: String,
    record: Value,
    /// What the tries before this one did, those of earlier clicks too. It is on the record from the start, in
    /// case the power goes.
    before: Theirs,
    count: u32,
}

impl Tries {
    /// The id of the next one, which is on the record then.
    fn begin(&mut self, place: &Place) -> String {
        self.count += 1;
        let id = new_id(WRITE);
        self.before.list(&mut self.record);
        self.record["id"] = json!(if self.plan.changes.is_empty() { "" } else { &id });
        let kept = (!self.plan.mine.is_empty()).then(|| place.replaced().join(&id).to_string_lossy().into_owned());
        self.record["replaced"] = json!(kept);
        self.record["done"] = json!(match &kept {
            Some(dir) => format!("{}被换下来的你的版本存在“{dir}”，撤销这次写回也能恢复。", self.done),
            None => self.done.clone(),
        });
        id
    }

    /// What the try `id` came to; `None`: there is to be another one.
    fn end(&mut self, came: Result<Result<(), Stopped>, String>) -> Option<Result<(), Value>> {
        let said = match came {
            Ok(Ok(())) => return Some(Ok(())),
            Ok(Err(stopped)) if stopped.again && self.count < 3 => {
                self.before.add(*stopped.theirs);
                return None;
            }
            Ok(Err(stopped)) if stopped.record["state"] == "unfinished" => onto(self.record.clone(), stopped.record),
            Ok(Err(stopped)) => stopped.record,
            Err(_) => onto(self.record.clone(), unknown_write(&[], false)),
        };
        Some(Err(still(&self.before, EARLIER, said)))
    }
}

/// `before`: what earlier tries of this run left to the user.
async fn write(state: &Shared, place: &Place, run: &Value, overwrite: bool, before: &Theirs) -> Result<Value, Value> {
    let (from, to, run_id) = (text(run, "originalSha"), text(run, "candidateSha"), text(run, "runId"));
    // A look into another folder could even find the result there already.
    let (p, away) = (place.clone(), || failed(format!("{AWAY}。放回去以后，{AGAIN}")));
    if !blocking(move || p.folder_there()).await.map_err(failed)? {
        return Err(away());
    }
    let mirror = place.area().map_err(failed)?.mirror();
    let git = |e: MirrorError| failed(told(e));
    let changes = out::changes(&mirror, from, to).await.map_err(git)?;
    let unwritable: Vec<Refusal> = changes
        .iter()
        .filter_map(|c| match c.after.as_ref()?.0 {
            MODE_LINK => Some(Refusal { path: c.rel.clone(), reason: RefusalReason::SymlinkMode }),
            MODE_SUBMODULE => Some(Refusal { path: c.rel.clone(), reason: RefusalReason::Submodule }),
            _ => None,
        })
        .collect();
    if !unwritable.is_empty() {
        return Err(refusals(&unwritable));
    }
    let mine: Mine = if overwrite {
        let shown = run["writeBack"]["conflicts"].as_array().cloned().unwrap_or_default();
        shown.iter().map(|c| (text(c, "path").to_string(), c["hash"].as_str().map(str::to_string))).collect()
    } else {
        Mine::new()
    };
    // Looked for before anything is written: the copy is what the user approved.
    let own: BTreeSet<String> = changes.iter().map(|c| c.rel.clone()).collect();
    let (data_dir, project) = (state.data_dir.clone(), place.project.clone());
    let runtime = tokio::runtime::Handle::current();
    let look = blocking(move || runtime.block_on(jobs::drifted(&data_dir, &project, &AtomicBool::new(false)))).await.map_err(failed)?;
    let elsewhere = match look {
        Ok(files) => Some(files.into_iter().filter(|f| !own.contains(f)).collect::<Vec<_>>()),
        Err(error) => {
            logging::warn("LOCAL", "没能核对用户同期的改动", json!({ "project": place.project.id, "error": error.to_string() }));
            None
        }
    };
    let root = place.project.root_path.clone();
    let stays = out::files(&mirror, to).await.map_err(git)?;
    let changes = blocking(move || still_to_write(&root, changes, stays)).await.map_err(failed)?.map_err(|found| refusals(&found))?;

    let area = place.area().map_err(failed)?;
    let blobs: BTreeSet<String> = changes.iter().filter_map(|c| c.after.as_ref()).map(|(_, blob)| blob.clone()).collect();
    let plan = Plan {
        contents: out::export(&area, &blobs).await.map_err(git)?,
        folders_before: out::folders(&mirror, from).await.map_err(git)?,
        folders_after: out::folders(&mirror, to).await.map_err(git)?,
        changes,
        mine,
    };
    let done = [summary(&plan.changes), elsewhere_text(elsewhere.as_deref())].concat();
    let mut record = waiting("writing", String::new());
    record["files"] = listed(&plan.changes);
    record["fileCount"] = json!(plan.changes.len());
    record["userChangedElsewhere"] = elsewhere.as_ref().map_or(Value::Null, |e| json!(e.iter().take(LISTED).collect::<Vec<_>>()));
    let plan = std::sync::Arc::new(plan);
    let mut tries = Tries { plan: plan.clone(), done, record, before: before.clone(), count: 0 };
    let result = loop {
        let id = tries.begin(place);
        // First on the run, so that a restart knows whose journal it finds.
        if let Err(why) = store(&state.db, run_id, &tries.record).await {
            let why = failed(format!("没法先记下这次写回：{why}。{AGAIN}"));
            break Err(still(&tries.before, EARLIER, why));
        }
        let (at, p, now) = (id.clone(), place.clone(), plan.clone());
        let came = blocking(move || carry_out(&at, &p, &now)).await;
        if let Some(end) = tries.end(came) {
            break end.map(|()| id);
        }
    };
    if let Err(error) = out::drop_export(&area) {
        logging::warn("LOCAL", "写回用的临时文件没有删掉", json!({ "project": place.project.id, "error": error.to_string() }));
    }
    let id = result?;
    let mut record = tries.record;
    // First: what is told after that names places in it.
    place.put_away(&id);
    tell(&mut record, &place.theirs(&id));
    logging::info(
        "LOCAL",
        "已写回用户文件夹",
        json!({ "project": place.project.id, "run": run_id, "id": id, "files": plan.changes.len(), "overwrite": overwrite }),
    );
    Ok(written(record, false))
}

#[cfg(test)]
#[path = "publish_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "receipt_tests.rs"]
mod receipt_tests;
