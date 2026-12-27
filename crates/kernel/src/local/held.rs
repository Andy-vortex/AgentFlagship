//! What the user is told of files that a write-back or an undo cannot have now: which ones, what is in the way,
//! what every other file is meanwhile, and what they can do.

use std::io;
use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::journal::{End, Now};
use super::publish::{AWAY, every, half, parents, target};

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

/// Files that could not be put back: nobody may take them for the user's own.
fn not_back(left: &[String]) -> String {
    if left.is_empty() {
        return String::new();
    }
    format!("这些文件现在读不了、改不了或者被别的程序占用，还没恢复：{}，它们现在可能是成员写的内容。", every(left))
}

/// What the user can do about files that are [`not_back`].
pub(super) const FREE: &str = "请关掉正在用这些文件的程序；没有读写权限的，请先加上权限。";
/// Where a record has [`Held::gone`].
pub(super) const GONE: &str = "goneFolders";
/// Where it has [`Held::seen`].
pub(super) const SEEN: &str = "filesSeen";
/// Where it has [`Held::rest`].
pub(super) const REST: &str = "restAsBefore";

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
