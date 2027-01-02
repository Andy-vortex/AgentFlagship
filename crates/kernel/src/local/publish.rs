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

use serde_json::{Value, json};

use super::conflict_view::PreparedOverwrite;
use super::held::{CAUSES, CODE, ERROR, GONE, REST, SEEN, WHY, cause, denied, disk_error, locked_copy};
pub(super) use super::held::{Held, Seen};
use super::journal::{self, End, JournalState, Mark, Now, OpKind, OpStatus, Phase};
use super::lost::INSTEAD_OF;
use super::mirror::out::{self, Recorded};
use super::mirror::{Area, MirrorError};
use super::names::twins;
use super::over::{Disk, ENDED, SET_ASIDE, unknown_write, unsure_write};
use super::receipt::{About, NOTES, Note, PUT_BACK, put_back_words};
pub(super) use super::receipt::{EARLIER, Theirs, still};
use super::recognize::{self, Meant, Recognized, Stranger, recognize};
use super::registry::{self, LocalProject};
use super::said;
use super::scan::Native;
use super::settle::{self, By};
use super::stranger::{ASK_FOLDER, not_known, unfinished_away, unfinished_stranger};
use super::undo::DOUBT;
use super::work;
use super::writeback::{
    Change, Conflict, ConflictReason, MODE_EXEC, MODE_FILE, MODE_LINK, MODE_SUBMODULE, Outcome, Refusal, RefusalReason, Request, TMP_PREFIX,
};
use super::writeback::{WritebackError, Writer, half_written, is_unsafe_path, prune as prune_folders, volume_ignores_case};
use super::{drift, files, jobs};
use crate::orchestrator::git_run::{GitError, RunIntegration, is_full_sha};
use crate::orchestrator::runs;
use crate::orchestrator::still_allowed::NotAllowed;
use crate::server::Shared;
use crate::{db::Db, logging, util};

pub(super) const JOURNAL: &str = "journal";
pub(super) const HISTORY: &str = "history";
pub(super) const REPLACED: &str = "replaced";
/// Undone at most this many write-backs back, or this long ago (ruling D9).
const KEPT: usize = 20;
pub(super) const KEPT_MS: i64 = 30 * 24 * 60 * 60 * 1000;
pub(super) const LISTED: usize = 500;
pub(super) const WRITE: &str = "wb-";
pub(super) const UNDO: &str = "un-";

/// On an undo that is done: the copy has no commit of it yet, so nothing planned on the copy as it is may
/// start (`Hold::continues`). The next sync makes the commit first (`undo::catch_up`).
pub const COPY_BEHIND: &str = "copyBehind";
/// On an undo that a start carried through: the session is not told yet (`undo::record_after_restart`).
pub const UNTOLD: &str = "untold";

/// How a write-back ended, with what is stored on the run (`writeBack`).
#[derive(Debug)]
pub enum Landing {
    /// In the user's folder and in the copy.
    Done(Value),
    /// The user has to decide or try again; the record says what is where.
    Waiting(Value),
    /// Not allowed any more when the project's lock was there: this try touched nothing.
    NotAllowed(NotAllowed),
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
        Place::at(base, project)
    }

    pub fn at(base: PathBuf, project: &LocalProject) -> Result<Place, String> {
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
        if journal::is_recognized_anew(&dir) {
            theirs.notes.push(Note::of(About::RecognizedAnew, String::new(), Some(dir.join("pre"))));
        }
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
            theirs.notes.extend(strays.map(|name| Note::of(About::Stray, name.clone(), None)));
            if let Some(name) = end.as_ref().and_then(|end| end.taken_along.as_ref()) {
                theirs.notes.push(Note::of(About::TakenAlong, rel(), Some(PathBuf::from(name))));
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
            let locked = end.locked.as_deref().map(mine);
            let note = |about: About, at: Option<PathBuf>| Note::of(about, rel(), at);
            let mut named = true;
            match end.now {
                Now::New if op.mark == Some(Mark::Lost) => {
                    theirs.notes.push(note(About::Member, None));
                    named = false;
                }
                Now::Absent if gone && old.is_none() && locked.is_none() => {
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
                theirs.notes.push(match (old, locked) {
                    (Some(old), _) => note(About::Backup, Some(old)),
                    (None, Some(locked)) => Note { code: end.locked_code, ..note(About::Locked, Some(locked)) },
                    (None, None) => note(without, None),
                });
            }
        }
        if forward {
            return Fate::Forward(theirs);
        }
        for probe in &journal.probes {
            let names =
                [&probe.src, &probe.dst].map(|name| if probe.dir.is_empty() { name.clone() } else { format!("{}/{name}", probe.dir) });
            theirs.notes.extend(names.map(|rel| Note::of(About::Stray, rel, None)));
        }
        let folders = journal.created_dirs.iter().filter(|dir| target(&self.project.root_path, dir).is_dir());
        theirs.notes.extend(folders.map(|dir| Note::of(About::Folder, dir.clone(), None)));
        Fate::Back(theirs)
    }

    /// What is known now of the files of the open journal `id`, of which `files` could not be ended.
    pub fn held(&self, id: &str, files: Vec<String>) -> Held {
        let dir = self.journal().join(id);
        let Ok(mut journal) = journal::read(&dir) else { return Held { files, ..Held::default() } };
        let ends = writer(&self.project.root_path).look_again(&dir, &mut journal);
        let seen = journal.ops.iter().zip(ends).map(|(op, mut end)| {
            for copy in [&mut end.copy, &mut end.locked].into_iter().flatten() {
                *copy = copy.split('/').fold(dir.clone(), |p, part| p.join(part)).to_string_lossy().into_owned();
            }
            Seen { path: op.path.clone(), was: op.old_hash.is_some(), end }
        });
        let gone = gone(&journal);
        let copies = |op: &journal::JournalOp| [&op.post, &op.pre].into_iter().flatten().map(|rel| target(&dir, rel)).collect::<Vec<_>>();
        let why = |op: &journal::JournalOp| {
            let copies = copies(op).into_iter();
            if files.contains(&op.path) { cause(&journal.root, &op.path, copies) } else { locked_copy(&op.path, copies) }
        };
        let causes = journal.ops.iter().filter_map(why).collect();
        let new_there = |seen: &Seen| !seen.was && parents(&seen.path).any(|above| gone.iter().any(|dir| dir == above));
        let changed = |seen: &Seen| seen.end.now != Now::Old && (seen.was || matches!(seen.end.now, Now::New | Now::Other));
        let (seen, as_before): (Vec<Seen>, Vec<Seen>) =
            seen.partition(|seen| files.contains(&seen.path) || changed(seen) || new_there(seen));
        let rest = as_before.iter().any(|seen| seen.end.now == Now::Old);
        Held { files, gone, seen, rest, causes, error: None, code: None, undo: id.starts_with(UNDO) }
    }

    /// What the journal `id`, which is open, may have half written: both what the journal has begun and
    /// anything on disk that is not back (or out of sight).
    pub fn half_done(&self, id: &str) -> Held {
        let half = journal::read(&self.journal().join(id)).map(|journal| half_written(&journal)).unwrap_or_default();
        let held = self.held(id, half);
        let before = held.files.len();
        let mut files = held.files;
        for seen in &held.seen {
            let not_back = matches!(seen.end.now, Now::New | Now::Unreadable)
                || seen.was && matches!(seen.end.now, Now::Absent | Now::Unseen)
                || !seen.was && seen.end.now == Now::Unseen && !seen.end.untouched;
            if not_back && !files.contains(&seen.path) {
                files.push(seen.path.clone());
            }
        }
        if files.len() == before { Held { files, ..held } } else { self.held(id, files) }
    }

    /// What lies beside `files` in the user's folder under the name that a file has while it is replaced: for when no
    /// journal says whose they are.
    pub fn set_aside(&self, files: &[String]) -> Vec<String> {
        if !self.folder_there() {
            return Vec::new();
        }
        let dirs: BTreeSet<&str> = files.iter().map(|rel| parents(rel).last().unwrap_or_default()).collect();
        let mut all = Vec::new();
        for dir in dirs {
            let at = if dir.is_empty() { self.project.root_path.clone() } else { target(&self.project.root_path, dir) };
            for entry in fs::read_dir(at).into_iter().flatten().flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                if name.starts_with(TMP_PREFIX) && name.ends_with(".old") {
                    all.push(if dir.is_empty() { name } else { format!("{dir}/{name}") });
                }
            }
        }
        all
    }

    /// [`unknown_write`] of the write-back on `record`.
    pub fn unknown(&self, record: &Value, given_up: bool) -> Value {
        let files = files_of(record);
        unknown_write(&files, &self.set_aside(&files), given_up)
    }

    /// What the user did to the files of `id` while it was carried out, once it is over.
    pub fn theirs(&self, id: &str) -> Theirs {
        match self.filed(id) {
            Some(Fate::Forward(theirs) | Fate::Back(theirs)) => theirs,
            // Nobody may keep silent about that.
            Some(_) => Theirs { notes: vec![Note::of(About::Unread, String::new(), None)], ..Theirs::default() },
            None => Theirs::default(),
        }
    }

    /// The records that were carried out, by their ids: of write-backs and of undos.
    pub fn all_carried_out(&self) -> Result<Vec<journal::Journal>, String> {
        let mut ids = BTreeSet::new();
        for dir in [self.base.join(HISTORY), self.journal()] {
            let entries = match std::fs::read_dir(dir) {
                Err(e) if journal::is_absent(&e) => continue,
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
    match error {
        MirrorError::GitSilent { silent, .. } => format!("{silent}，没能读到程序里保存的那一份，请再试一次。"),
        error => format!("程序里保存的那一份出了问题：{error}。"),
    }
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

/// Without these folders the journal cannot be ended. A folder the write-back makes itself is none of them.
fn gone(journal: &journal::Journal) -> Vec<String> {
    if !registry::in_place(&journal.root) || !recognize::is_the_one(&journal.root, journal.root_identity.as_deref()) {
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
    /// The same with another folder at its place, or one that nobody can tell to be the one it was.
    Stranger(Stranger, Vec<String>),
    /// Nobody can tell now what became of it.
    Unreadable,
}

/// [`settle_journals_with`] for the tests of the journals alone.
#[cfg(test)]
pub(super) fn settle_journals(place: &Place, wanted: &HashSet<String>) -> Result<HashMap<String, Fate>, String> {
    settle_journals_with(Ok(&Recognized::unasked()), place, wanted, &HashSet::new())
}

/// Ends what an earlier write-back or undo of this project left open, and files what is over. A
/// write-back goes on only when it is `wanted`; any other is taken back, and an undo is always carried
/// through. Only for `settle.rs`, which knows what the runs say, under the project's lock.
/// Every open journal in `paused` is left untouched (neither carried forward nor rolled back), and all of them are
/// without a folder that is `known`.
pub(super) fn settle_journals_with(
    known: Result<&Recognized, Stranger>,
    place: &Place,
    wanted: &HashSet<String>,
    paused: &HashSet<String>,
) -> Result<HashMap<String, Fate>, String> {
    let root = place.journal();
    let (mut fates, mut sure) = (HashMap::new(), HashSet::new());
    let goes_on = |id: &str| id.starts_with(UNDO) || wanted.contains(id);
    let unseen = |why: String| {
        logging::error("LOCAL", "没法查看写回日志", json!({ "project": place.project.id, "error": why }));
        "没法查看上一次写回的记录，请重试。".to_string()
    };
    let each = writer(&place.project.root_path)
        .recover_each_unless(known, &root, goes_on, |id| paused.contains(id))
        .map_err(|e| unseen(format!("{e:?}")))?;
    for (id, result) in each {
        let fate = match result {
            Ok(done) if !done.not_restored.is_empty() => {
                let left = place.held(&id, done.not_restored);
                match done.error {
                    Some(error) => Fate::Broken(left.broken(Some(&error))),
                    None => Fate::Stuck(Held { code: done.refused, ..left }),
                }
            }
            // Over: what it came to is in its journal, see below. This is for one that cannot be read there.
            Ok(_) => {
                sure.insert(id.clone());
                Fate::Unreadable
            }
            Err(WritebackError::Elsewhere(half)) => {
                logging::warn("LOCAL", "用户的文件夹不在原来的位置，没做完的写回没有动", json!({ "project": place.project.id, "id": id }));
                Fate::Away(half)
            }
            Err(WritebackError::Stranger(why, half)) => Fate::Stranger(why, half),
            Err(error) => {
                logging::error(
                    "LOCAL",
                    "写回日志没有处理完",
                    json!({ "project": place.project.id, "id": id, "error": format!("{error:?}") }),
                );
                let unreadable = matches!(&error, WritebackError::Journal(why) if why == super::writeback::UNREADABLE);
                match journal::read(&root.join(&id)) {
                    Ok(journal) if journal.is_open() && !unreadable => {
                        let error = if let WritebackError::Io { error, .. } = &error { Some(error) } else { None };
                        Fate::Broken(place.half_done(&id).broken(error))
                    }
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
        if paused.contains(&id) {
            continue;
        }
        match journal::read(&entry.path()) {
            Ok(journal) if !super::writeback::is_sound(&journal) => {
                fates.entry(id).or_insert(Fate::Unreadable);
            }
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
    let all: Vec<String> = paths.into_iter().map(said::name).collect();
    let shown = all.iter().take(8).cloned().collect::<Vec<_>>().join("、");
    if all.len() > 8 { format!("{shown} 等 {} 个文件", all.len()) } else { shown }
}

/// Every one of them: files the user has to look after themself.
pub(super) fn every(paths: &[String]) -> String {
    paths.iter().map(|p| said::name(p)).collect::<Vec<_>>().join("、")
}

fn conflict_text(reason: &ConflictReason) -> String {
    match reason {
        ConflictReason::Changed | ConflictReason::ChangedBeforeRename => "你也改了它".into(),
        // Not that the user made it now: it may be one that the import left out, unread or too large.
        ConflictReason::AlreadyExists => "你的文件夹里已经有同名的文件，成员没有拿到它（你后来放进去的，或者导入时没有纳入）".into(),
        ConflictReason::Missing => "你已经把它删掉或改名了".into(),
        ConflictReason::ParentMissing(dir) => format!("它所在的文件夹“{}”已经不在了", said::name(dir)),
        ConflictReason::ParentIsFile(dir) => format!("“{}”现在不是文件夹了", said::name(dir)),
        ConflictReason::ReadOnly => "它是只读的，请先去掉只读".into(),
        ConflictReason::HardLinked => "它和别处的文件是同一份（硬链接），写它会连带改到那边".into(),
    }
}

pub(super) fn refusal_text(path: &str, reason: &RefusalReason) -> String {
    match reason {
        RefusalReason::SymlinkMode => "成员新建的是链接，链接不写回".into(),
        RefusalReason::Submodule => "成员放进来的是另一个 Git 仓库，不写回".into(),
        RefusalReason::Sensitive => "名字像密钥或隐私文件，不写回".into(),
        RefusalReason::Link => "这个位置现在是链接，不顺着链接写".into(),
        RefusalReason::OutsideRoot => "这个位置现在通向文件夹外面".into(),
        RefusalReason::Elsewhere => AWAY.into(),
        RefusalReason::NotRegularFile => "这个位置现在不是普通文件".into(),
        RefusalReason::CaseCollision(other) if path.to_lowercase() == other.to_lowercase() => {
            format!("和“{}”只差大小写，在这个磁盘上会互相覆盖", said::name(other))
        }
        RefusalReason::CaseCollision(other) => format!("和“{}”是同一个名字的两种写法，在这个磁盘上是同一个文件", said::name(other)),
        RefusalReason::UnsafePath => "这个文件名在这台电脑上不能用".into(),
        RefusalReason::HardLinksUnsupported { message, .. } => message.clone(),
        RefusalReason::BadMode
        | RefusalReason::Duplicate
        | RefusalReason::SourceMismatch
        | RefusalReason::JournalIdExists
        | RefusalReason::BadRequest(_) => "写回前的核对没有通过".into(),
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

fn summary_with_kept(changes: &[Recorded], keep_mine: &[String]) -> String {
    if keep_mine.is_empty() {
        return summary(changes);
    }
    let kept_names = names(keep_mine.iter().map(String::as_str));
    if changes.is_empty() {
        return format!(
            "这些文件按你的选择保留了你的版本，成员的改动没有写进去，这次没有改动你的文件夹（共保留 {} 个）：{}。",
            keep_mine.len(),
            kept_names
        );
    }
    format!("{}以下 {} 个冲突文件按你的选择保留了你的版本，成员的改动没有写进去：{}。", summary(changes), keep_mine.len(), kept_names)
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
pub(super) const AS_BEFORE: &str = "没有写回，你的文件夹保持原样。";
pub const AGAIN: &str = "请在恢复区点“写回文件夹”再试。";

/// Nothing was written because of these files, which could not be read or moved.
fn held_up(root: &Path, busy: Vec<String>, code: Option<i32>) -> Value {
    let (denied_msg, denied_files, open, code) = denied(root, &busy, code, "处理好以后，再在恢复区点“写回文件夹”。");
    let open_names = every(&open);
    let close = if cfg!(windows) && code == Some(303) {
        format!("系统还没放开“{open_names}”，请稍后再在恢复区点“写回文件夹”。{}", said::sentence(code))
    } else {
        format!("“{open_names}”正被其他程序打开，请关掉后在恢复区点“写回文件夹”。{}", said::sentence(code))
    };
    if !denied_msg.is_empty() {
        let mut record = failed(if open.is_empty() { denied_msg } else { format!("{denied_msg}{close}") });
        record["denied"] = json!(denied_files.iter().take(LISTED).collect::<Vec<_>>());
        if !open.is_empty() {
            record["busy"] = json!(open.iter().take(LISTED).collect::<Vec<_>>());
        }
        return record;
    }
    let mut record = waiting("busy", format!("{AS_BEFORE}{close}"));
    record["busy"] = json!(open.iter().take(LISTED).collect::<Vec<_>>());
    record
}

pub(super) fn waiting(state: &str, message: String) -> Value {
    json!({ "state": state, "at": util::now_ms(), "message": message })
}

pub(super) fn failed(why: impl std::fmt::Display) -> Value {
    waiting("failed", format!("{AS_BEFORE}{why}"))
}

/// Whether a single conflict row allows using the member's version; legacy rows without
/// `canUseMember` fall back to the top-level `canOverwrite` flag.
pub(crate) fn row_can_use_member(write_back: &Value, row: &Value) -> bool {
    row["canUseMember"].as_bool().unwrap_or_else(|| write_back["canOverwrite"] == true)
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
        for key in [
            "rescuedFiles",
            "lost",
            "fromBackup",
            "leftFiles",
            PUT_BACK,
            GONE,
            SEEN,
            REST,
            CAUSES,
            ERROR,
            CODE,
            WHY,
            ENDED,
            NOTES,
            SET_ASIDE,
        ] {
            out.remove(key);
        }
    }
    if let Some(undo) = out.get_mut("undo").and_then(Value::as_object_mut) {
        undo.remove(COPY_BEHIND);
        undo.remove(UNTOLD);
        undo.remove(INSTEAD_OF);
        undo.remove(DOUBT);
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
    // One whose journal is gone or damaged is there as well: the click says what is the matter with it.
    let there = |dir: &str| mirror.parent().is_some_and(|base| base.join(dir).join(text(record, "id")).is_dir());
    // An undo that is not over can always be tried again: that is the way out of it.
    known && (there(HISTORY) || there(JOURNAL) || record["undo"]["state"] == "writing")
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

pub(super) fn target(root: &Path, rel: &str) -> PathBuf {
    rel.split('/').fold(root.to_path_buf(), |p, part| p.join(part))
}

pub(super) fn parents(rel: &str) -> impl Iterator<Item = &str> {
    rel.match_indices('/').map(|(at, _)| &rel[..at])
}

/// The mode of the user's file as git would record it.
fn mode_now(path: &Path) -> u32 {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if fs::symlink_metadata(path).is_ok_and(|m| m.permissions().mode() & 0o111 != 0) {
            return MODE_EXEC;
        }
    }
    let _ = path;
    MODE_FILE
}

/// The member did not change whether the file can be run. What the copy has of that may be older than the file: a sync
/// takes nothing in when only the permissions changed.
fn mode_stays(change: &Recorded) -> bool {
    let of = |side: &Option<(u32, String)>| side.as_ref().map(|(mode, _)| *mode).filter(|mode| [MODE_FILE, MODE_EXEC].contains(mode));
    of(&change.before).is_some() && of(&change.before) == of(&change.after)
}

/// The folder has this result already: written by an earlier try, or the user made the same change.
fn already_there(root: &Path, change: &Recorded) -> bool {
    let path = target(root, &change.rel);
    if drift::behind_a_link(root, &change.rel) {
        return false;
    }
    match (&change.after, drift::blob_of(&path, &Native)) {
        (None, Ok(None)) => true,
        (Some((mode, blob)), Ok(Some(now))) => now == *blob && (!cfg!(unix) || mode_stays(change) || mode_now(&path) == *mode),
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
    all_changes: Vec<Recorded>,
    contents: BTreeMap<String, PathBuf>,
    folders_before: BTreeSet<String>,
    folders_after: BTreeSet<String>,
    mine: Mine,
    keep_mine: Vec<String>,
}

#[path = "publish_look.rs"]
pub(crate) mod publish_look;

/// When an `overwrite` attempt is aborted for conflicts, recompute the full conflict list as if
/// no decisions (`mine` / `keep_mine`) had been supplied, via [`Writer::look_only`].
fn full_conflicts(id: &str, place: &Place, plan: &Plan, found: &[Conflict]) -> Result<Vec<Conflict>, Stopped> {
    publish_look::full_conflicts(id, place, plan, found, &writer(&place.project.root_path))
}

impl Plan {
    /// True iff at least one file in `changes` will have an existing user version backed up into `replaced/`.
    fn will_replace(&self, root: &Path) -> bool {
        self.changes.iter().any(|c| {
            let Some(Some(hash)) = self.mine.get(&c.rel) else { return false };
            let old = Some((mode_now(&target(root, &c.rel)), hash.clone()));
            let after = c.after.clone().map(|(mode, blob)| (old.as_ref().filter(|_| mode_stays(c)).map_or(mode, |(now, _)| *now), blob));
            match (&old, &after) {
                (Some(_), None) => true,
                (Some((_, a)), Some((_, b))) if a != b => true,
                _ => false,
            }
        })
    }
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
        // Whether it can be run is as the user has it, unless the member changed that.
        let after = c.after.clone().map(|(mode, blob)| (old.as_ref().filter(|_| mode_stays(c)).map_or(mode, |(now, _)| *now), blob));
        let kind = match (&old, &after) {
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
            new_mode: after.map(|(m, _)| m),
            new_source: source,
            traits: Default::default(),
            kind,
        });
    }
    let keep_ancestors: BTreeSet<&str> = plan.keep_mine.iter().flat_map(|rel| parents(rel)).collect();
    let mut prune_dirs: Vec<String> =
        plan.folders_before.difference(&plan.folders_after).filter(|dir| !keep_ancestors.contains(dir.as_str())).cloned().collect();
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

/// The files of the write-back on `record`, see [`listed`].
pub(super) fn files_of(record: &Value) -> Vec<String> {
    record["files"].as_array().into_iter().flatten().map(|file| text(file, "path").to_string()).collect()
}

fn listed(changes: &[Recorded]) -> Value {
    let kind = |c: &Recorded| match (&c.before, &c.after) {
        (None, _) => "added",
        (_, None) => "deleted",
        _ => "modified",
    };
    changes.iter().take(LISTED).map(|c| json!({ "path": c.rel, "kind": kind(c) })).collect()
}

/// Recovery-panel button labels and per-file conflict option labels for local-folder conflict
/// actions, kept in sync with `packages/ui/src/components/RecoveryPanel.tsx` (`actionLabels` &
/// `actionText`) and `packages/ui/src/components/ConflictDecide.tsx` (`CHOICE_BADGE`).
pub(crate) const BTN_PUBLISH: &str = "写回文件夹";
pub(crate) const BTN_OVERWRITE: &str = "处理冲突的文件";
pub(crate) const BTN_END: &str = "保留现场并结束";
pub(super) const OPT_USE_MEMBER: &str = "用成员的";
pub(super) const OPT_KEEP_MINE: &str = "留我的";

pub(super) const SHOWN_IN_MESSAGE: usize = 20;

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
            json!({ "path": c.path, "text": conflict_text(&c.reason), "canUseMember": can, "hash": now.flatten() })
        })
        .collect();
    let mut lines: Vec<String> =
        rows.iter().take(SHOWN_IN_MESSAGE).map(|r| format!("- {}：{}", said::name(text(r, "path")), text(r, "text"))).collect();
    if rows.len() > SHOWN_IN_MESSAGE {
        lines.push(format!("……一共 {} 个文件，这里只列了前 {SHOWN_IN_MESSAGE} 个。", rows.len()));
    }
    let next = if all_can {
        format!(
            "可以在恢复区点“{BTN_OVERWRITE}”，逐份选“{OPT_USE_MEMBER}”还是“{OPT_KEEP_MINE}”（被换下的你的版本会先存一份，写回后也能在交付回执里撤销），或者核对后点“{BTN_PUBLISH}”再试，也可以点“{BTN_END}”。"
        )
    } else {
        format!(
            "可以在恢复区点“{BTN_OVERWRITE}”，逐份决定（其中不能改用成员版本的文件只能选“{OPT_KEEP_MINE}”；被换下的你的版本会先存一份，写回后也能在交付回执里撤销），也可以处理好后点“{BTN_PUBLISH}”再试，或者点“{BTN_END}”。"
        )
    };
    let mut record = waiting("conflict", format!("{AS_BEFORE}成员要改的这些文件，现在不能直接写：\n{}\n{next}", lines.join("\n")));
    record["id"] = json!(id);
    record["conflicts"] = json!(rows);
    record["canOverwrite"] = json!(all_can);
    record
}

fn refusals(found: &[Refusal]) -> Value {
    let mut lines: Vec<String> = found
        .iter()
        .take(SHOWN_IN_MESSAGE)
        .map(|r| {
            if r.path.is_empty() {
                format!("- {}", refusal_text(&r.path, &r.reason))
            } else {
                format!("- {}：{}", said::name(&r.path), refusal_text(&r.path, &r.reason))
            }
        })
        .collect();
    if found.len() > SHOWN_IN_MESSAGE {
        lines.push(format!("……一共 {} 个，这里只列了前 {SHOWN_IN_MESSAGE} 个。", found.len()));
    }
    logging::warn("LOCAL", "写回被拒绝", json!({ "refusals": found.iter().take(20).map(|r| format!("{r:?}")).collect::<Vec<_>>() }));
    waiting("refused", format!("{AS_BEFORE}这次的成果里有不能写回的内容：\n{}\n可以结束这一轮，换个说法重新派工。", lines.join("\n")))
}

/// `now` in place of what `record` said; what it said of the files stays for when they are written. The
/// user's own files are not named by `now`: see [`still`].
pub(super) fn onto(mut record: Value, now: Value) -> Value {
    Theirs::default().list(&mut record);
    if let (Some(record), Value::Object(now)) = (record.as_object_mut(), now) {
        for key in ["conflicts", "canOverwrite", "busy", "denied", ASK_FOLDER] {
            record.remove(key);
        }
        record.extend(now);
    }
    record
}

/// What the end of a run says in the session of the user's files, when there is anything to say.
pub fn said_of_theirs(record: &Value) -> Option<String> {
    let theirs = Theirs::of(record);
    (!theirs.is_empty()).then(|| theirs.words("写回"))
}

/// Files of a write-back that stopped, for whatever reason.
pub(super) fn half(left: &[String]) -> String {
    if left.is_empty() {
        return String::new();
    }
    format!("这些文件可能写了一半，或者已经是成员写的内容：{}。", every(left))
}

/// The same of an undo: what is in them may be the version from before the write-back, too.
pub(super) fn half_undone(left: &[String]) -> String {
    if left.is_empty() { String::new() } else { format!("这些文件可能只撤销了一半：{}。", every(left)) }
}

/// `which` says what is known of the files, all of them in `left`. The run still waits for the user: until it
/// is written or ended, a dispatch and a refresh are refused before they look at the journal (`work::busy`),
/// so nothing here may promise that they go on with it.
pub(super) fn unfinished(id: &str, which: &str, left: &Held, why: &str) -> Value {
    let mut record = waiting(
        "unfinished",
        format!(
            "写回中途出了问题，没有做完，过程都记下来了。{which}{AGAIN}程序会先把没做完的接着理好；重启本软件时也会。不想要这次的成果，就结束这一轮，程序会先把已经写进去的恢复成写回之前的内容。"
        ),
    );
    record["id"] = json!(id);
    record["notRestored"] = json!(left.files);
    record[GONE] = json!(left.gone);
    record[SEEN] = json!(left.seen);
    record[REST] = json!(left.rest);
    record[CAUSES] = json!(left.causes);
    record[ERROR] = json!(left.error);
    record[CODE] = json!(left.code);
    record[WHY] = json!(why);
    // In place of what was said before.
    record[ENDED] = Value::Null;
    record
}

pub(super) fn unfinished_stuck(id: &str, left: &Held) -> Value {
    unfinished(id, &left.words(), left, "stuck")
}

pub(super) fn unfinished_half(id: &str, left: &Held) -> Value {
    unfinished(id, &left.half_words(), left, "half")
}

/// What the program does with a half-written run that nobody wants any more.
pub(super) const TAKE_BACK: &str = "把写进去的恢复成写回之前的内容";

pub(crate) use super::over::{in_the_folder, paused_half};
pub use super::over::{is_half, not_allowed, not_begun};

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
fn carry_out(known: &Recognized, id: &str, place: &Place, plan: &Plan) -> Result<(), Stopped> {
    let root = &place.project.root_path;
    let request = request(id, place, plan);
    if request.changes.is_empty() {
        return Ok(());
    }
    let writer = writer(root);
    match writer.apply_in(known, &place.journal(), &request) {
        Ok(Outcome::Applied(_)) => Ok(()),
        Ok(Outcome::Conflicts(found)) => {
            let all = full_conflicts(id, place, plan, &found)?;
            Err(given_way(place, id, conflicts(root, id, &all)))
        }
        Ok(Outcome::Refused(found)) if found.iter().any(|r| r.reason == RefusalReason::Elsewhere) => {
            Err(Stopped::at(failed(format!("{AWAY}。放回去以后，{AGAIN}"))))
        }
        Ok(Outcome::Refused(found)) => Err(Stopped::at(refusals(&found))),
        Ok(Outcome::Busy { busy, not_restored }) if not_restored.is_empty() => {
            Err(given_way(place, id, held_up(root, busy, writer.refused())))
        }
        Ok(Outcome::Busy { not_restored, .. }) => Err(Stopped::at(unfinished_stuck(id, &place.held(id, not_restored)))),
        Err(error) => {
            logging::error("LOCAL", "写回出错", json!({ "project": place.project.id, "id": id, "error": format!("{error:?}") }));
            // The error says where it stopped, and the disk what it came to.
            let disk = place.after_error(id);
            match (disk, error) {
                (Disk::Over(Fate::Forward(_)), _) => {
                    prune_folders(known, &request);
                    Ok(())
                }
                (Disk::Over(Fate::Unsure { forward, theirs }), _) => Err(Stopped::at(unsure_write(id, forward, &theirs, false))),
                (Disk::Over(_), WritebackError::Unfinished { conflicts: found, .. }) if !found.is_empty() => {
                    let all = full_conflicts(id, place, plan, &found)?;
                    Err(given_way(place, id, conflicts(root, id, &all)))
                }
                (Disk::Unreadable, _) => {
                    let files: Vec<String> = request.changes.iter().map(|c| c.path.clone()).collect();
                    Err(Stopped::at(unknown_write(&files, &place.set_aside(&files), false)))
                }
                // A journal that is still open may be carried out later: nobody may say nothing is written.
                (Disk::Open | Disk::Nothing, WritebackError::Unfinished { not_restored, error, refused, .. }) => {
                    let left = Held { code: refused, ..place.held(id, not_restored) };
                    Err(Stopped::at(match error {
                        Some(error) => unfinished_half(id, &left.broken(Some(&error))),
                        None => unfinished_stuck(id, &left),
                    }))
                }
                (Disk::Open, _) => Err(Stopped::at(unfinished_half(id, &place.half_done(id)))),
                (_, WritebackError::Io { error, at, .. }) => {
                    let files: Vec<String> = request.changes.iter().map(|c| c.path.clone()).collect();
                    // A file taken away in the middle: looked at again from the start, it is a conflict.
                    let gone = error.kind() == io::ErrorKind::NotFound;
                    let stopped = given_way(place, id, failed(format!("{}{AGAIN}", disk_error(root, &files, at.as_deref(), error))));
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
/// (or a snapshot of it) with its candidate; with `overwrite` the verified per-file decisions (already
/// checked under `overwrite.hold`) control which conflicts are replaced and which are kept as the user's.
///
/// Both questions are asked once the project's lock is there, for which this may have waited for any time, and
/// only that once. `allowed`, a future that asks when it is awaited: whether the user and the organization still
/// let the result into the folder (`orchestrator::still_allowed`). Not asked of a result that is there already:
/// no file is written any more, and "not written" would be untrue. Then `stopped`: its answer may be the leave
/// to go on, after which a stop waits for the outcome, so nothing slow may come behind it.
pub async fn land(
    state: &Shared,
    integration: &RunIntegration,
    run: &Value,
    overwrite: Option<PreparedOverwrite>,
    allowed: impl std::future::Future<Output = Option<NotAllowed>>,
    stopped: impl FnOnce() -> bool,
) -> Landing {
    let (hold, mine, keep_mine) = match overwrite {
        Some(prep) if prep.hold.is_of(run) => (prep.hold, prep.mine, prep.keep_mine),
        Some(_) => return Landing::Waiting(not_begun(run, format!("{AWAY}；或者它已经不是本地文件夹项目了。"))),
        None => match work::hold_to_change(state, text(run, "workspaceKey")).await {
            Ok(Some(hold)) if hold.is_of(run) => (hold, Mine::new(), Vec::new()),
            Ok(_) => return Landing::Waiting(not_begun(run, format!("{AWAY}；或者它已经不是本地文件夹项目了。"))),
            Err(why) => return Landing::Waiting(not_begun(run, why)),
        },
    };
    #[cfg(test)]
    crate::orchestrator::still_allowed::hook::fire(state, text(run, "workspaceKey"), text(run, "runId")).await;
    let there = Place::new(&state.data_dir, hold.project()).is_ok_and(|place| in_the_folder(run, |id| place.carried_out(id).is_some()));
    if !there && let Some(refused) = allowed.await {
        return Landing::NotAllowed(refused);
    }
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
    let landed = landed(state, &place, integration, run, mine, keep_mine).await;
    // Journals may have been filed since those names were told.
    let earlier = Theirs::of(&place.refiled(earlier.clone()));
    match landed {
        Ok(record) => Landing::Done(place.refiled(record)),
        Err(record) => Landing::Waiting(still(&earlier, EARLIER, place.refiled(record))),
    }
}

async fn landed(
    state: &Shared,
    place: &Place,
    integration: &RunIntegration,
    run: &Value,
    mine: Mine,
    keep_mine: Vec<String>,
) -> Result<Value, Value> {
    let (from, to, run_id) = (text(run, "originalSha"), text(run, "candidateSha"), text(run, "runId"));
    if !is_full_sha(from) || !is_full_sha(to) || integration.original_head != from || integration.source_ref().await != to {
        return Err(not_begun(run, "成员交回的版本和复核过的对不上，请重新核对。"));
    }
    // The copy must still be where the run began, before anything is written.
    if let Err(error) = integration.assert_ready().await {
        logging::warn("LOCAL", "写回前核对没有通过", json!({ "run": run_id, "error": error.to_string() }));
        return Err(match error {
            GitError::NoAnswer(silent) => not_begun(run, format!("{silent}，没能核对程序里保存的那一份，请再试一次。")),
            _ => not_begun(run, "程序里保存的那一份和派工时不一样了，请重新核对。"),
        });
    }
    let settled = settle::settle(place, &state.db, By::Run(run_id)).await.map_err(|why| not_begun(run, why))?;
    let (paused_msg, own_paused) = (settled.paused_reason(), settled.paused(text(&run["writeBack"], "id")));
    let fates = settled.told(state);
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
            Some(Fate::Stranger(why, left)) => Some(unfinished_stranger(why, id, &left, false)),
            Some(Fate::Unsure { forward, theirs }) => Some(unsure_write(id, forward, &theirs, false)),
            Some(Fate::Unreadable) => Some(place.unknown(&earlier, false)),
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
    // Its own is half written and stays that: without its id nobody would find the journal again.
    if let (None, Some(why)) = (&in_folder, own_paused) {
        return Err(onto(earlier, waiting("unfinished", why)));
    }
    if let Some(why) = paused_msg {
        let Some(mut record) = in_folder else {
            let theirs = if let Some(Fate::Back(theirs)) = fates.get(id) { theirs.clone() } else { Theirs::default() };
            return Err(still(&theirs, EARLIER, waiting("failed", why)));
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
        write(state, place, run, mine, keep_mine, &before).await.map_err(|record| still(&before, EARLIER, record))?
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
        record.remove(ASK_FOLDER);
        for key in ["notRestored", "conflicts", "canOverwrite", "busy", "denied", GONE, SEEN, REST, CAUSES, ERROR, WHY, ENDED, SET_ASIDE] {
            record.remove(key);
        }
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
        let kept = self.plan.will_replace(&place.project.root_path).then(|| place.replaced().join(&id).to_string_lossy().into_owned());
        self.record["replaced"] = json!(kept);
        self.record["done"] = json!(match &kept {
            Some(dir) => format!("{}被换下来的你的版本存在“{dir}”，撤销这次写回也能恢复。", self.done),
            None => self.done.clone(),
        });
        id
    }

    /// What the try `id` came to; `None`: there is to be another one.
    fn end(&mut self, place: &Place, came: Result<Result<(), Stopped>, String>) -> Option<Result<(), Value>> {
        let said = match came {
            Ok(Ok(())) => return Some(Ok(())),
            Ok(Err(stopped)) if stopped.again && self.count < 3 => {
                self.before.add(*stopped.theirs);
                return None;
            }
            Ok(Err(stopped)) if stopped.record["state"] == "unfinished" => onto(self.record.clone(), stopped.record),
            Ok(Err(stopped)) => stopped.record,
            Err(_) => onto(self.record.clone(), place.unknown(&self.record, false)),
        };
        Some(Err(still(&self.before, EARLIER, said)))
    }
}

/// `before`: what earlier tries of this run left to the user.
async fn write(state: &Shared, place: &Place, run: &Value, mine: Mine, keep_mine: Vec<String>, before: &Theirs) -> Result<Value, Value> {
    let overwrite = !mine.is_empty() || !keep_mine.is_empty();
    let (from, to, run_id) = (text(run, "originalSha"), text(run, "candidateSha"), text(run, "runId"));
    // A look into another folder could even find the result there already.
    recognize(&state.db, place, Meant::Registered).await.map_err(not_known)?;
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
    let mut changes = blocking(move || still_to_write(&root, changes, stays)).await.map_err(failed)?.map_err(|found| refusals(&found))?;
    let all_changes = if overwrite { changes.clone() } else { Vec::new() };
    if !keep_mine.is_empty() {
        let keep_set: HashSet<&str> = keep_mine.iter().map(String::as_str).collect();
        changes.retain(|c| !keep_set.contains(c.rel.as_str()));
    }

    let area = place.area().map_err(failed)?;
    let blob_changes = if overwrite { &all_changes } else { &changes };
    let blobs: BTreeSet<String> = blob_changes.iter().filter_map(|c| c.after.as_ref()).map(|(_, blob)| blob.clone()).collect();
    let plan = Plan {
        contents: out::export(&area, &blobs).await.map_err(git)?,
        folders_before: out::folders(&mirror, from).await.map_err(git)?,
        folders_after: out::folders(&mirror, to).await.map_err(git)?,
        changes,
        all_changes,
        mine,
        keep_mine,
    };
    let done = [summary_with_kept(&plan.changes, &plan.keep_mine), elsewhere_text(elsewhere.as_deref())].concat();
    let mut record = waiting("writing", String::new());
    record["files"] = listed(&plan.changes);
    record["fileCount"] = json!(plan.changes.len());
    if !plan.keep_mine.is_empty() {
        record["keptByUser"] = json!(plan.keep_mine.iter().take(LISTED).collect::<Vec<_>>());
        record["keptByUserCount"] = json!(plan.keep_mine.len());
    }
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
        // Again, right before the first file: what came before this took its time.
        let known = match recognize(&state.db, place, Meant::Registered).await {
            Ok(known) => known,
            Err(why) => break Err(still(&tries.before, EARLIER, not_known(why))),
        };
        let (at, p, now) = (id.clone(), place.clone(), plan.clone());
        let came = blocking(move || carry_out(&known, &at, &p, &now)).await;
        if let Some(end) = tries.end(place, came) {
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

/// Whether write-back `id` of `project` was carried out in full on disk (filed or open journal).
pub(crate) fn is_carried_out(data_dir: &Path, project: &LocalProject, id: &str) -> bool {
    !id.is_empty() && Place::new(data_dir, project).is_ok_and(|place| place.carried_out(id).is_some())
}

#[cfg(test)]
#[path = "publish_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "receipt_tests.rs"]
mod receipt_tests;
