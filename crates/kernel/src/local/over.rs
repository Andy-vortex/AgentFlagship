//! A write-back or an undo whose journal says that it is over, and the way from there to `history/`. Three
//! things hold here, whatever the disk refuses on the way:
//!
//! - What it came to is read from the disk, never from the error that somebody got.
//! - It is only told as done once that is sure to be there after a power cut ([`Fate::Unsure`] until then), and
//!   only then is the journal filed.
//! - A journal that could not be filed is as good as one that was: whoever looks for a record finds it in
//!   either place ([`Place::record_of`]). One that cannot be read is not one that is not there.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io;
use std::path::{MAIN_SEPARATOR, Path, PathBuf};

use serde_json::{Value, json};

use super::cleanup::Name;
use super::journal::{self, Journal, JournalState};
use super::publish::{
    AGAIN, BTN_END, BTN_PUBLISH, EARLIER, Fate, HISTORY, Place, Theirs, UNDO, every, failed, forward, half, onto, still, text, waiting,
};
use super::said;
use super::writeback::{is_leftover_journal_dir, is_sound};
use crate::logging;

/// Where a record has it that the write-back is not known to have stopped halfway: "in" or "out" of the
/// folder, but not sure to stay so, or "unknown".
pub(super) const ENDED: &str = "endedAs";

/// Where the record of one that is "unknown" has [`Place::set_aside`].
pub(super) const SET_ASIDE: &str = "setAside";

/// After places that are named while the journal is not filed yet: they are right now, and stay right.
pub(super) const UNFILED: &str =
    "这些是现在的位置：程序还没能把这次的记录归档，归档以后，“journal”文件夹里的这一份会整个挪到它旁边的“history”文件夹里，名字不变。";

/// What the disk has of a try that gave up with an error.
pub(super) enum Disk {
    /// No journal: nothing was begun.
    Nothing,
    Open,
    Over(Fate),
    /// Nobody can say.
    Unreadable,
}

impl Fate {
    /// What an ended journal says of the user's files.
    pub fn theirs(&self) -> Option<&Theirs> {
        match self {
            Fate::Forward(theirs) | Fate::Back(theirs) | Fate::Unsure { theirs, .. } => Some(theirs),
            _ => None,
        }
    }
}

impl Place {
    /// Where the journal `id` is now.
    pub fn dir_of(&self, id: &str) -> PathBuf {
        let open = self.journal().join(id);
        if fs::symlink_metadata(&open).is_ok() { open } else { self.history(id) }
    }

    /// The journal of `id`, filed or not; `None`: there is none. An error is not that: with `InvalidData` nobody will
    /// ever read it, with any other one that may pass.
    pub fn record_of(&self, id: &str) -> io::Result<Option<Journal>> {
        if id.is_empty() || !id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
            return Ok(None);
        }
        let damaged = |why: &str| Err(io::Error::new(io::ErrorKind::InvalidData, why));
        let mut bare = false;
        for dir in [self.journal().join(id), self.history(id)] {
            match journal::read(&dir) {
                Err(e) if journal::is_absent(&e) => bare |= dir.is_dir() && !is_leftover_journal_dir(&dir),
                Ok(journal) if !is_sound(&journal) => return damaged("a name in the journal is not one of ours, or a part is missing"),
                read => return read.map(Some),
            }
        }
        // Everything else of it is there: something was begun, and nobody can say what came of it.
        if bare { damaged("the journal is gone from its folder") } else { Ok(None) }
    }

    /// What `journal`, which is over, came to. `sure`: its end was written just now, and the disk refused
    /// nothing. Any other is written once more: a sync that failed says nothing of the next one, which may
    /// have nothing left to do.
    pub fn over(&self, id: &str, journal: &Journal, sure: bool) -> Fate {
        if !sure && let Err(error) = journal::write(&self.journal().join(id), journal) {
            logging::error(
                "LOCAL",
                "写回已经做完或退完，但没能确认记录存稳",
                json!({ "project": self.project.id, "id": id, "error": error.to_string() }),
            );
            let (Fate::Forward(theirs) | Fate::Back(theirs)) = self.ended(id, journal) else { return Fate::Unreadable };
            return Fate::Unsure { forward: forward(journal), theirs };
        }
        self.put_away(id);
        // After that: it names places in the folder of the journal.
        self.ended(id, journal)
    }

    /// Files the journal `id`, which is over for sure. When that fails it is found where it is.
    pub fn put_away(&self, id: &str) {
        if self.journal().join(id).exists()
            && let Err(error) = self.file(id)
        {
            logging::warn("LOCAL", "写回记录没有归档", json!({ "project": self.project.id, "id": id, "error": error }));
        }
    }

    /// What became of the try `id` of this very process, which ended with an error.
    pub fn after_error(&self, id: &str) -> Disk {
        let dir = self.journal().join(id);
        match journal::read(&dir) {
            Ok(journal) if journal.is_open() => Disk::Open,
            Ok(journal) => Disk::Over(self.over(id, &journal, false)),
            Err(e) if journal::is_absent(&e) => Disk::Nothing,
            Err(error) => {
                logging::error("LOCAL", "写回日志读不出来", json!({ "project": self.project.id, "id": id, "error": error.to_string() }));
                Disk::Unreadable
            }
        }
    }

    /// Whether a write-back or an undo is still open, but for those in `paused`.
    pub fn is_any_open(&self, paused: &HashSet<String>) -> bool {
        let all = journal::list_unfinished(&self.journal()).unwrap_or_default();
        all.into_iter().filter_map(|(_, journal)| journal.ok()).any(|journal| journal.is_open() && !paused.contains(&journal.id))
    }

    /// Closes the journals of `told`: what is stored of them says that they were carried out in full. One that is
    /// open all the same lost its end to a power cut, and the files are the user's since then: going on with it,
    /// or taking it back, would change what they have done meanwhile. No file is touched.
    pub fn close_what_was_told(&self, told: &HashSet<String>) -> Result<(), String> {
        for id in told.iter().filter(|id| !id.is_empty()) {
            let dir = self.journal().join(id);
            // One that cannot be read is not touched by anybody.
            let Ok(mut journal) = journal::read(&dir) else { continue };
            if !journal.is_open() || !is_sound(&journal) {
                continue;
            }
            logging::warn("LOCAL", "写回日志的结尾丢了，按已经记下的结果补上", json!({ "project": self.project.id, "id": id }));
            journal.state = JournalState::Applied;
            journal.outcome = Some("forward".into());
            if let Err(error) = journal::write(&dir, &journal) {
                logging::error(
                    "LOCAL",
                    "写回日志的结尾没有补上",
                    json!({ "project": self.project.id, "id": id, "error": error.to_string() }),
                );
                return Err(
                    "上一次写回或撤销的记录没能存稳，程序没有动你的文件夹。请先看看程序数据所在的磁盘有没有报错、满没满，然后再试一次。"
                        .into(),
                );
            }
        }
        Ok(())
    }

    /// Whether the journal `id` stopped halfway, or nobody can say so.
    pub fn is_open_or_unknown(&self, id: &str) -> bool {
        match journal::read(&self.journal().join(id)) {
            Ok(journal) => journal.is_open(),
            Err(error) => !journal::is_absent(&error),
        }
    }

    /// Where the copy is once it has its own name again: what is told and stored names this place. Only while it is
    /// being deleted that is not where it is.
    fn named(&self) -> PathBuf {
        let name = self.base.file_name().and_then(|name| Name::parse(&name.to_string_lossy()));
        name.filter(Name::is_going).map_or_else(|| self.base.clone(), |name| self.base.with_file_name(name.as_whole().text()))
    }

    /// What is stored, with the places in the copy as they are now.
    pub fn found_at(&self, stored: Value) -> Value {
        moved(stored, &self.named(), &self.base)
    }

    /// What is to be stored or told: the other way round.
    pub fn named_at(&self, now: Value) -> Value {
        moved(now, &self.base, &self.named())
    }

    /// `record` with the places in journals that were filed since it was written as they are now.
    pub fn refiled(&self, mut record: Value) -> Value {
        let from = format!("{}{MAIN_SEPARATOR}", self.journal().to_string_lossy());
        self.refile(&mut record, &from);
        record
    }

    fn refile(&self, value: &mut Value, from: &str) {
        match value {
            Value::String(said) if said.contains(from) => {
                let to = format!("{}{MAIN_SEPARATOR}", self.base.join(HISTORY).to_string_lossy());
                let mut parts = said.split(from);
                let mut out = parts.next().unwrap_or_default().to_string();
                for part in parts {
                    let id: String = part.chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '-').collect();
                    let filed = !id.is_empty() && !self.journal().join(&id).exists() && self.history(&id).exists();
                    out.push_str(if filed { &to } else { from });
                    out.push_str(part);
                }
                *said = if out.contains(from) { out } else { out.replace(UNFILED, "") };
            }
            Value::Array(all) => all.iter_mut().for_each(|one| self.refile(one, from)),
            Value::Object(all) => all.values_mut().for_each(|one| self.refile(one, from)),
            _ => {}
        }
    }
}

fn moved(mut value: Value, from: &Path, to: &Path) -> Value {
    fn each(value: &mut Value, from: &str, to: &str) {
        match value {
            Value::String(said) if said.contains(from) => *said = said.replace(from, to),
            Value::Array(all) => all.iter_mut().for_each(|one| each(one, from, to)),
            Value::Object(all) => all.values_mut().for_each(|one| each(one, from, to)),
            _ => {}
        }
    }
    if from != to {
        let whole = |path: &Path| format!("{}{MAIN_SEPARATOR}", path.to_string_lossy());
        each(&mut value, &whole(from), &whole(to));
    }
    value
}

/// Whether a place that is told is in a journal that is not filed.
pub(super) fn is_unfiled(at: &Path) -> bool {
    let mut names = at.components().rev().map(|part| part.as_os_str().to_string_lossy());
    let ours = |name: &str| name.starts_with("wb-") || name.starts_with(UNDO);
    at.is_absolute() && names.any(|name| ours(&name)) && names.next().is_some_and(|name| name == "journal")
}

/// Those of `fates` that keep the next one from being begun until the disk takes their end: stopped now, and
/// told, instead of begun on something that a power cut could undo.
pub(super) fn unsure(fates: &HashMap<String, Fate>) -> &'static str {
    if fates.values().any(|fate| matches!(fate, Fate::Unsure { .. })) {
        "上一次写回或撤销已经处理完，但磁盘报错，程序没能确认这个结果已经存稳，所以现在不接着做别的。请先看看程序数据所在的磁盘有没有报错、满没满，然后再试一次。"
    } else {
        ""
    }
}

/// The write-back `id` is over, `in_folder` or taken back, but its end may be gone after a power cut.
/// `given_up`: nobody waits for it any more, and it is on no list.
pub(super) fn unsure_write(id: &str, in_folder: bool, theirs: &Theirs, given_up: bool) -> Value {
    let what = match in_folder {
        true if theirs.kept.is_empty() => "这次的成果已经全部写进你的文件夹".to_string(),
        true => "除了下面点名的文件，这次的成果已经写进你的文件夹".to_string(),
        false => format!("没有写回：{}", theirs.taken_back_by_name()),
    };
    let kept = if in_folder {
        "写回之前的内容程序都留着。万一现在断电，重启后程序会重新核对，可能会把写进去的恢复成写回之前的内容。"
    } else {
        ""
    };
    let next = if given_up {
        "下次派工、刷新文件夹、写回、撤销或重启程序时，程序会再确认一次。".to_string()
    } else {
        format!("请先看看程序数据所在的磁盘有没有报错、满没满，再{}", AGAIN.trim_start_matches('请'))
    };
    let mut record = waiting(
        "unfinished",
        format!("{what}。但磁盘报错，程序没能确认这个结果已经存稳，所以还不能算做完。{}{kept}{next}", theirs.words("写回")),
    );
    theirs.list(&mut record);
    record["id"] = json!(id);
    record["notRestored"] = json!([]);
    record[ENDED] = json!(if in_folder { "in" } else { "out" });
    record
}

/// The same of an undo: `back`, the files are as before the write-back.
pub(super) fn unsure_undo(back: bool, theirs: &Theirs) -> String {
    let what = match back {
        true if theirs.kept.is_empty() => "文件都已经恢复成写回之前的内容".to_string(),
        true => "除了下面点名的文件，都已经恢复成写回之前的内容".to_string(),
        false => format!("没有撤销：{}", theirs.taken_back_by_name().replacen("写进去", "换回去", 1).replacen("写回之前", "撤销之前", 1)),
    };
    format!(
        "{what}。但磁盘报错，程序没能确认这个结果已经存稳，所以还不能算做完。{}请先看看程序数据所在的磁盘有没有报错、满没满，再撤销一次。",
        theirs.words("撤销")
    )
}

/// `aside`: what [`Place::set_aside`] found. Whose they are is not known, and that they may be all there is, is.
pub(super) fn aside_words(aside: &[String]) -> String {
    if aside.is_empty() {
        return String::new();
    }
    let all: Vec<String> = aside.iter().map(|rel| format!("“{}”", said::name(rel))).collect();
    format!("你的文件夹里还有程序动手时挪开的文件，原来的内容可能只在它们里面，先别删：{}。", all.join("、"))
}

/// Nobody can tell how far the write-back came. `files`: those it may have written. `aside`: see [`aside_words`].
pub(super) fn unknown_write(files: &[String], aside: &[String], given_up: bool) -> Value {
    let next = if given_up {
        "。"
    } else {
        "；过一会儿可以在恢复区点“写回文件夹”再试一次。一直这样的话，确认内容没问题就结束这一轮。"
    };
    let mut record = waiting(
        "unfinished",
        format!("写回的记录读不出来了，没法确认写到了哪一步。{}{}请自己看一眼文件夹里的内容{next}", half(files), aside_words(aside)),
    );
    record["notRestored"] = json!(files);
    record[SET_ASIDE] = json!(aside);
    record[ENDED] = json!("unknown");
    record
}

/// Which files an undo is about whose record cannot be read, with those beside them ([`aside_words`]).
pub(super) fn undone_files(files: &[String], aside: &[String]) -> String {
    let which = if files.is_empty() { String::new() } else { format!("要恢复的文件是：{}。", every(files)) };
    format!("{which}{}", aside_words(aside))
}

/// The same of the undo that was asked for just now.
pub(super) fn unknown_undo(files: &[String], aside: &[String]) -> String {
    let which = undone_files(files, aside);
    format!("撤销的记录读不出来了，没法确认撤到了哪一步。{which}请看一眼文件夹里的内容，过一会儿再撤销一次。")
}

/// What `record`, of [`unsure_write`] or [`unknown_write`], says once its run is cancelled.
pub(super) fn given_up(record: &Value) -> Option<Value> {
    let all = |key: &str| record[key].as_array().into_iter().flatten().filter_map(|f| f.as_str().map(str::to_string)).collect::<Vec<_>>();
    let theirs = Theirs::of(record);
    let (now, more) = match text(record, ENDED) {
        "" => return None,
        "unknown" => (unknown_write(&all("notRestored"), &all(SET_ASIDE), true), theirs.words(EARLIER)),
        what => (unsure_write(text(record, "id"), what == "in", &theirs, true), String::new()),
    };
    let mut record = record.clone();
    record["message"] = json!(format!("这一轮已经取消。{}{more}", text(&now, "message")));
    Some(record)
}

/// Why nothing could be begun for `run`. A write-back that is in the folder stays there, and undoable. One
/// that stopped in the middle earlier stays what its record says: nobody may say then that the folder is as
/// it was, or forget whose journal it is.
pub fn not_begun(run: &Value, why: impl std::fmt::Display) -> Value {
    let earlier = &run["writeBack"];
    // Of a folder that has something of this run already, only this try can say that it changed nothing.
    let this_time = || why.to_string().replace("你的文件夹没有改动", "这次没有动你的文件夹");
    if earlier["state"] == "written" && earlier["undo"].is_null() {
        let mut record = earlier.clone();
        record["message"] = json!(format!("{}但程序里保存的那一份没有跟上：{}", text(earlier, "done"), this_time()));
        return record;
    }
    if !is_half(run) {
        return still(&Theirs::of(earlier), EARLIER, failed(why));
    }
    let half = if text(earlier, ENDED).is_empty() {
        "上次写回停在了半路，现在还没法接着收拾"
    } else {
        "上次写回还没有确认收尾，现在也没法接着确认"
    };
    let now = waiting("unfinished", format!("{half}：{}{AGAIN}", this_time()));
    still(&Theirs::of(earlier), EARLIER, onto(earlier.clone(), now))
}

/// Truthful message for a write-back paused halfway because grants were revoked or could not be read.
/// Never promises that a restart will finish it or tells the user to click `BTN_PUBLISH` while it is unavailable.
/// `why` is empty where its journal cannot be read either: neither button can be sure to do then what it does else.
pub(crate) fn paused_half(why: &str, unreadable: bool) -> String {
    if why.is_empty() {
        format!(
            "上次写回停在了半路，这份写回的记录读不出来，程序没有继续写回，也没法保证替你恢复。可以点“{BTN_END}”，到时还是读不出来的话，文件保持现在的样子；请自己看一眼文件夹里的内容。"
        )
    } else if unreadable {
        format!(
            "上次写回停在了半路，现在没能核对授权（{why}），程序没有继续写回，也没有自动恢复。可以稍后重试，或点“{BTN_END}”把已经写进去的恢复成写回之前的内容。"
        )
    } else {
        format!(
            "上次写回停在了半路，{why}程序没有继续写回。可以点“{BTN_END}”把已经写进去的恢复成写回之前的内容，或重新授权后再点“{BTN_PUBLISH}”继续。"
        )
    }
}

/// The record of a click that was refused when the project's lock was there. What an earlier try left half
/// written stays as it is, and the ways out are told honestly: this one moves no file of the user's.
pub fn not_allowed(run: &Value, why: impl std::fmt::Display) -> Value {
    if !is_half(run) {
        return not_begun(run, why);
    }
    let earlier = &run["writeBack"];
    if text(earlier, ENDED) == "unknown" {
        return onto(earlier.clone(), waiting("unfinished", paused_half("", false)));
    }
    let now = waiting(
        "unfinished",
        format!(
            "上次写回停在了半路，当前没有继续写回：{why}不想要这次的成果，请点“{BTN_END}”，程序会先把已经写进去的恢复成写回之前的内容；或者恢复授权后再点“{BTN_PUBLISH}”继续。"
        ),
    );
    still(&Theirs::of(earlier), EARLIER, onto(earlier.clone(), now))
}

/// Whether an earlier try of `run` stopped in the middle, as far as its record says.
pub fn is_half(run: &Value) -> bool {
    let earlier = &run["writeBack"];
    ["writing", "unfinished"].contains(&text(earlier, "state")) && !text(earlier, "id").is_empty()
}

/// Whether the result of `run` is currently in the user's folder (written and not undone / being undone).
/// `carried_out` may additionally check whether the journal on disk was carried out in full.
pub(crate) fn in_the_folder(run: &Value, carried_out: impl FnOnce(&str) -> bool) -> bool {
    if run["targetKind"] != super::work::LOCAL_FOLDER {
        return false;
    }
    let earlier = &run["writeBack"];
    let undo_absent_or_failed = earlier["undo"].is_null() || earlier["undo"]["state"] == "failed";
    undo_absent_or_failed && (earlier["state"] == "written" || carried_out(text(earlier, "id")))
}
