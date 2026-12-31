//! What the user is told of files that a write-back or an undo cannot have now: which ones, what is in the way,
//! what every other file is meanwhile, and what they can do.

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::journal::{End, Now, is_absent, is_own, own};
use super::publish::{AWAY, every, half, half_undone, parents, target};
use super::said;
use super::writeback::is_in_the_way;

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
    /// What keeps some of `files` from being seen to, as far as it is known; and copies of other files that cannot be
    /// read, which can be what everything waits for.
    pub causes: Vec<Cause>,
    /// What the disk said, if it was not that a file is in use: whole sentences of [`disk_said`].
    pub error: Option<String>,
    /// The number of the error if it was that, or that a file is not to be had.
    pub code: Option<i32>,
    pub undo: bool,
}

/// Why one of the files of [`Held`] could not be seen to.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(super) struct Cause {
    path: String,
    why: Why,
    /// The number of the error that says so.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    code: Option<i32>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
enum Why {
    Denied(Denied),
    /// This copy of the program's own, a whole path, cannot be read now.
    Copy(String),
}

/// What is in the way of the file `rel`, for which the program has its own `copies`.
pub(super) fn cause(root: &Path, rel: &str, copies: impl Iterator<Item = PathBuf>) -> Option<Cause> {
    locked_copy(rel, copies).or_else(|| {
        let (why, code) = denial(root, rel).ok()?;
        Some(Cause { path: rel.to_string(), why: Why::Denied(why), code })
    })
}

/// One of the program's own `copies` for the file `rel` that is there and cannot be read now.
pub(super) fn locked_copy(rel: &str, copies: impl Iterator<Item = PathBuf>) -> Option<Cause> {
    let locked = |copy: PathBuf| {
        let error = crate::workspace_files::try_open_regular(&copy).err().filter(|e| !is_absent(e))?;
        Some((copy, error.raw_os_error()))
    };
    let (copy, code) = copies.filter_map(locked).last()?;
    Some(Cause { path: rel.to_string(), why: Why::Copy(copy.to_string_lossy().into_owned()), code })
}

impl Held {
    /// As [`unfinished`] has put it on the record.
    pub fn of(record: &Value) -> Held {
        let all = |key: &str| record[key].as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_string).collect();
        let seen = serde_json::from_value(record[SEEN].clone()).unwrap_or_default();
        let causes = serde_json::from_value(record[CAUSES].clone()).unwrap_or_default();
        let error = record[ERROR].as_str().map(str::to_string);
        let code = serde_json::from_value(record[CODE].clone()).unwrap_or_default();
        Held { files: all("notRestored"), gone: all(GONE), seen, rest: record[REST] == true, causes, error, code, undo: false }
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
        let free = self.help(&held);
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
        format!(
            "{unread}{}{beside}{free}{}{}{}",
            self.known(&held),
            self.others(&self.files),
            self.place(&inside),
            self.originals(|rel| held.contains(rel))
        )
    }

    /// `error` stopped it. That a copy of the program's own is in use is no error of the disk: then which one is told.
    pub fn broken(self, error: Option<&io::Error>) -> Held {
        let in_use = self.causes.iter().any(|cause| matches!(cause.why, Why::Copy(_)));
        let error = error.filter(|error| !(in_use && is_in_the_way(error))).map(disk_said);
        Held { error, ..self }
    }

    /// The same when something else than a program that has the files open is in the way.
    pub fn half_words(&self) -> String {
        let touched = |rel: &&String| !matches!(self.now(rel), Some(Now::Old | Now::Other));
        let below = |rel: &String| self.gone.iter().any(|dir| dir.is_empty() || parents(rel).any(|above| above == dir));
        let away = |rel: &String| below(rel) && matches!(self.now(rel), None | Some(Now::Unseen | Now::Absent));
        let (inside, files): (Vec<String>, Vec<String>) = self.files.iter().filter(touched).cloned().partition(away);
        let told: Vec<String> = files.iter().chain(&inside).cloned().collect();
        let new: Vec<String> = self
            .others_are(&told, |seen| !seen.was && !matches!(seen.end.now, Now::New | Now::Other))
            .map(|seen| seen.path.clone())
            .collect();
        let inside = if inside.is_empty() {
            String::new()
        } else {
            format!("这些文件跟着它不见了，还没恢复：{}。", every(&inside))
        };
        let new = if new.is_empty() {
            String::new()
        } else {
            format!("这些新文件要放在它里面，还没有写进去：{}。", every(&new))
        };
        let inside = format!("{inside}{new}");
        let error = self.error.as_deref().unwrap_or_default();
        let copies = self.copies(|_| true);
        let begun = if self.undo { half_undone(&files) } else { half(&files) };
        format!("{begun}{error}{}{copies}{}{}{}", self.known(&files), self.others(&told), self.place(&inside), self.originals(|_| true))
    }

    fn cause(&self, rel: &str) -> Option<&Cause> {
        self.causes.iter().find(|cause| cause.path == rel)
    }

    /// Which copies of the program's own cannot be read now, for `which` files.
    pub fn copies(&self, which: impl Fn(&String) -> bool) -> String {
        let mut out = String::new();
        for Cause { path: rel, why, code } in self.causes.iter().filter(|cause| which(&cause.path)) {
            if let Why::Copy(at) = why {
                out.push_str(&format!(
                    "收拾“{}”要用程序自己存的那一份，它在“{}”，现在读不了，多半是正被别的程序占用{}：请关掉用着它的程序。",
                    said::name(rel),
                    said::name(at),
                    said::aside(*code)
                ));
            }
        }
        out
    }

    /// What the user can do about each of `files`.
    fn help(&self, files: &[String]) -> String {
        let denied = |rel: &String| match self.cause(rel) {
            Some(Cause { why: Why::Denied(why), code, .. }) => Some((rel.clone(), Ok((why.clone(), *code)))),
            _ => None,
        };
        let mut out = self.copies(|rel| files.contains(rel));
        out.push_str(&in_words(&files.iter().filter_map(denied).collect::<Vec<_>>()));
        if files.iter().any(|rel| self.cause(rel).is_none()) {
            out.push_str(FREE);
            out.push_str(&said::sentence(self.code));
        }
        out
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

    /// Where the version from before is of every file that is not that one now. `told`: [`Self::copies`] is said of
    /// them.
    fn originals(&self, told: impl Fn(&String) -> bool) -> String {
        let (mut there, mut locked, mut lost) = (Vec::new(), Vec::new(), Vec::new());
        for seen in self.seen.iter().filter(|seen| seen.was && seen.end.now != Now::Old) {
            match (&seen.end.aside, &seen.end.copy) {
                (Some(rel), _) => there.push(format!("“{}”的是你的文件夹里的“{}”", said::name(&seen.path), said::name(rel))),
                (None, Some(at)) => there.push(format!("“{}”的在“{}”", said::name(&seen.path), said::name(at))),
                // Said with what helps.
                (None, None) if told(&seen.path) && matches!(self.cause(&seen.path), Some(Cause { why: Why::Copy(_), .. })) => {}
                (None, None) if seen.end.locked.is_some() => {
                    let (at, code) = (seen.end.locked.as_deref().unwrap_or_default(), seen.end.locked_code);
                    locked.push(format!("“{}”的在“{}”{}", said::name(&seen.path), said::name(at), said::aside(code)));
                }
                (None, None) => lost.push(seen.path.clone()),
            }
        }
        let which = if self.undo { "撤销之前的那份" } else { "写回之前的那份" };
        let mut out = String::new();
        if !there.is_empty() {
            out.push_str(&format!("{which}还在：{}。", there.join("，")));
        }
        if !locked.is_empty() {
            out.push_str(&format!("{which}现在读不了，多半是正被别的程序占用，请关掉用着它的程序：{}。", locked.join("，")));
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
        let dirs: Vec<String> = self.gone.iter().map(|dir| format!("“{}”", said::name(dir))).collect();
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
/// Where it has [`Held::causes`].
pub(super) const CAUSES: &str = "filesInTheWay";
/// Where it has [`Held::error`].
pub(super) const ERROR: &str = "diskError";
/// Where it has [`Held::code`].
pub(super) const CODE: &str = "inTheWayCode";
/// Why a record is `unfinished`: `"stuck"`, `"half"`, or `"away"`. Stripped from what is shown.
pub(super) const WHY: &str = "unfinishedWhy";

/// What the system does not let the program do, as opposed to another program that has the file open: that denies it
/// with another error. Mostly the user has no right to, but nobody can tell that from the other reasons there are.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
enum Denied {
    Read,
    /// To rename it or delete it, and that is how it is replaced.
    Replace,
    /// To make a file or a folder in this one, which every way of replacing a file needs. Empty: the user's own.
    Add(String),
}

fn is_denied(error: &io::Error) -> bool {
    error.kind() == io::ErrorKind::PermissionDenied
}

/// With the number of the error. `Err`: it is not that, but the program was refused the file all the same, or (`None`)
/// was not. Read-only variant for `look_only`, which never renames, deletes, or creates files in the user's folder.
fn read_denial(root: &Path, rel: &str) -> Asked {
    let path = target(root, rel);
    let read = crate::workspace_files::try_open_regular(&path).err();
    if let Some(e) = read.as_ref().filter(|e| is_denied(e)) {
        return Ok((Denied::Read, e.raw_os_error()));
    }
    Err(read.filter(is_in_the_way).and_then(|e| e.raw_os_error()))
}

/// With the number of the error. `Err`: it is not that, but the program was refused the file all the same, or (`None`)
/// was not.
fn denial(root: &Path, rel: &str) -> Result<(Denied, Option<i32>), Option<i32>> {
    let path = target(root, rel);
    let read = crate::workspace_files::try_open_regular(&path).err();
    if let Some(e) = read.as_ref().filter(|e| is_denied(e)) {
        return Ok((Denied::Read, e.raw_os_error()));
    }
    let held = contain::volume::hold(&path).err();
    if let Some(e) = held.as_ref().filter(|e| is_denied(e)) {
        return Ok((Denied::Replace, e.raw_os_error()));
    }
    if let Some((dir, e)) = closed_folder(root, rel) {
        return Ok((Denied::Add(dir), e.raw_os_error()));
    }
    Err(read.or(held).filter(is_in_the_way).and_then(|e| e.raw_os_error()))
}

/// The folder in which the file `rel`, or the first folder on the way to it that is not there, would be made, if the
/// system does not let the program do that. Only asked for: nothing is made.
fn closed_folder(root: &Path, rel: &str) -> Option<(String, io::Error)> {
    let above: Vec<&str> = parents(rel).collect();
    let there = above.iter().rev().find(|dir| target(root, dir).is_dir()).copied().unwrap_or_default();
    let dir = if there.is_empty() { root.to_path_buf() } else { target(root, there) };
    #[cfg(windows)]
    let refused = {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_ADD_FILE: u32 = 0x2;
        const FILE_ADD_SUBDIRECTORY: u32 = 0x4;
        const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
        let right = if above.last().is_none_or(|dir| *dir == there) { FILE_ADD_FILE } else { FILE_ADD_SUBDIRECTORY };
        std::fs::OpenOptions::new().access_mode(right).share_mode(7).custom_flags(FILE_FLAG_BACKUP_SEMANTICS).open(dir).map(drop)
    };
    #[cfg(unix)]
    let refused = {
        use nix::unistd::{AccessFlags, access};
        access(&dir, AccessFlags::W_OK | AccessFlags::X_OK).map_err(io::Error::from)
    };
    refused.err().filter(is_denied).map(|e| (there.to_string(), e))
}

/// `what` the system refuses, of which the user can only be told what it may be, and what helps.
fn refused(what: &str, code: Option<i32>, whose: &str, or: &str) -> String {
    format!(
        "系统不让程序{what}。多半是没有权限{}：请检查{whose}的权限，设了“拒绝”的要去掉；属于别的用户时，请那个用户或管理员来改。权限没问题的话，可能是{or}被安全软件拦住了。",
        said::with_number(code)
    )
}

fn no_new_files(folders: &[String], code: Option<i32>) -> String {
    let each: Vec<String> =
        folders.iter().map(|dir| if dir.is_empty() { "你的文件夹".into() } else { format!("子文件夹“{}”", said::name(dir)) }).collect();
    refused(&format!("在{}里新建文件", each.join("、")), code, "这个位置", "")
}

fn classify_denied(all: Vec<(String, Asked)>, code: Option<i32>, then: &str) -> (String, Vec<String>, Vec<String>, Option<i32>) {
    let mut out = in_words(&all);
    if !out.is_empty() {
        out.push_str(then);
    }
    let now = all.iter().find_map(|(_, why)| why.as_ref().err().copied().flatten());
    let code = code.filter(|_| out.is_empty()).or(now);
    let (denied_files, open_files): (Vec<_>, Vec<_>) = all.into_iter().partition(|(_, why)| why.is_ok());
    let denied_files = denied_files.into_iter().map(|(rel, _)| rel).collect();
    let open_files = open_files.into_iter().map(|(rel, _)| rel).collect();
    (out, denied_files, open_files, code)
}

/// Why nothing was done with those of `busy` that the system does not let the program have, and what helps; the denied
/// list; and the others, which another program has open, with the number of the error: `code`, if it can only be
/// theirs, or what one of them says now. `then`: what to do after that.
pub(super) fn denied(root: &Path, busy: &[String], code: Option<i32>, then: &str) -> (String, Vec<String>, Vec<String>, Option<i32>) {
    // Asked once: each file is told in one way.
    let all: Vec<_> = busy.iter().map(|rel| (rel.clone(), denial(root, rel))).collect();
    classify_denied(all, code, then)
}

/// Read-only counterpart of [`denied`] for `look_only`: only reports read denial or file-in-use,
/// never replace/delete or folder-creation denial.
pub(super) fn read_denied(root: &Path, busy: &[String], code: Option<i32>, then: &str) -> (String, Vec<String>, Vec<String>, Option<i32>) {
    let all: Vec<_> = busy.iter().map(|rel| (rel.clone(), read_denial(root, rel))).collect();
    classify_denied(all, code, then)
}

type Asked = Result<(Denied, Option<i32>), Option<i32>>;

fn in_words(all: &[(String, Asked)]) -> String {
    let denied = || all.iter().filter_map(|(rel, why)| why.as_ref().ok().map(|(why, code)| (rel, why, *code)));
    let mut out = String::new();
    for (which, what) in [(Denied::Read, "读取"), (Denied::Replace, "改名或删除")] {
        let files: Vec<String> = denied().filter(|(_, why, _)| **why == which).map(|(rel, ..)| rel.clone()).collect();
        if !files.is_empty() {
            let code = denied().filter(|(_, why, _)| **why == which).find_map(|(.., code)| code);
            out.push_str(&refused(&format!("{what}“{}”", every(&files)), code, "它和所在文件夹", "别的程序正要删除它，或者"));
        }
    }
    let folders: BTreeMap<String, Option<i32>> =
        denied().filter_map(|(_, why, code)| if let Denied::Add(dir) = why { Some((dir.clone(), code)) } else { None }).collect();
    if !folders.is_empty() {
        let code = folders.values().find_map(|code| *code);
        out.push_str(&no_new_files(&folders.into_keys().collect::<Vec<_>>(), code));
    }
    out
}

/// What the disk said, and of which disk: the one of the program's data is not the one of the user's folder, and no
/// file of theirs has anything to do with it.
pub(super) fn disk_said(error: &io::Error) -> String {
    let said = said::error(error);
    if is_own(error) {
        format!("程序数据所在的磁盘报错：{said}。请先看看那个磁盘满没满、有没有别的问题。")
    } else {
        format!("磁盘报错：{said}。")
    }
}

/// What the disk said while the program was at work on `at` (a folder ends with `/`), one of `files` or beside it.
/// Without `at` it was at work on what it stores itself.
pub(super) fn disk_error(root: &Path, files: &[String], at: Option<&str>, error: io::Error) -> String {
    let Some(at) = at else { return disk_said(&own(error)) };
    if is_denied(&error) {
        let folders: BTreeSet<String> = files.iter().filter_map(|rel| closed_folder(root, rel)).map(|(dir, _)| dir).collect();
        if !folders.is_empty() {
            return no_new_files(&folders.into_iter().collect::<Vec<_>>(), error.raw_os_error());
        }
        if !at.ends_with('/') {
            let (why, ..) = denied(root, &[at.to_string()], None, "");
            if !why.is_empty() {
                return why;
            }
        }
    }
    let error = said::error(&error);
    match at {
        "/" => format!("在你的文件夹里试着新建临时文件时，磁盘报错：{error}。"),
        at => match at.strip_suffix('/') {
            Some(dir) => format!("在子文件夹“{}”里试着新建临时文件时，磁盘报错：{error}。", said::name(dir)),
            None => format!("处理“{}”和它旁边的临时文件时，磁盘报错：{error}。", said::name(at)),
        },
    }
}

/// Read-only counterpart of [`disk_error`] for `look_only`: only describes reading the user's
/// folder/file or errors on the program's own data disk; never mentions creating temp files or
/// writing/modifying anything in the user's folder.
pub(super) fn look_disk_error(at: Option<&str>, error: io::Error) -> String {
    let Some(at) = at else { return disk_said(&own(error)) };
    if is_denied(&error) {
        if let Some(dir) = at.strip_suffix('/') {
            let place = if dir.is_empty() { "你的文件夹".into() } else { format!("子文件夹“{}”", said::name(dir)) };
            return refused(&format!("读取{place}"), error.raw_os_error(), "这个位置", "");
        }
        return in_words(&[(at.to_string(), Ok((Denied::Read, error.raw_os_error())))]);
    }
    let error = said::error(&error);
    match at {
        "/" => format!("读你的文件夹时，磁盘报错：{error}。"),
        at => match at.strip_suffix('/') {
            Some(dir) => format!("读子文件夹“{}”时，磁盘报错：{error}。", said::name(dir)),
            None => format!("读“{}”时，磁盘报错：{error}。", said::name(at)),
        },
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;
    use crate::util::{NoRight, test_dir};

    // Case 1 (Windows): file is readable, but rename/delete is denied.
    // On Unix `contain::volume::hold` is a no-op returning `Ok(None)`, so `Denied::Replace` only exists on Windows.
    #[cfg(windows)]
    #[test]
    fn read_denied_ignores_replace_denial_while_denied_reports_it() {
        let root = test_dir("held-read-replace");
        fs::create_dir_all(root.join("sub")).unwrap();
        let file = root.join("sub/a.txt");
        fs::write(&file, "hello").unwrap();
        let _guard = NoRight::to_replace(&file);

        let busy = vec!["sub/a.txt".to_string()];
        let (read_msg, read_denied_files, read_open, _) = read_denied(&root, &busy, None, "然后重试。");
        assert!(read_msg.is_empty(), "read_denied must stay empty when file is readable: {read_msg}");
        assert!(read_denied_files.is_empty(), "read_denied denied list must be empty: {read_denied_files:?}");
        assert_eq!(read_open, busy);

        // Control: real write-back `denied` reports replace/delete denial for the exact same fixture.
        let (write_msg, write_denied_files, write_open, _) = denied(&root, &busy, None, "然后重试。");
        assert!(write_msg.contains("改名或删除"), "control denied must report replace denial: {write_msg}");
        assert_eq!(write_denied_files, busy);
        assert!(write_open.is_empty(), "control open list must be empty: {write_open:?}");
    }

    // Case 2 (Windows & Unix): file is readable, but parent folder denies creating new files.
    #[test]
    fn read_denied_ignores_folder_add_denial_while_denied_reports_it() {
        let root = test_dir("held-read-add");
        let sub = root.join("sub");
        fs::create_dir_all(&sub).unwrap();
        fs::write(sub.join("a.txt"), "hello").unwrap();
        let _guard = NoRight::to_add(&sub);

        let busy = vec!["sub/a.txt".to_string()];
        let (read_msg, read_denied_files, read_open, _) = read_denied(&root, &busy, None, "然后重试。");
        assert!(read_msg.is_empty(), "read_denied must stay empty when folder denies new files: {read_msg}");
        assert!(read_denied_files.is_empty(), "read_denied denied list must be empty: {read_denied_files:?}");
        assert_eq!(read_open, busy);

        // Control: real write-back `denied` reports folder-creation denial for the exact same fixture.
        let (write_msg, write_denied_files, write_open, _) = denied(&root, &busy, None, "然后重试。");
        assert!(write_msg.contains("新建文件"), "control denied must report add-file denial: {write_msg}");
        assert_eq!(write_denied_files, busy);
        assert!(write_open.is_empty(), "control open list must be empty: {write_open:?}");
    }

    // Case 3 (Windows & Unix): file itself is unreadable.
    #[test]
    fn read_denied_reports_unreadable_file_without_write_reasons() {
        let root = test_dir("held-read-unreadable");
        let sub = root.join("sub");
        fs::create_dir_all(&sub).unwrap();
        let file = sub.join("a.txt");
        fs::write(&file, "hello").unwrap();
        let _guard = NoRight::new(&file);

        let busy = vec!["sub/a.txt".to_string()];
        let (read_msg, read_denied_files, read_open, _) = read_denied(&root, &busy, None, "然后重试。");
        assert!(read_msg.contains("系统不让程序读取“sub/a.txt”"), "expected read-denial message: {read_msg}");
        assert!(!read_msg.contains("改名或删除"), "read_denied must not mention replace/delete: {read_msg}");
        assert!(!read_msg.contains("新建"), "read_denied must not mention creating files: {read_msg}");
        assert_eq!(read_denied_files, busy);
        assert!(read_open.is_empty(), "open list must be empty: {read_open:?}");
    }

    // Unix-specific coverage (verified on Unix/macOS CI): non-writable directory (0o555) vs unreadable file (0o000).
    #[cfg(unix)]
    #[test]
    fn unix_read_denied_ignores_readonly_dir_and_reports_unreadable_file() {
        let root = test_dir("held-unix-read-denied");
        let sub = root.join("sub");
        fs::create_dir_all(&sub).unwrap();
        let file = sub.join("a.txt");
        fs::write(&file, "hello").unwrap();
        let busy = vec!["sub/a.txt".to_string()];

        {
            let _dir_guard = NoRight::to_add(&sub);
            let (read_msg, read_denied_files, read_open, _) = read_denied(&root, &busy, None, "然后重试。");
            assert!(read_msg.is_empty(), "unix read_denied must stay empty on 0o555 dir: {read_msg}");
            assert!(read_denied_files.is_empty());
            assert_eq!(read_open, busy);

            let (write_msg, write_denied_files, write_open, _) = denied(&root, &busy, None, "然后重试。");
            assert!(write_msg.contains("新建文件"), "unix control denied must report add-file denial: {write_msg}");
            assert_eq!(write_denied_files, busy);
            assert!(write_open.is_empty());
        }

        {
            let _file_guard = NoRight::new(&file);
            let (read_msg, read_denied_files, read_open, _) = read_denied(&root, &busy, None, "然后重试。");
            assert!(read_msg.contains("系统不让程序读取“sub/a.txt”"), "unix read_denied expected read denial: {read_msg}");
            assert!(!read_msg.contains("改名或删除") && !read_msg.contains("新建"), "{read_msg}");
            assert_eq!(read_denied_files, busy);
            assert!(read_open.is_empty());
        }
    }
}
