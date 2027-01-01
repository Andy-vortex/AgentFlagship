//! Which write-backs can no longer be undone once old content is cleared, and which versions of the user's own
//! files are kept with them (LK3-3A, plan 5.3). Only reads; whoever deletes or saves comes later.
//!
//! - One file to clear is enough for the whole record: with a part of it an undo would do half of its work.
//! - `rescued` and `replaced` are the user's own versions, perhaps the only ones. Every one of a listed record is
//!   named, also those that its journal does not know of. So is a backup in `pre/` that the user may have been sent to
//!   ([`told_of`]).
//! - Whether a record holds something is told by its journal: the paths and blob ids there, and the names in
//!   `replaced/`. If that says no, a version that is missing changes nothing: the user may have moved it away.
//! - What cannot be read is neither "holds it" nor "does not": it is in [`Keep::Unsure`], which no caller gets past
//!   without a look, as there is no way to the records but through a `match`.
//! - What is to be cleared is told by path and by the blob ids of the plan, as `git_dir::inspect_writeback_history`
//!   does. Nothing is guessed from what is in a file.
//!
//! A write-back that is not over is in `journal/`, not here: the caller settles those first (plan 5.1, 3).

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use super::super::files;
use super::super::journal::{self, Journal, JournalOp, JournalState};
use super::super::names::is_spelling;
use super::super::publish::{HISTORY, REPLACED};
use super::super::registry;
use super::super::writeback::volume_ignores_case;
use super::git_dir::{inspect_rescued_and_replaced, validate_rel_path};
use super::plan::{Presence, PurgeTarget, UnclearReason, UserBackupKind};

const RESCUED: &str = "rescued";
const PRE: &str = "pre";

/// The records that hold something to clear.
#[must_use]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Keep {
    /// Everything was read: these and no others, each with all of the user's versions.
    Certain { records: Vec<AffectedRecord> },
    /// `records` do hold something to clear, but there may be more of them, or more versions in them. `unclear` is
    /// never empty and says where.
    Unsure { records: Vec<AffectedRecord>, unclear: Vec<Unclear> },
}

impl Keep {
    pub fn is_certain(&self) -> bool {
        matches!(self, Keep::Certain { .. })
    }
}

/// A write-back (or an undo) whose record goes as a whole.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct AffectedRecord {
    pub record_id: String,
    pub created_at_ms: i64,
    pub matched_paths: Vec<String>,
    /// To be saved elsewhere or given up by the user, one by one, before the record may go.
    pub versions: Vec<UserVersion>,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct UserVersion {
    pub source: Source,
    /// The user's file it is a version of; `None`: the record does not say.
    pub path: Option<String>,
    /// Where it is, in the project's data folder, with `/`.
    pub stored_at: String,
    pub content: Content,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Source {
    /// Set aside because it was neither the old content nor the member's.
    Rescued,
    /// Replaced by the member's with the user's consent.
    Replaced,
    /// The backup from before the write-back, when the user's file may be nowhere else.
    Pre,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum Content {
    /// Read from the first byte to the last just now.
    Readable {
        bytes: u64,
    },
    Unreadable {
        why: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Unclear {
    pub about: About,
    /// Never empty.
    pub reasons: Vec<UnclearReason>,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum About {
    /// Not of one record: what is to be cleared is not fully known, or the records cannot be listed.
    Everything,
    /// Whether this record holds something to clear: its journal cannot be read, or a path in it cannot be judged. It
    /// is not among the records.
    Record(String),
    /// This record is among the records, but its versions are not all known or not all readable.
    VersionsOf(String),
}

/// Looks through the records in `project_data_dir` (`<data>/local/<id>`) for what `targets` says is to be cleared.
/// `user_root` is only asked whether its disk tells `A.txt` from `a.txt`.
pub fn look(project_data_dir: &Path, user_root: &Path, targets: &Presence<PurgeTarget>) -> Keep {
    let mut general = targets.reasons().to_vec();
    let wanted = Wanted::new(targets.items(), Case::of(user_root), &mut general);
    let mut records = Vec::new();
    let mut unclear = Vec::new();

    if let Some(mut ids) = list_records(project_data_dir, &mut general) {
        let mut kept = kept_files(project_data_dir, &mut ids, &mut general);
        for id in ids {
            let seen = look_at(project_data_dir, &id, &wanted, kept.remove(&id).unwrap_or_default());
            let mut reasons = seen.reasons;
            let about = if seen.matched.is_empty() {
                // It is known not to hold anything, whatever else of it is missing.
                if reasons.is_empty() {
                    continue;
                }
                About::Record(id)
            } else {
                reasons.extend(seen.version_reasons);
                records.push(AffectedRecord {
                    record_id: id.clone(),
                    created_at_ms: seen.created_at_ms,
                    matched_paths: seen.matched.into_iter().collect(),
                    versions: seen.versions,
                });
                About::VersionsOf(id)
            };
            add(&mut unclear, about, reasons);
        }
    }
    add(&mut unclear, About::Everything, general);
    unclear.sort();
    if unclear.is_empty() { Keep::Certain { records } } else { Keep::Unsure { records, unclear } }
}

fn add(unclear: &mut Vec<Unclear>, about: About, mut reasons: Vec<UnclearReason>) {
    reasons.sort();
    reasons.dedup();
    if !reasons.is_empty() {
        unclear.push(Unclear { about, reasons });
    }
}

/// Whether the disk of the user's folder takes two names that differ in case for one file. Where it does, a file that
/// was only renamed in its case (`foo.txt` to clear, `Foo.txt` still in use) is one file with one past: a record of
/// either name goes (ruling 5 of LK3-3A: rather one too many than content left behind).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Case {
    Ignored,
    Told,
    /// The folder is not there to ask.
    Unknown,
}

impl Case {
    fn of(user_root: &Path) -> Case {
        match registry::in_place(user_root) {
            false => Case::Unknown,
            true if volume_ignores_case(user_root) => Case::Ignored,
            true => Case::Told,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Holds {
    Yes,
    No,
    /// It does if the disk ignores case, and nobody knows whether it does.
    Perhaps,
}

/// What is to be cleared.
struct Wanted<'a> {
    case: Case,
    paths: BTreeSet<&'a str>,
    /// The same by [`inert`], so that not every path is compared with every other.
    alike: BTreeMap<String, Vec<&'a str>>,
    blobs: BTreeSet<&'a str>,
}

/// What every spelling of a path has in common: no case and no accent changes these.
fn inert(rel: &str) -> String {
    rel.chars().filter(|c| matches!(c, '/' | '.' | '0'..='9')).collect()
}

impl<'a> Wanted<'a> {
    fn new(targets: &'a [PurgeTarget], case: Case, reasons: &mut Vec<UnclearReason>) -> Wanted<'a> {
        let mut wanted = Wanted { case, paths: BTreeSet::new(), alike: BTreeMap::new(), blobs: BTreeSet::new() };
        for target in targets {
            if let Err(why) = validate_rel_path(&target.path) {
                reasons.push(UnclearReason::new("targets", why));
            }
            wanted.paths.insert(&target.path);
            wanted.alike.entry(inert(&target.path)).or_default().push(&target.path);
            wanted.blobs.extend(target.blob_oids.iter().map(String::as_str));
        }
        wanted
    }

    fn holds(&self, rel: &str) -> Holds {
        if self.paths.contains(rel) {
            return Holds::Yes;
        }
        if self.case == Case::Told {
            return Holds::No;
        }
        // In ASCII another spelling is as long: a quick no for most.
        let may_be = |path: &str| path.len() == rel.len() || !path.is_ascii() || !rel.is_ascii();
        let alike = self.alike.get(&inert(rel)).is_some_and(|paths| paths.iter().any(|path| may_be(path) && is_spelling(path, rel)));
        match (alike, self.case) {
            (false, _) => Holds::No,
            (true, Case::Ignored) => Holds::Yes,
            (true, _) => Holds::Perhaps,
        }
    }

    fn holds_blob(&self, oid: Option<&String>) -> bool {
        oid.is_some_and(|oid| self.blobs.contains(oid.as_str()))
    }
}

/// The names in `history/`, files left out. `None`: nobody can say which records there are.
fn list_records(project_data_dir: &Path, reasons: &mut Vec<UnclearReason>) -> Option<BTreeSet<String>> {
    let mut fail = |why: String| {
        reasons.push(UnclearReason::new("writeback_history", why));
        None
    };
    // A data folder that is not there has no records only if it is the right one: that is not known here.
    match fs::symlink_metadata(project_data_dir) {
        Ok(meta) if meta.is_dir() => {}
        Ok(_) => return fail("项目的数据目录不是普通目录".into()),
        Err(e) => return fail(format!("无法读取项目的数据目录：{e}")),
    }
    let history = project_data_dir.join(HISTORY);
    match files::is_link(&history) {
        Ok(true) => return fail("history 目录是链接，不跟随".into()),
        Err(e) => return fail(format!("无法检查 history 目录：{e}")),
        Ok(false) => {}
    }
    let entries = match fs::read_dir(&history) {
        Ok(entries) => entries,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Some(BTreeSet::new()),
        Err(e) => return fail(format!("无法读取 history 目录：{e}")),
    };
    let mut ids = BTreeSet::new();
    for entry in entries {
        let entry = match entry {
            Ok(entry) => entry,
            Err(e) => return fail(format!("枚举 history 目录失败：{e}")),
        };
        // One that cannot be asked what it is stays in, and is unclear by itself.
        if !matches!(fs::symlink_metadata(entry.path()), Ok(meta) if meta.is_file()) {
            ids.insert(entry.file_name().to_string_lossy().into_owned());
        }
    }
    Some(ids)
}

/// What lies in `rescued/` and `replaced/` of one record, by its path there, and what could not be read of it.
#[derive(Default)]
struct Files {
    rescued: BTreeSet<String>,
    replaced: BTreeSet<String>,
    reasons: Vec<UnclearReason>,
}

/// The files of every record. One that has only files in `replaced/` is added to `ids`: it has no journal, which is
/// for [`look_at`] to say.
fn kept_files(project_data_dir: &Path, ids: &mut BTreeSet<String>, general: &mut Vec<UnclearReason>) -> BTreeMap<String, Files> {
    let found = inspect_rescued_and_replaced(project_data_dir);
    let mut kept: BTreeMap<String, Files> = BTreeMap::new();
    for item in found.items() {
        match (item.kind, &item.record_id) {
            (UserBackupKind::Rescued, Some(id)) => {
                kept.entry(id.clone()).or_default().rescued.insert(item.rel_path.clone());
            }
            (UserBackupKind::Replaced, _) => {
                // A file right in `replaced/` is of no record and goes with none.
                let Some((id, rel)) = item.rel_path.split_once('/') else { continue };
                ids.insert(id.to_string());
                kept.entry(id.to_string()).or_default().replaced.insert(rel.to_string());
            }
            (UserBackupKind::Rescued, None) => general.push(UnclearReason::new(&item.rel_path, "不知道属于哪一次写回")),
        }
    }
    for reason in found.reasons() {
        // `rescued:<id>[:<file>]` and `replaced:<id>[/<file>]`. One that is of no known record is of all.
        let at = reason.where_at.as_str();
        let rescued = at.strip_prefix("rescued:").and_then(|rest| rest.split(':').next());
        let id = rescued.or_else(|| at.strip_prefix("replaced:").and_then(|rest| rest.split('/').next()));
        match id.filter(|id| ids.contains(*id)) {
            Some(id) => kept.entry(id.to_string()).or_default().reasons.push(reason.clone()),
            None => general.push(reason.clone()),
        }
    }
    kept
}

#[derive(Default)]
struct Seen {
    created_at_ms: i64,
    matched: BTreeSet<String>,
    versions: Vec<UserVersion>,
    /// Why it cannot be told whether the record holds something to clear.
    reasons: Vec<UnclearReason>,
    /// Why not all of the user's versions are known or readable: of no weight for a record that stays.
    version_reasons: Vec<UnclearReason>,
}

impl Seen {
    fn unclear(&mut self, at: &str, why: impl Into<String>) {
        self.reasons.push(UnclearReason::new(at, why));
    }

    /// Notes `shown` if `rel` is to be cleared.
    fn compare(&mut self, wanted: &Wanted<'_>, at: &str, rel: &str, shown: &str) {
        if let Err(why) = validate_rel_path(rel) {
            self.unclear(at, why);
        }
        match wanted.holds(rel) {
            Holds::Yes => {
                self.matched.insert(shown.to_string());
            }
            Holds::No => {}
            Holds::Perhaps => self.unclear(at, format!("{rel} 与要清的路径只差大小写或字母写法，而你的文件夹不在原处，分不清是不是同一个")),
        }
    }

    fn unclear_version(&mut self, at: &str, why: impl Into<String>) {
        self.version_reasons.push(UnclearReason::new(at, why));
    }

    fn version(&mut self, source: Source, path: Option<String>, stored_at: String, content: Content) {
        if let Content::Unreadable { why } = &content {
            self.unclear_version(&stored_at, why);
        }
        self.versions.push(UserVersion { source, path, stored_at, content });
    }
}

fn look_at(project_data_dir: &Path, id: &str, wanted: &Wanted<'_>, kept: Files) -> Seen {
    let at = format!("{HISTORY}/{id}");
    let dir = project_data_dir.join(HISTORY).join(id);
    let mut seen = Seen { version_reasons: kept.reasons, ..Seen::default() };
    match files::is_link(&dir) {
        Ok(false) => {}
        Ok(true) => {
            seen.unclear(&at, "写回记录目录是链接，不跟随");
            return seen;
        }
        Err(e) => {
            seen.unclear(&at, format!("无法读取写回记录目录：{e}"));
            return seen;
        }
    }
    let record = match journal::read(&dir) {
        Ok(record) => record,
        Err(e) => {
            seen.unclear(&at, format!("无法读取 journal.json：{e}"));
            return seen;
        }
    };
    seen.created_at_ms = record.created_at_ms;

    for op in &record.ops {
        seen.compare(wanted, &at, &op.path, &op.path);
        if op.place() != op.path {
            seen.compare(wanted, &at, op.place(), &op.path);
        }
        if wanted.holds_blob(op.old_hash.as_ref()) || wanted.holds_blob(op.new_hash.as_ref()) {
            seen.matched.insert(op.path.clone());
        }
    }

    // What the journal says was replaced, and then what lies there without its word.
    let (mut rescued, mut replaced) = (kept.rescued, kept.replaced);
    let (replaced_at, replaced_dir) = (format!("{REPLACED}/{id}"), project_data_dir.join(REPLACED).join(id));
    for op in record.ops.iter().filter(|op| op.replaced && validate_rel_path(op.place()).is_ok()) {
        let content = claim(&mut replaced, &replaced_dir, op.place());
        seen.version(Source::Replaced, Some(op.path.clone()), format!("{replaced_at}/{}", op.place()), content);
    }
    for rel in replaced {
        let stored_at = format!("{replaced_at}/{rel}");
        seen.compare(wanted, &stored_at, &rel, &rel);
        let content = read_through(&replaced_dir, &rel);
        seen.version(Source::Replaced, Some(rel), stored_at, content);
    }
    if seen.matched.is_empty() {
        return seen;
    }

    let (rescued_at, rescued_dir) = (format!("{at}/{RESCUED}"), dir.join(RESCUED));
    for op in &record.ops {
        for rel in &op.rescued {
            let Some(name) = plain_name(rel, RESCUED) else {
                seen.unclear_version(&at, format!("记录里另存的位置不对：{rel:?}"));
                continue;
            };
            let content = claim(&mut rescued, &rescued_dir, name);
            seen.version(Source::Rescued, Some(op.path.clone()), format!("{rescued_at}/{name}"), content);
        }
    }
    for name in rescued {
        // `<number of the op>-<name>` (`writeback::place::rescue_file`), copied before it got into the journal.
        let op = name.split_once('-').and_then(|(k, _)| record.ops.get(k.parse::<usize>().ok()?));
        let content = read_through(&rescued_dir, &name);
        seen.version(Source::Rescued, op.map(|op| op.path.clone()), format!("{rescued_at}/{name}"), content);
    }
    for op in &record.ops {
        for rel in told_of(&record, op) {
            let stored_at = format!("{at}/{rel}");
            if seen.versions.iter().any(|known| known.stored_at == stored_at) {
                continue;
            }
            if let Some(name) = plain_name(rel, PRE) {
                seen.version(Source::Pre, Some(op.path.clone()), stored_at, read_backup(&dir.join(PRE), name));
            } else if plain_name(rel, RESCUED).is_some() {
                // All that is in `rescued/` is named already.
                seen.version(Source::Rescued, Some(op.path.clone()), stored_at, gone());
            } else {
                seen.unclear_version(&at, format!("记录里原来内容的位置不对：{rel:?}"));
            }
        }
    }
    seen.versions.sort();
    seen
}

/// Where the user may have been told that the content from before the write-back is (`publish::Place::ended` and
/// `held`, out of `End`). Also of a record that was carried through in the end, which is told of no backup: while it
/// was still open it may have been, and the journal does not say. One that was closed without a last look was looked
/// at again whenever it was told of: then any backup may have been named. Only of one that went through at the first
/// try (`Applied`) is it certain that nothing was.
fn told_of<'a>(record: &Journal, op: &'a JournalOp) -> Vec<&'a String> {
    match &op.end {
        Some(end) => end.copy.iter().chain(&end.locked).collect(),
        None if record.state == JournalState::Applied => Vec::new(),
        None => op.pre.iter().collect(),
    }
}

/// The name in `<folder>/<name>`, if `rel` is that and nothing else.
fn plain_name<'a>(rel: &'a str, folder: &str) -> Option<&'a str> {
    let name = rel.strip_prefix(folder)?.strip_prefix('/')?;
    validate_rel_path(name).is_ok_and(|parts| parts.len() == 1).then_some(name)
}

fn read_backup(pre: &Path, name: &str) -> Content {
    match files::is_link(pre) {
        Ok(false) => read_through(pre, name),
        Ok(true) => Content::Unreadable { why: "pre 目录是链接，不跟随".into() },
        Err(e) => Content::Unreadable { why: format!("无法检查 pre 目录：{e}") },
    }
}

fn gone() -> Content {
    Content::Unreadable { why: "记录里有它，但文件不在或够不着".into() }
}

/// Takes `rel`, which the journal names, out of the files that were `found` in `root`, and reads it. Only what was
/// found is opened: no link leads to it. The folder may have been made under another spelling of its name.
fn claim(found: &mut BTreeSet<String>, root: &Path, rel: &str) -> Content {
    let name = found.get(rel).cloned().or_else(|| {
        let there = fs::symlink_metadata(under(root, rel)).is_ok();
        found.iter().find(|name| there && is_spelling(name, rel)).cloned()
    });
    match name {
        Some(name) => {
            found.remove(&name);
            read_through(root, &name)
        }
        None => gone(),
    }
}

fn under(root: &Path, rel: &str) -> PathBuf {
    rel.split('/').fold(root.to_path_buf(), |path, part| path.join(part))
}

fn read_through(root: &Path, rel: &str) -> Content {
    let path = under(root, rel);
    let read = || -> io::Result<usize> {
        // Nothing that waits for a writer is opened.
        if !fs::symlink_metadata(&path)?.is_file() {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "不是普通文件"));
        }
        fs::read(&path).map(|content| content.len())
    };
    match read() {
        Ok(bytes) => Content::Readable { bytes: bytes as u64 },
        Err(e) => Content::Unreadable { why: format!("读不出：{e}") },
    }
}

#[cfg(test)]
#[path = "keep_tests.rs"]
mod tests;
