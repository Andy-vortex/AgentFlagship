//! What the program did to the files of the user, and they themself meanwhile, in one place: everything that
//! is told of it comes from [`Theirs`]. A write-back can take several tries, by itself, by the click of the user or
//! after a restart; each of them adds to what the ones before it have to tell ([`Theirs::add`], [`still`]), and
//! none starts it anew.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::over::{UNFILED, is_unfiled};
use super::publish::{every, text};
use super::said;

/// Where a record has [`Theirs::notes`].
pub(super) const NOTES: &str = "fileNotes";
/// Where it has [`Theirs::back`].
pub(super) const PUT_BACK: &str = "putBack";

/// What became of the files of a write-back or an undo that did not go through whole, and what the user did to
/// them while it was carried out. They are told of every single one.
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
    /// Files that were written and are as before again. There is nothing left to look after, but nobody may
    /// say that nothing was touched.
    pub back: Vec<String>,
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
    /// The number of the error with which `at` could not be read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<i32>,
}

impl Note {
    pub fn of(about: About, rel: String, at: Option<PathBuf>) -> Note {
        Note { about, rel, at, code: None }
    }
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
    /// `at` was to have it, and could not be read.
    Locked,
    /// Nothing has it any more.
    NoBackup,
    /// The backup is gone, and the file itself cannot be looked at.
    OnlyThere,
    /// It may be under the name `at` in the folder that was taken away.
    TakenAlong,
    /// `rel` is a temporary file, and in the folder that was taken away if anywhere.
    Stray,
    /// `rel` is a folder that was made for new files, and has something else in it now.
    Folder,
    /// Of none in particular: the journal cannot be read now, so what the user did meanwhile is not known.
    Unread,
    /// Settled in a newly recognized folder: `at` is the backup dir (`pre/`) for the old folder that was left halfway.
    RecognizedAnew,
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
            back: all(PUT_BACK).collect(),
            notes: serde_json::from_value(record[NOTES].clone()).unwrap_or_default(),
        }
    }

    /// What `said` does not name.
    pub fn without(&self, said: &Theirs) -> Theirs {
        let told = |at: &PathBuf| said.rescued.iter().any(|(_, known)| known == at);
        let not_in = |all: &[String], said: &[String]| all.iter().filter(|rel| !said.contains(rel)).cloned().collect();
        Theirs {
            kept: not_in(&self.kept, &said.kept),
            rescued: self.rescued.iter().filter(|(_, at)| !told(at)).cloned().collect(),
            wrote: Vec::new(),
            lost: not_in(&self.lost, &said.lost),
            from_backup: not_in(&self.from_backup, &said.from_backup),
            left: not_in(&self.left, &said.left),
            back: not_in(&self.back, &said.back),
            notes: self.notes.iter().filter(|note| !said.notes.contains(note)).cloned().collect(),
        }
    }

    /// There is no file to name.
    pub fn is_empty(&self) -> bool {
        self.rescued.is_empty()
            && self.notes.iter().all(|note| note.about == About::RecognizedAnew)
            && [&self.kept, &self.lost, &self.from_backup, &self.left].iter().all(|all| all.is_empty())
    }

    /// The user may want to do something about one of these files before anything else is done to it. Of one that
    /// the program never touched they know, and the next look will find what they did.
    pub fn has_to_be_seen(&self) -> bool {
        let never = |note: &Note| {
            let of = |about| self.notes.iter().any(|other| other.about == about && other.rel == note.rel);
            note.about == About::Untouched || matches!(note.about, About::Backup | About::Locked) && of(About::Untouched)
        };
        !(self.notes.iter().all(never) && Theirs { notes: Vec::new(), ..self.clone() }.is_empty())
    }

    /// Nothing was done to any file: only then may anybody say that the folder is as it was.
    pub fn nothing_done(&self) -> bool {
        self.is_empty() && self.back.is_empty() && !self.notes.iter().any(|note| note.about == About::RecognizedAnew)
    }

    pub fn add(&mut self, mut more: Theirs) {
        self.wrote.append(&mut more.wrote);
        let more = more.without(self);
        self.kept.extend(more.kept);
        self.rescued.extend(more.rescued);
        self.lost.extend(more.lost);
        self.from_backup.extend(more.from_backup);
        self.left.extend(more.left);
        self.back.extend(more.back);
        self.notes.extend(more.notes);
    }

    /// Leaves out what is no longer so of the files that `now` wrote.
    pub fn written_over(&mut self, now: &Theirs) {
        for all in [&mut self.kept, &mut self.lost, &mut self.from_backup, &mut self.back] {
            all.retain(|rel| !now.wrote.contains(rel));
        }
        // What is in a folder that was taken away is there whatever is written now.
        self.notes.retain(|note| note.about == About::TakenAlong || !now.wrote.contains(&note.rel));
    }

    /// `during`: "写回" or "撤销".
    pub fn words(&self, during: &str) -> String {
        let mut out = String::new();
        if !self.kept.is_empty() {
            out.push_str(&format!("这些文件你在{during}过程中改过，保留了你的内容：{}。", every(&self.kept)));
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
            each.map(|(note, at)| format!("“{}”的在“{}”{}", said::name(&note.rel), said::name(&at), said::aside(note.code)))
                .collect::<Vec<_>>()
                .join("，")
        };
        let (backup, locked, lost) = (at(About::Backup), at(About::Locked), named(About::NoBackup));
        if !backup.is_empty() {
            out.push_str(&format!("它们{act}之前的那份还在备份里，需要时可以拷回来：{backup}。"));
        }
        if !locked.is_empty() {
            out.push_str(&format!("它们{act}之前的那份在备份里，但当时读不了，多半是正被别的程序占用，没能核对：{locked}。"));
        }
        if !lost.is_empty() {
            out.push_str(&format!("这些文件{act}之前的那份已经丢了，备份坏了或不在了：{}。", every(&lost)));
        }
        let only = named(About::OnlyThere);
        if !only.is_empty() {
            out.push_str(&format!("这些文件{act}之前的备份坏了或不在了，程序没有另一份：{}。", every(&only)));
        }
        let along: Vec<String> = about(About::TakenAlong)
            .filter_map(|note| note.at.as_ref().map(|at| format!("“{}”的叫“{}”", said::name(&note.rel), said::name(&at.to_string_lossy()))))
            .collect();
        if !along.is_empty() {
            out.push_str(&format!("如果你把文件所在的文件夹挪走过，{act}之前的那份可能也在被挪走的文件夹里：{}。", along.join("，")));
        }
        let stray = named(About::Stray);
        if !stray.is_empty() {
            out.push_str(&format!(
                "如果你把文件所在的文件夹挪走过，里面可能还留着程序的临时文件：{}。请先看一眼有没有你要的内容，断电或拔过盘的还要先给磁盘做一次“检查错误”，再自己删。",
                every(&stray)
            ));
        }
        let folders = named(About::Folder);
        if !folders.is_empty() {
            out.push_str(&format!("这些文件夹是{act}时新建的，里面有别的内容，留着没删：{}。", every(&folders)));
        }
        if !self.rescued.is_empty() {
            let each: Vec<String> = self
                .rescued
                .iter()
                .map(|(rel, at)| {
                    let at = said::name(&at.to_string_lossy());
                    if rel.is_empty() { format!("“{at}”") } else { format!("“{}”的在“{at}”", said::name(rel)) }
                })
                .collect();
            out.push_str(&format!("过程中被挪开的内容另外存了一份，需要时可以拷回来：{}。", each.join("，")));
        }
        let mut places = about(About::Backup)
            .chain(about(About::Locked))
            .filter_map(|note| note.at.as_ref())
            .chain(self.rescued.iter().map(|(_, at)| at));
        if places.any(|at| is_unfiled(at)) {
            out.push_str(UNFILED);
        }
        if about(About::Unread).next().is_some() {
            out.push_str(&format!("{act}的记录现在读不出来，没能核对你在{act}过程中有没有改过这些文件。"));
        }
        if !self.lost.is_empty() {
            out.push_str(&format!("这些文件丢了：原来的位置没有，备份也坏了或不在了，没能恢复：{}。", every(&self.lost)));
        }
        if !self.from_backup.is_empty() {
            let all = every(&self.from_backup);
            out.push_str(&format!(
                "这些文件中途不见了，已经用动手之前的备份恢复成原来的内容，那一刻刚存的改动可能不在里面：{all}。如果是你自己删的，可以再删一次。"
            ));
        }
        let (foreign, left): (Vec<&String>, Vec<&String>) = self.left.iter().partition(|rel| rel.ends_with('/'));
        if !foreign.is_empty() {
            let all = foreign.iter().map(|rel| said::name(rel.trim_end_matches('/'))).collect::<Vec<_>>().join("、");
            out.push_str(&format!("这些位置有不是程序放的文件夹或链接，占了临时文件的名字，没有动：{all}。"));
        }
        if !left.is_empty() {
            let all = left.iter().map(|rel| said::name(rel)).collect::<Vec<_>>().join("、");
            out.push_str(&format!(
                "断电或拔盘留下了这些临时文件，它们可能和你的文件共用磁盘上的同一份数据，所以没有删：{all}。请先给这个磁盘做一次“检查错误”，再自己删。"
            ));
        }
        if let Some(backup) = about(About::RecognizedAnew).find_map(|note| note.at.as_ref()) {
            out.push_str(&format!(
                "原来那个文件夹里写到一半的文件不会再被收拾，{act}前的备份在“{}”里，需要时可以拷回去。",
                said::name(&backup.to_string_lossy())
            ));
        }
        out
    }

    /// [`Self::taken_back`], with the names of those that are as before again.
    pub fn taken_back_by_name(&self) -> String {
        let names = if self.back.is_empty() { String::new() } else { format!("：{}", every(&self.back)) };
        self.taken_back().replacen(NOT_KEPT, &format!("{names}{NOT_KEPT}"), 1)
    }

    /// That a write-back was taken back, but for the files that are named after this.
    pub fn taken_back(&self) -> String {
        let but = if self.is_empty() { "" } else { "除了下面点名的文件，" };
        let where_now = if self.notes.iter().any(|note| note.about == About::RecognizedAnew) { "现在这个文件夹里" } else { "" };
        format!("{but}{where_now}已经写进去的，内容都恢复成写回之前的了{NOT_KEPT}")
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
            (PUT_BACK, self.back.clone()),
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

/// After files that have their content again: they may have it from a backup, and that is all a backup has besides the
/// name, the attributes and the permission bits.
pub(super) const NOT_KEPT: &str = "（内容以外的，如修改时间、单独设的访问规则、附加数据流或扩展属性、压缩标记，不一定还在）";

/// `now`, the record of a write-back that is not in the folder, with what an earlier record told the user
/// of their own files: whatever happens next, they can still read which files have their content and where
/// the rest was put.
pub(super) fn still(earlier: &Theirs, during: &str, mut now: Value) -> Value {
    let said = Theirs::of(&now);
    let mut all = earlier.without(&said);
    if all.nothing_done() || now["state"] == "written" {
        return now;
    }
    let (message, words) = (text(&now, "message"), all.words(during));
    let whole = "，你的文件夹保持原样。";
    now["message"] = json!(if message.contains(whole) {
        message.replacen(whole, &format!("。{}。{words}", all.taken_back_by_name()), 1)
    } else {
        format!("{message}{words}{}", put_back_words(&all.back, during))
    });
    all.add(said);
    all.list(&mut now);
    now
}

/// What was done and undone again by a try that is not the one the rest is about. Not that they have their content
/// again: one that the undo of a deletion had put there is gone again.
pub(super) fn put_back_words(back: &[String], during: &str) -> String {
    if back.is_empty() {
        String::new()
    } else {
        let act = if during.ends_with("撤销") { "撤销" } else { "写回" };
        format!("{during}动过这些文件，又都退回到{act}之前的状态了：{}{NOT_KEPT}。", every(back))
    }
}
