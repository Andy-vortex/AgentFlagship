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

use super::journal::{self, End, JournalState, Mark, Now, OpKind, OpStatus};
use super::mirror::out::{self, Recorded};
use super::mirror::{Area, MirrorError};
use super::registry::{self, LocalProject};
use super::scan::Native;
use super::settle::{self, By};
use super::work::{self, Hold};
use super::writeback::{Change, Conflict, ConflictReason, MODE_FILE, MODE_LINK, MODE_SUBMODULE, Outcome, Refusal, RefusalReason, Request};
use super::writeback::{WritebackError, Writer, half_written};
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
const WRITE: &str = "wb-";
pub(super) const UNDO: &str = "un-";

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

    /// The record of `id`, when it was carried out and can be taken back.
    pub fn carried_out(&self, id: &str) -> Option<journal::Journal> {
        let known = !id.is_empty() && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-');
        known.then(|| journal::read(&self.history(id)).ok()).flatten().filter(forward)
    }

    /// What became of `id`, when its record is filed already.
    pub fn filed(&self, id: &str) -> Option<Fate> {
        let known = !id.is_empty() && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-');
        let journal = known.then(|| journal::read(&self.history(id)).ok()).flatten()?;
        Some(self.ended(id, &journal))
    }

    /// What the journal of `id`, which is over, says it came to: by the last look at every file, which is in
    /// it, and nothing else. The names are read from the journal every time and never only passed on:
    /// whatever is cut off before they are told, they are still there.
    fn ended(&self, id: &str, journal: &journal::Journal) -> Fate {
        let mut theirs = Theirs::default();
        let mine = |rel: &str| rel.split('/').fold(self.history(id), |p, part| p.join(part));
        for op in &journal.ops {
            theirs.rescued.extend(op.rescued.iter().map(|rel| (op.path.clone(), mine(rel))));
            theirs.left.extend(op.left.iter().cloned());
        }
        let forward = forward(journal);
        let ends: Vec<Option<End>> = if forward || journal.ops.iter().all(|op| op.end.is_some()) {
            journal.ops.iter().map(|op| op.end.clone()).collect()
        } else {
            // From before there was a last look: now, then.
            let looked = writer(&self.project.root_path).look_again(&self.history(id), &mut journal.clone());
            looked.into_iter().map(Some).collect()
        };
        for (op, end) in journal.ops.iter().zip(ends) {
            let rel = || op.path.clone();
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
                    }
                }
            }
            if named && op.old_hash.is_some() {
                let without = if end.now == Now::Unseen { About::OnlyThere } else { About::NoBackup };
                theirs.notes.push(if old.is_some() { note(About::Backup, old) } else { note(without, None) });
            }
            if let Some(name) = &end.taken_along {
                theirs.notes.push(note(About::TakenAlong, Some(PathBuf::from(name))));
            }
        }
        if forward { Fate::Forward(theirs) } else { Fate::Back(theirs) }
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
        let seen = seen.filter(|seen| files.contains(&seen.path) || seen.was && seen.end.now != Now::Old || new_there(seen)).collect();
        Held { files, gone, seen, undo: id.starts_with(UNDO) }
    }

    /// What the journal `id`, which is open, may have half written.
    pub fn half_done(&self, id: &str) -> Held {
        let half = journal::read(&self.journal().join(id)).map(|journal| half_written(&journal)).unwrap_or_default();
        self.held(id, half)
    }

    /// What the user did to the files of `id` while it was carried out, once it is over; its journal goes
    /// to where the names say it is.
    pub fn theirs(&self, id: &str) -> Theirs {
        let dir = self.journal().join(id);
        let ended = match journal::read(&dir) {
            Ok(journal) if !journal.is_open() => Some(self.ended(id, &journal)),
            Ok(_) => None,
            Err(_) => self.filed(id),
        };
        match ended {
            Some(Fate::Forward(theirs) | Fate::Back(theirs)) => theirs,
            _ => Theirs::default(),
        }
    }

    pub fn file(&self, id: &str) -> Result<(), String> {
        journal::archive(&self.journal(), id, &self.base.join(HISTORY)).map(|_| ()).map_err(|e| e.to_string())
    }
}

fn forward(journal: &journal::Journal) -> bool {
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

/// What the user did to the files of a write-back or an undo while it was carried out. They are told of
/// every single one.
#[derive(Debug, Clone, Default, PartialEq)]
pub(super) struct Theirs {
    /// Files they changed meanwhile: left as they are.
    pub kept: Vec<String>,
    /// Copies of what had to make room, with the file each belongs to (empty: not known any more).
    pub rescued: Vec<(String, PathBuf)>,
    /// What was carried through wrote these: none of them is as an earlier try left it to the user.
    pub wrote: Vec<String>,
    /// Files that a power cut took, with their backup: there is nothing left of them.
    pub lost: Vec<String>,
    /// Files that were gone, and are there again as they were before the write-back.
    pub from_backup: Vec<String>,
    /// Temporary files that nobody may delete unasked, see `writeback::Recovered::left`.
    pub left: Vec<String>,
    /// What else there is to say of single files.
    pub notes: Vec<Note>,
}

/// One thing to say of one file.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(super) struct Note {
    pub about: About,
    pub rel: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<PathBuf>,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) enum About {
    /// Never touched, and not in its place now.
    Untouched,
    /// Seen to earlier, and not in its place now.
    Later,
    /// Never touched, and the same as the member's.
    Same,
    /// Still the member's, because the user's is lost.
    Member,
    /// `at` has the version from before.
    Backup,
    /// Nothing has it any more.
    NoBackup,
    /// The backup is gone, and the file itself cannot be looked at.
    OnlyThere,
    /// It may be under the name `at` in the folder that was taken away.
    TakenAlong,
}

/// The try before the one that is told of.
pub(super) const EARLIER: &str = "之前的写回";

impl Theirs {
    /// What `record` names. In a record that is not at work any more its message says the same names.
    pub fn of(record: &Value) -> Theirs {
        let all = |key: &str| record[key].as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_string);
        let mut files = all("rescuedFiles");
        Theirs {
            kept: all("kept").collect(),
            rescued: all("rescued").map(|at| (files.next().unwrap_or_default(), PathBuf::from(at))).collect(),
            wrote: Vec::new(),
            lost: all("lost").collect(),
            from_backup: all("fromBackup").collect(),
            left: all("leftFiles").collect(),
            notes: serde_json::from_value(record[NOTES].clone()).unwrap_or_default(),
        }
    }

    /// What `said` does not name.
    fn without(&self, said: &Theirs) -> Theirs {
        let told = |at: &PathBuf| said.rescued.iter().any(|(_, known)| known == at);
        let not_in = |all: &[String], said: &[String]| all.iter().filter(|rel| !said.contains(rel)).cloned().collect();
        Theirs {
            kept: not_in(&self.kept, &said.kept),
            rescued: self.rescued.iter().filter(|(_, at)| !told(at)).cloned().collect(),
            wrote: Vec::new(),
            lost: not_in(&self.lost, &said.lost),
            from_backup: not_in(&self.from_backup, &said.from_backup),
            left: not_in(&self.left, &said.left),
            notes: self.notes.iter().filter(|note| !said.notes.contains(note)).cloned().collect(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.rescued.is_empty()
            && self.notes.is_empty()
            && [&self.kept, &self.lost, &self.from_backup, &self.left].iter().all(|all| all.is_empty())
    }

    pub fn add(&mut self, more: Theirs) {
        let more = more.without(self);
        self.kept.extend(more.kept);
        self.rescued.extend(more.rescued);
        self.lost.extend(more.lost);
        self.from_backup.extend(more.from_backup);
        self.left.extend(more.left);
        self.notes.extend(more.notes);
    }

    /// `during`: "写回" or "撤销".
    pub fn words(&self, during: &str) -> String {
        let mut out = String::new();
        if !self.kept.is_empty() {
            out.push_str(&format!("这些文件你在{during}过程中改过，保留了你的内容：{}。", self.kept.join("、")));
        }
        let about = |which: About| self.notes.iter().filter(move |note| note.about == which);
        let named = |which: About| about(which).map(|note| note.rel.clone()).collect::<Vec<_>>();
        let undo = during.ends_with("撤销");
        let act = if undo { "撤销" } else { "写回" };
        for (which, what) in [
            (About::Untouched, format!("这些文件{act}没有动过，现在不在原来的位置")),
            (About::Later, "这些文件之前已经处理好了，现在不在原来的位置".into()),
            (About::Same, format!("这些文件{act}没有动过，但现在的内容和{}一样", if undo { "写回之前" } else { "成员写的版本" })),
            (
                About::Member,
                format!(
                    "这些文件现在是{}，{act}之前的那份丢了，备份也坏了或不在了，没能恢复",
                    if undo { "写回之前的内容" } else { "成员写的版本" }
                ),
            ),
        ] {
            let files = named(which);
            if !files.is_empty() {
                out.push_str(&format!("{what}：{}。", every(&files)));
            }
        }
        let at = |which: About| {
            let each = about(which).filter_map(|note| note.at.as_ref().map(|at| (note, at.to_string_lossy())));
            each.map(|(note, at)| format!("“{}”的在“{at}”", note.rel)).collect::<Vec<_>>().join("，")
        };
        let (backup, lost) = (at(About::Backup), named(About::NoBackup));
        if !backup.is_empty() {
            out.push_str(&format!("它们{act}之前的那份还在备份里，需要时可以拷回来：{backup}。"));
        }
        if !lost.is_empty() {
            out.push_str(&format!("这些文件{act}之前的那份已经丢了，备份坏了或不在了：{}。", every(&lost)));
        }
        let only = named(About::OnlyThere);
        if !only.is_empty() {
            out.push_str(&format!("这些文件{act}之前的备份坏了或不在了，程序没有另一份：{}。", every(&only)));
        }
        let along: Vec<String> = about(About::TakenAlong)
            .filter_map(|note| note.at.as_ref().map(|at| format!("“{}”的叫“{}”", note.rel, at.to_string_lossy())))
            .collect();
        if !along.is_empty() {
            out.push_str(&format!("如果你把文件所在的文件夹挪走过，{act}之前的那份可能也在被挪走的文件夹里：{}。", along.join("，")));
        }
        if !self.rescued.is_empty() {
            let each: Vec<String> = self
                .rescued
                .iter()
                .map(|(rel, at)| if rel.is_empty() { format!("“{}”", at.display()) } else { format!("“{rel}”的在“{}”", at.display()) })
                .collect();
            out.push_str(&format!("过程中被挪开的内容另外存了一份，需要时可以拷回来：{}。", each.join("，")));
        }
        if !self.lost.is_empty() {
            out.push_str(&format!("这些文件丢了：原来的位置没有，备份也坏了或不在了，没能恢复：{}。", self.lost.join("、")));
        }
        if !self.from_backup.is_empty() {
            let all = self.from_backup.join("、");
            out.push_str(&format!(
                "这些文件中途不见了，已经用动手之前的备份恢复成原来的内容，那一刻刚存的改动可能不在里面：{all}。如果是你自己删的，可以再删一次。"
            ));
        }
        let (foreign, left): (Vec<&String>, Vec<&String>) = self.left.iter().partition(|rel| rel.ends_with('/'));
        if !foreign.is_empty() {
            let all = foreign.iter().map(|rel| rel.trim_end_matches('/')).collect::<Vec<_>>().join("、");
            out.push_str(&format!("这些位置有不是程序放的文件夹或链接，占了临时文件的名字，没有动：{all}。"));
        }
        if !left.is_empty() {
            let all = left.iter().map(|rel| rel.as_str()).collect::<Vec<_>>().join("、");
            out.push_str(&format!(
                "断电或拔盘留下了这些临时文件，它们可能和你的文件共用磁盘上的同一份数据，所以没有删：{all}。请先给这个磁盘做一次“检查错误”，再自己删。"
            ));
        }
        out
    }

    /// That a write-back was taken back, but for the files that are named after this.
    pub fn taken_back(&self) -> &'static str {
        if self.is_empty() {
            "已经写进去的都恢复了原样"
        } else {
            "除了下面点名的文件，已经写进去的都恢复了原样"
        }
    }

    /// Into the record, next to the words, in place of what it named. All of them: whatever becomes of the
    /// run later is told from here.
    pub fn list(&self, record: &mut Value) {
        for (key, all) in [
            ("kept", self.kept.clone()),
            ("rescued", self.rescued.iter().map(|(_, at)| at.to_string_lossy().into_owned()).collect::<Vec<_>>()),
            ("rescuedFiles", self.rescued.iter().map(|(rel, _)| rel.clone()).collect()),
            ("lost", self.lost.clone()),
            ("fromBackup", self.from_backup.clone()),
            ("leftFiles", self.left.clone()),
        ] {
            if !all.is_empty() {
                record[key] = json!(all);
            } else if let Some(record) = record.as_object_mut() {
                record.remove(key);
            }
        }
        if !self.notes.is_empty() {
            record[NOTES] = json!(self.notes);
        } else if let Some(record) = record.as_object_mut() {
            record.remove(NOTES);
        }
    }
}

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
    pub undo: bool,
}

impl Held {
    /// As [`unfinished`] has put it on the record.
    pub fn of(record: &Value) -> Held {
        let all = |key: &str| record[key].as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_string).collect();
        let seen = serde_json::from_value(record[SEEN].clone()).unwrap_or_default();
        Held { files: all("notRestored"), gone: all(GONE), seen, undo: false }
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
        format!("{}{}{beside}{free}{}{}", not_back(&unread), self.known(&held), self.place(&inside), self.originals())
    }

    /// The same when something else than a program that has the files open is in the way.
    pub fn half_words(&self) -> String {
        let touched = |rel: &&String| !matches!(self.now(rel), Some(Now::Old | Now::Other));
        let files: Vec<String> = self.files.iter().filter(touched).cloned().collect();
        let new: Vec<String> =
            self.seen.iter().filter(|seen| !seen.was && !self.files.contains(&seen.path)).map(|seen| seen.path.clone()).collect();
        let new = if new.is_empty() {
            String::new()
        } else {
            format!("这些新文件要放在它里面，还没有写进去：{}。", every(&new))
        };
        format!("{}{}{}{}", half(&files), self.known(&files), self.place(&new), self.originals())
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
            out.push_str(&format!("这些文件还没恢复：{}，它们现在不在原来的位置。", every(&absent)));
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
    /// Not ended yet: these files are not known to be as before. What the user did to others is still in
    /// the journal, and told once it is ended.
    Stuck(Held),
    /// Not ended yet for another reason than a file in use. These files may be half written.
    Broken(Held),
    /// Not ended yet, and nothing was touched: the folder is not where it was imported from. These files
    /// may be half written.
    Away(Vec<String>),
    Unreadable,
}

/// Ends what an earlier write-back or undo of this project left open, and files what is over. A
/// write-back goes on only when it is `wanted`; any other is taken back, and an undo is always carried
/// through. Only for `settle.rs`, which knows what the runs say, under the project's lock.
pub(super) fn settle_journals(place: &Place, wanted: &HashSet<String>) -> Result<HashMap<String, Fate>, String> {
    let root = place.journal();
    let mut fates = HashMap::new();
    let goes_on = |id: &str| id.starts_with(UNDO) || wanted.contains(id);
    let each = writer(&place.project.root_path).recover_each(&root, goes_on).map_err(|e| {
        logging::error("LOCAL", "没法查看写回日志", json!({ "project": place.project.id, "error": format!("{e:?}") }));
        "没法查看上一次写回的记录，请重试。".to_string()
    })?;
    for (id, result) in each {
        let fate = match result {
            Ok(done) if !done.not_restored.is_empty() => Fate::Stuck(place.held(&id, done.not_restored)),
            // Over: what it came to is in its journal, see below.
            Ok(_) => continue,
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
                if matches!(&error, WritebackError::Journal(why) if why == super::writeback::UNREADABLE) {
                    Fate::Unreadable
                } else {
                    Fate::Broken(place.half_done(&id))
                }
            }
        };
        fates.insert(id, fate);
    }
    for entry in fs::read_dir(&root).into_iter().flatten().flatten() {
        let id = entry.file_name().to_string_lossy().into_owned();
        if let Ok(journal) = journal::read(&entry.path())
            && !journal.is_open()
        {
            fates.entry(id.clone()).or_insert_with(|| place.ended(&id, &journal));
            if let Err(error) = place.file(&id) {
                logging::warn("LOCAL", "写回记录没有归档", json!({ "project": place.project.id, "id": id, "error": error }));
            }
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
        ConflictReason::AlreadyExists => "你也新建了同名的文件".into(),
        ConflictReason::Missing => "你已经把它删掉或改名了".into(),
        ConflictReason::ParentMissing(dir) => format!("它所在的文件夹“{dir}”已经不在了"),
        ConflictReason::ParentIsFile(dir) => format!("“{dir}”现在不是文件夹了"),
        ConflictReason::ReadOnly => "它是只读的，请先去掉只读".into(),
        ConflictReason::HardLinked => "它和别处的文件是同一份（硬链接），写它会连带改到那边".into(),
    }
}

fn refusal_text(reason: &RefusalReason) -> String {
    match reason {
        RefusalReason::SymlinkMode => "成员新建的是链接，链接不写回".into(),
        RefusalReason::Submodule => "成员放进来的是另一个 Git 仓库，不写回".into(),
        RefusalReason::Sensitive => "名字像密钥或隐私文件，不写回".into(),
        RefusalReason::Link => "这个位置现在是链接，不顺着链接写".into(),
        RefusalReason::OutsideRoot => "这个位置现在通向文件夹外面".into(),
        RefusalReason::Elsewhere => AWAY.into(),
        RefusalReason::NotRegularFile => "这个位置现在不是普通文件".into(),
        RefusalReason::CaseCollision(other) => format!("和“{other}”只差大小写，在这个磁盘上会互相覆盖"),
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

/// Whether the user has no right to read this file, as opposed to another program that has it open.
fn no_right(root: &Path, rel: &str) -> bool {
    crate::workspace_files::try_open_regular(&target(root, rel)).is_err_and(|e| e.kind() == io::ErrorKind::PermissionDenied)
}

/// Nothing was written because of these files, which could not be read or moved.
fn held_up(root: &Path, busy: Vec<String>) -> Value {
    let denied: Vec<String> = busy.iter().filter(|rel| no_right(root, rel)).cloned().collect();
    if !denied.is_empty() {
        return failed(format!(
            "你没有读取“{}”的权限，程序没法核对里面的内容。请先加上你自己的读取和写入权限（文件属于别的用户时，请那个用户或管理员来加），再在恢复区点“写回文件夹”。",
            every(&denied)
        ));
    }
    let mut record = waiting("busy", format!("{AS_BEFORE}“{}”正被其他程序打开，请关掉后在恢复区点“写回文件夹”。", every(&busy)));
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
        // In the words of the message.
        for key in ["rescuedFiles", "lost", "fromBackup", "leftFiles", GONE, SEEN, NOTES] {
            out.remove(key);
        }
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
    known && mirror.parent().is_some_and(|base| base.join(HISTORY).join(text(record, "id")).join(journal::JOURNAL_FILE).is_file())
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
            if r.path.is_empty() { format!("- {}", refusal_text(&r.reason)) } else { format!("- {}：{}", r.path, refusal_text(&r.reason)) }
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

/// `now`, the record of a write-back that is not in the folder, with what an earlier record told the user
/// of their own files: whatever happens next, they can still read which files have their content and where
/// the rest was put.
pub(super) fn still(earlier: &Theirs, during: &str, mut now: Value) -> Value {
    let said = Theirs::of(&now);
    let mut all = earlier.without(&said);
    if all.is_empty() || now["state"] == "written" {
        return now;
    }
    let (message, words) = (text(&now, "message"), all.words(during));
    let whole = "，你的文件夹保持原样。";
    now["message"] = json!(if message.contains(whole) {
        message.replacen(whole, &format!("。{}。{words}", all.taken_back()), 1)
    } else {
        format!("{message}{words}")
    });
    all.add(said);
    all.list(&mut now);
    now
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
/// Where it has [`Theirs::notes`].
const NOTES: &str = "fileNotes";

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
    let now = waiting("unfinished", format!("上次写回停在了半路，现在还没法接着收拾：{why}{AGAIN}"));
    still(&Theirs::of(earlier), EARLIER, onto(earlier.clone(), now))
}

/// Adds what the user did meanwhile to what is said of a write-back that is in the folder, and what
/// earlier tries left to them. A file it wrote has the member's content now.
pub(super) fn tell(record: &mut Value, theirs: &Theirs) {
    let mut before = Theirs::of(record);
    for all in [&mut before.kept, &mut before.lost, &mut before.from_backup] {
        all.retain(|rel| !theirs.wrote.contains(rel));
    }
    before.notes.retain(|note| !theirs.wrote.contains(&note.rel));
    let mut all = before.without(theirs);
    record["done"] = json!(format!("{}{}{}", text(record, "done"), theirs.words("写回"), all.words(EARLIER)));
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
    all.add(theirs.clone());
    all.list(record);
}

/// `record` of a write-back that was taken back whole, with what the user did meanwhile.
fn given_way(place: &Place, id: &str, mut record: Value) -> Value {
    let theirs = place.theirs(id);
    if place.journal().join(id).exists()
        && let Err(error) = place.file(id)
    {
        logging::warn("LOCAL", "写回记录没有归档", json!({ "project": place.project.id, "id": id, "error": error }));
    }
    if theirs.is_empty() {
        return record;
    }
    let words = theirs.words("写回");
    let rest = text(&record, "message").replacen(AS_BEFORE, "", 1);
    record["message"] = json!(format!("没有写回。{}。{words}{rest}", theirs.taken_back()));
    theirs.list(&mut record);
    record
}

/// One try to write `plan` into the folder. The journal's folder is gone again unless it was carried out
/// or could not be ended.
fn carry_out(id: &str, place: &Place, plan: &Plan) -> Result<(), (Value, bool)> {
    let root = &place.project.root_path;
    let request = request(id, place, plan);
    if request.changes.is_empty() {
        return Ok(());
    }
    match writer(root).apply(&place.journal(), &request) {
        Ok(Outcome::Applied(_)) => Ok(()),
        Ok(Outcome::Conflicts(found)) => Err((given_way(place, id, conflicts(root, id, &found)), false)),
        Ok(Outcome::Refused(found)) if found.iter().any(|r| r.reason == RefusalReason::Elsewhere) => {
            Err((failed(format!("{AWAY}。放回去以后，{AGAIN}")), false))
        }
        Ok(Outcome::Refused(found)) => Err((refusals(&found), false)),
        Ok(Outcome::Busy { busy, not_restored }) if not_restored.is_empty() => Err((given_way(place, id, held_up(root, busy)), false)),
        Ok(Outcome::Busy { not_restored, .. }) => Err((unfinished_stuck(id, &place.held(id, not_restored)), false)),
        Err(error) => {
            logging::error("LOCAL", "写回出错", json!({ "project": place.project.id, "id": id, "error": format!("{error:?}") }));
            // A journal that is still there may be carried out later: nobody may say nothing is written.
            let left = journal::read(&place.journal().join(id));
            let open = match &left {
                Ok(journal) => journal.is_open(),
                Err(_) => place.journal().join(id).join(journal::JOURNAL_FILE).exists(),
            };
            match error {
                WritebackError::Unfinished { not_restored, .. } => Err((unfinished_stuck(id, &place.held(id, not_restored)), false)),
                _ if open => Err((unfinished_half(id, &place.half_done(id)), false)),
                WritebackError::Io { error, .. } => {
                    // A file taken away in the middle: looked at again from the start, it is a conflict.
                    let gone = error.kind() == io::ErrorKind::NotFound;
                    let record = given_way(place, id, failed(format!("磁盘报错：{error}。{AGAIN}")));
                    // Another try would forget what the user has to be told of this one.
                    let again = gone && record.get("kept").is_none() && record.get("rescued").is_none();
                    Err((record, again))
                }
                _ => Err((given_way(place, id, failed(AGAIN)), false)),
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
    let earlier = Theirs::of(&run["writeBack"]);
    if stopped() {
        return Landing::Waiting(still(&earlier, EARLIER, waiting("stopped", format!("本轮已取消，{AS_BEFORE}"))));
    }
    match landed(state, &hold, integration, run, overwrite).await {
        Ok(record) => Landing::Done(record),
        Err(record) => Landing::Waiting(still(&earlier, EARLIER, record)),
    }
}

async fn landed(state: &Shared, hold: &Hold, integration: &RunIntegration, run: &Value, overwrite: bool) -> Result<Value, Value> {
    let (from, to, run_id) = (text(run, "originalSha"), text(run, "candidateSha"), text(run, "runId"));
    if !is_full_sha(from) || !is_full_sha(to) || integration.original_head != from || integration.source_ref().await != to {
        return Err(not_begun(run, "成员交回的版本和复核过的对不上，请重新核对。"));
    }
    // The copy must still be where the run began, before anything is written.
    if let Err(error) = integration.assert_ready().await {
        logging::warn("LOCAL", "写回前核对没有通过", json!({ "run": run_id, "error": error.to_string() }));
        return Err(not_begun(run, "程序里保存的那一份和派工时不一样了，请重新核对。"));
    }
    let begun = |why: String| not_begun(run, why);
    let place = Place::new(&state.data_dir, hold.project()).map_err(begun)?;
    let fates = settle::settle(&place, &state.db, By::Run(run_id)).await.map_err(begun)?.told(state);
    for (id, fate) in &fates {
        let now = match fate {
            Fate::Stuck(left) => unfinished_stuck(id, left),
            Fate::Broken(left) => unfinished_half(id, left),
            Fate::Away(left) => unfinished_away(id, left, false),
            Fate::Forward(_) | Fate::Back(_) | Fate::Unreadable => continue,
        };
        return Err(if id == text(&run["writeBack"], "id") { onto(run["writeBack"].clone(), now) } else { now });
    }
    let earlier = &run["writeBack"];
    let id = text(earlier, "id");
    if fates.get(id) == Some(&Fate::Unreadable) {
        return Err(waiting(
            "unfinished",
            "上次写回的记录读不出来了，没法确认写到了哪一步。请自己看一眼文件夹里的内容；确认没问题就结束这一轮。".into(),
        ));
    }
    // What the record says was written is never written a second time, whatever the user did since.
    let record = if earlier["undo"].is_null() && (earlier["state"] == "written" || place.carried_out(id).is_some()) {
        // Filed by the start already: that it was cut off is still said.
        let mut record = earlier.clone();
        if record["state"] != "written" {
            tell(&mut record, &place.theirs(id));
        }
        written(record, fates.contains_key(id) || earlier["completedAfterRestart"] == true)
    } else {
        // An earlier try of this run gave way to the user, just now, at the start or before: told with this one.
        let mut before = Theirs::of(earlier);
        if ["writing", "unfinished"].contains(&text(earlier, "state")) {
            before.add(place.theirs(id));
        }
        write(state, &place, run, overwrite, &before).await.map_err(|record| still(&before, EARLIER, record))?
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
    }
    if later {
        record["completedAfterRestart"] = json!(true);
        record["message"] = json!(format!("上次写回被中断，现在已经接着做完。{}", text(&record, "done")));
    } else {
        record["message"] = record["done"].clone();
    }
    record
}

/// `before`: what earlier tries of this run left to the user. It is on the record from the start, in case
/// the power goes.
async fn write(state: &Shared, place: &Place, run: &Value, overwrite: bool, before: &Theirs) -> Result<Value, Value> {
    let (from, to, run_id) = (text(run, "originalSha"), text(run, "candidateSha"), text(run, "runId"));
    // A look into another folder could even find the result there already.
    let (p, away) = (place.clone(), || failed(format!("{AWAY}。放回去以后，{AGAIN}")));
    if !blocking(move || p.folder_there()).await.map_err(failed)? {
        return Err(away());
    }
    let mirror = place.area().map_err(failed)?.mirror();
    let git = |e: MirrorError| failed(told(e));
    let mut changes = out::changes(&mirror, from, to).await.map_err(git)?;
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
    changes = blocking(move || {
        changes.retain(|c| !already_there(&root, c));
        changes
    })
    .await
    .map_err(failed)?;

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
    before.list(&mut record);
    record["files"] = listed(&plan.changes);
    record["fileCount"] = json!(plan.changes.len());
    record["userChangedElsewhere"] = elsewhere.as_ref().map_or(Value::Null, |e| json!(e.iter().take(LISTED).collect::<Vec<_>>()));
    let plan = std::sync::Arc::new(plan);
    let mut tries = 0;
    let result = loop {
        tries += 1;
        let id = new_id(WRITE);
        record["id"] = json!(if plan.changes.is_empty() { "" } else { &id });
        let kept = (!plan.mine.is_empty()).then(|| place.replaced().join(&id).to_string_lossy().into_owned());
        record["replaced"] = json!(kept);
        record["done"] = json!(match &kept {
            Some(dir) => format!("{done}被换下来的你的版本存在“{dir}”，撤销这次写回也能恢复。"),
            None => done.clone(),
        });
        // First on the run, so that a restart knows whose journal it finds.
        if let Err(why) = store(&state.db, run_id, &record).await {
            break Err(failed(format!("没法先记下这次写回：{why}。{AGAIN}")));
        }
        let (at, p, now) = (id.clone(), place.clone(), plan.clone());
        match blocking(move || carry_out(&at, &p, &now)).await {
            Ok(Ok(())) => break Ok(id),
            Ok(Err((_, true))) if tries < 3 => {}
            Ok(Err((stopped, _))) if stopped["state"] == "unfinished" => break Err(onto(record.clone(), stopped)),
            Ok(Err((stopped, _))) => break Err(stopped),
            Err(_) => break Err(onto(record.clone(), unfinished_half(&id, &Held::default()))),
        }
    };
    if let Err(error) = out::drop_export(&area) {
        logging::warn("LOCAL", "写回用的临时文件没有删掉", json!({ "project": place.project.id, "error": error.to_string() }));
    }
    let id = result?;
    tell(&mut record, &place.theirs(&id));
    if !plan.changes.is_empty()
        && let Err(error) = place.file(&id)
    {
        logging::warn("LOCAL", "写回记录没有归档", json!({ "project": place.project.id, "id": id, "error": error }));
    }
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
