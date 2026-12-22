//! Puts a delivery that passed its review into the user's folder (design 4.5). The order is fixed: the
//! folder first, from a journal that is on disk before anything is touched, then the internal copy goes
//! forward to the same commit, then the journal is filed under `history/` for an undo. Whatever stops in
//! between, the journal says afterwards what happened.
//!
//! Only two places may call [`land`]: the end of a run whose plan the user approved themself, and the
//! user's own click in the recovery list. `publish_tests.rs` reads the sources to hold that.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use serde_json::{Value, json};

use super::journal::{self, JournalState, OpKind};
use super::mirror::out::{self, Recorded};
use super::mirror::{Area, MirrorError};
use super::registry::{self, LocalProject};
use super::scan::Native;
use super::work::{self, Hold};
use super::writeback::{Change, Conflict, ConflictReason, MODE_FILE, MODE_LINK, MODE_SUBMODULE, Outcome, Refusal, RefusalReason, Request};
use super::writeback::{WritebackError, Writer};
use super::{drift, files, jobs, lock};
use crate::orchestrator::git_run::{RunIntegration, is_full_sha};
use crate::orchestrator::runs;
use crate::server::Shared;
use crate::{db::Db, logging, repo, util};

const JOURNAL: &str = "journal";
const HISTORY: &str = "history";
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
        let base = files::base(data_dir, &project.id).ok_or("内部副本的位置不对")?;
        match files::is_ours(&base, &project.root_path) {
            Ok(true) => Ok(Place { project: project.clone(), base }),
            Ok(false) => Err("内部副本不见了，请先在项目里重新导入。".into()),
            Err(e) => Err(format!("内部副本的位置不对：{e}")),
        }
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

    pub fn file(&self, id: &str) -> Result<(), String> {
        journal::archive(&self.journal(), id, &self.base.join(HISTORY)).map(|_| ()).map_err(|e| e.to_string())
    }
}

fn forward(journal: &journal::Journal) -> bool {
    journal.state == JournalState::Applied || (journal.state == JournalState::Recovered && journal.outcome.as_deref() == Some("forward"))
}

fn told(error: MirrorError) -> String {
    format!("内部副本出了问题：{error}。")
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
pub(super) fn writer(_root: &Path) -> Writer {
    Writer::new()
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
}

// ---- what was left unfinished ----

/// What a journal that was still open came to.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum Fate {
    /// Everything is in the folder.
    Forward,
    /// The folder is as before, except for files the user changed meanwhile; copies of what had to make
    /// room are in `rescued`.
    Back {
        kept: Vec<String>,
        rescued: Vec<PathBuf>,
    },
    /// Not ended yet: these files are not as before.
    Stuck(Vec<String>),
    Unreadable,
}

/// Ends what an earlier write-back or undo of this project left open, and files what is over. Only for
/// the holder of the project's lock.
pub(super) fn settle_journals(place: &Place) -> HashMap<String, Fate> {
    let root = place.journal();
    let mut fates = HashMap::new();
    let each = writer(&place.project.root_path).recover_each(&root).unwrap_or_else(|e| {
        logging::error("LOCAL", "没法查看写回日志", json!({ "project": place.project.id, "error": format!("{e:?}") }));
        Vec::new()
    });
    for (id, result) in each {
        let fate = match result {
            Ok(done) if done.forward => Fate::Forward,
            Ok(done) if done.not_restored.is_empty() => Fate::Back {
                kept: done.kept_user,
                rescued: done.rescued.iter().map(|rel| rel.split('/').fold(place.history(&id), |p, part| p.join(part))).collect(),
            },
            Ok(done) => Fate::Stuck(done.not_restored),
            Err(error) => {
                logging::error(
                    "LOCAL",
                    "写回日志没有处理完",
                    json!({ "project": place.project.id, "id": id, "error": format!("{error:?}") }),
                );
                if matches!(&error, WritebackError::Journal(why) if why == super::writeback::UNREADABLE) {
                    Fate::Unreadable
                } else {
                    Fate::Stuck(Vec::new())
                }
            }
        };
        fates.insert(id, fate);
    }
    for entry in fs::read_dir(&root).into_iter().flatten().flatten() {
        let id = entry.file_name().to_string_lossy().into_owned();
        if let Ok(journal) = journal::read(&entry.path())
            && !matches!(journal.state, JournalState::Probing | JournalState::Prepared | JournalState::RollingBack)
        {
            let ended = if forward(&journal) { Fate::Forward } else { Fate::Back { kept: Vec::new(), rescued: Vec::new() } };
            fates.entry(id.clone()).or_insert(ended);
            if let Err(error) = place.file(&id) {
                logging::warn("LOCAL", "写回记录没有归档", json!({ "project": place.project.id, "id": id, "error": error }));
            }
        }
    }
    fates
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

const AS_BEFORE: &str = "没有写回，你的文件夹保持原样。";
const AGAIN: &str = "请在恢复区点“写回文件夹”再试。";

fn waiting(state: &str, message: String) -> Value {
    json!({ "state": state, "at": util::now_ms(), "message": message })
}

fn failed(why: impl std::fmt::Display) -> Value {
    waiting("failed", format!("{AS_BEFORE}{why}"))
}

/// What the user is shown of a stored record: no hash, and no path into the data folder but those of
/// files kept for them.
pub fn shown(record: &Value) -> Value {
    let mut out = record.clone();
    for conflict in out["conflicts"].as_array_mut().into_iter().flatten() {
        if let Some(c) = conflict.as_object_mut() {
            c.remove("hash");
        }
    }
    out
}

/// Whether a stored write-back can still be taken back, as far as the disk says.
pub fn can_undo(run: &Value) -> bool {
    let record = &run["writeBack"];
    let mirror = Path::new(text(run, "workspace"));
    let known = record["state"] == "written" && record["undo"]["state"] != "undone" && !text(record, "id").is_empty();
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

/// `now` in place of what `record` said; what it said of the files stays for when they are written.
fn onto(mut record: Value, now: Value) -> Value {
    if let (Some(record), Value::Object(now)) = (record.as_object_mut(), now) {
        record.extend(now);
    }
    record
}

fn unfinished(id: &str, left: &[String]) -> Value {
    let which =
        if left.is_empty() { String::new() } else { format!("还没理好的文件：{}。", names(left.iter().map(String::as_str))) };
    let mut record = waiting(
        "unfinished",
        format!("写回中途出了问题，没有做完，过程都记下来了。{which}{AGAIN}程序会先把没做完的接着理好，重启程序也会。"),
    );
    record["id"] = json!(id);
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
        Ok(Outcome::Conflicts(found)) => Err((conflicts(root, id, &found), false)),
        Ok(Outcome::Refused(found)) => Err((refusals(&found), false)),
        Ok(Outcome::Busy { busy, not_restored }) if not_restored.is_empty() => {
            let mut record = waiting(
                "busy",
                format!("{AS_BEFORE}“{}”正被其他程序打开，请关掉后在恢复区点“写回文件夹”。", names(busy.iter().map(String::as_str))),
            );
            record["busy"] = json!(busy);
            Err((record, false))
        }
        Ok(Outcome::Busy { not_restored, .. }) => Err((unfinished(id, &not_restored), false)),
        Err(error) => {
            logging::error("LOCAL", "写回出错", json!({ "project": place.project.id, "id": id, "error": format!("{error:?}") }));
            // A journal that is still there may be carried out later: nobody may say nothing is written.
            let open = place.journal().join(id).join(journal::JOURNAL_FILE).exists();
            match error {
                WritebackError::Unfinished { not_restored, .. } => Err((unfinished(id, &not_restored), false)),
                _ if open => Err((unfinished(id, &[]), false)),
                WritebackError::Io { error, .. } => {
                    // A file taken away in the middle: looked at again from the start, it is a conflict.
                    let gone = error.kind() == io::ErrorKind::NotFound;
                    Err((failed(format!("磁盘报错：{error}。{AGAIN}")), gone))
                }
                _ => Err((failed(AGAIN), false)),
            }
        }
    }
}

/// Writes the result of `run` into the user's folder and moves the copy to it. `run` is the stored run
/// (or a snapshot of it) with its candidate; with `overwrite` the member's version replaces the ones the
/// user was shown as conflicts, as long as they are still what was shown. `stopped` is asked once the
/// project's lock is there.
pub async fn land(state: &Shared, integration: &RunIntegration, run: &Value, overwrite: bool, stopped: impl Fn() -> bool) -> Landing {
    let hold = match work::hold(state, text(run, "workspaceKey")).await {
        Ok(Some(hold)) => hold,
        Ok(None) => return Landing::Waiting(failed("这个文件夹已经不是本地文件夹项目了。")),
        Err(why) => return Landing::Waiting(failed(why)),
    };
    if stopped() {
        return Landing::Waiting(waiting("stopped", format!("本轮已取消，{AS_BEFORE}")));
    }
    match landed(state, &hold, integration, run, overwrite).await {
        Ok(record) => Landing::Done(record),
        Err(record) => Landing::Waiting(record),
    }
}

async fn landed(state: &Shared, hold: &Hold, integration: &RunIntegration, run: &Value, overwrite: bool) -> Result<Value, Value> {
    let (from, to, run_id) = (text(run, "originalSha"), text(run, "candidateSha"), text(run, "runId"));
    if !is_full_sha(from) || !is_full_sha(to) || integration.original_head != from || integration.source_ref().await != to {
        return Err(failed("候选和验收记录对不上，请重新核对。"));
    }
    // The copy must still be where the run began, before anything is written.
    if let Err(error) = integration.assert_ready().await {
        logging::warn("LOCAL", "写回前核对没有通过", json!({ "run": run_id, "error": error.to_string() }));
        return Err(failed("内部副本和派工时不一样了，请重新核对。"));
    }
    let place = Place::new(&state.data_dir, hold.project()).map_err(failed)?;
    let p = place.clone();
    let fates = blocking(move || settle_journals(&p)).await.map_err(failed)?;
    if let Some((id, Fate::Stuck(left))) = fates.iter().find(|(_, fate)| matches!(fate, Fate::Stuck(_))) {
        return Err(if id == text(&run["writeBack"], "id") {
            onto(run["writeBack"].clone(), unfinished(id, left))
        } else {
            unfinished(id, left)
        });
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
        written(earlier.clone(), fates.contains_key(id))
    } else {
        write(state, &place, run, overwrite).await?
    };
    // Said before the copy moves: after a crash here only the copy is behind.
    let _ = store(&state.db, run_id, &record).await;
    if let (false, note) = integration.publish(to).await {
        logging::error("LOCAL", "写回之后内部副本没有跟上", json!({ "run": run_id, "error": note }));
        let mut record = record;
        record["message"] = json!(format!("{}但内部副本没有跟上，还要再核对一次。{AGAIN}", text(&record, "message")));
        return Err(record);
    }
    let p = place.clone();
    let _ = blocking(move || prune(&p, util::now_ms())).await;
    Ok(record)
}

/// The record of a write-back that is in the folder.
fn written(mut record: Value, later: bool) -> Value {
    record["state"] = json!("written");
    if later {
        record["completedAfterRestart"] = json!(true);
        record["message"] = json!(format!("上次写回被中断，现在已经接着做完。{}", text(&record, "done")));
    } else {
        record["message"] = record["done"].clone();
    }
    record
}

async fn write(state: &Shared, place: &Place, run: &Value, overwrite: bool) -> Result<Value, Value> {
    let (from, to, run_id) = (text(run, "originalSha"), text(run, "candidateSha"), text(run, "runId"));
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
            Err(_) => break Err(onto(record.clone(), unfinished(&id, &[]))),
        }
    };
    if let Err(error) = out::drop_export(&area) {
        logging::warn("LOCAL", "写回用的临时文件没有删掉", json!({ "project": place.project.id, "error": error.to_string() }));
    }
    let id = result?;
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

// ---- after a restart ----

/// Before anything else looks at the runs: ends every write-back and undo the last kernel left in the
/// middle, and says on each run what became of it. The copies are brought forward later (`complete`).
pub async fn recover_all(data_dir: &Path, db: &Db) -> Result<(), String> {
    let rows = db.call(|conn| Ok(registry::list(conn)?)).await.map_err(|e| e.message)?;
    for project in rows {
        let Ok(place) = Place::new(data_dir, &project) else { continue };
        // Another process on this data folder is at work on it: what is open there is its own.
        let turn = match lock::project(data_dir, &project.id) {
            Ok(Some(turn)) => turn,
            Ok(None) => continue,
            Err(error) => {
                logging::error("LOCAL", "没法占住内部副本", json!({ "project": project.id, "error": error.to_string() }));
                continue;
            }
        };
        let p = place.clone();
        let fates = blocking(move || settle_journals(&p)).await?;
        if !fates.is_empty() {
            logging::info("LOCAL", "重启后处理了没做完的写回", json!({ "project": project.id, "journals": fates.len() }));
        }
        let told = db.call(move |conn| {
            let mirror = registry::normalize(&project.mirror_path);
            for run in repo::list_managed_runs(conn, None)? {
                if run["targetKind"] != work::LOCAL_FOLDER || registry::normalize(Path::new(text(&run, "workspace"))) != mirror {
                    continue;
                }
                let mut record = run["writeBack"].clone();
                // Filed already, but the run was not told any more: carried out.
                let fate = |id: &str| fates.get(id).cloned().or_else(|| place.carried_out(id).map(|_| Fate::Forward));
                if ["writing", "unfinished"].contains(&text(&record, "state")) {
                    record = after_restart(record.clone(), fate(text(&record, "id")).as_ref());
                } else if record["undo"]["state"] == "writing" {
                    let found = fate(text(&record["undo"], "id"));
                    record["undo"] = super::undo::after_restart(&place, text(&record, "id"), &record["undo"], found.as_ref());
                } else {
                    continue;
                }
                let mut next = run.clone();
                next["writeBack"] = record;
                runs::save_run(conn, text(&run, "runId"), &next)?;
            }
            Ok(())
        });
        told.await.map_err(|e| e.message)?;
        drop(turn);
    }
    Ok(())
}

fn after_restart(record: Value, fate: Option<&Fate>) -> Value {
    let id = text(&record, "id").to_string();
    match fate {
        // Interrupted between the record and the journal, or every file was there already.
        None if record["state"] == "writing" => failed(format!("上次还没开始写就中断了。{AGAIN}")),
        None => record,
        Some(Fate::Forward) => written(record, true),
        Some(Fate::Back { kept, rescued }) => {
            let mut message = String::from("上次写回被中断，已经写进去的都恢复了原样，没有写回。");
            if !kept.is_empty() {
                message.push_str(&format!("这些文件你后来改过，没有动：{}。", names(kept.iter().map(String::as_str))));
            }
            if !rescued.is_empty() {
                let paths: Vec<String> = rescued.iter().map(|p| p.to_string_lossy().into_owned()).collect();
                message
                    .push_str(&format!("过程中让过位的内容单独存了一份，需要时可以拷回来：{}。", names(paths.iter().map(String::as_str))));
            }
            let mut back = waiting("restored", format!("{message}{AGAIN}"));
            back["rescued"] = json!(rescued.iter().map(|p| p.to_string_lossy()).collect::<Vec<_>>());
            back
        }
        Some(Fate::Stuck(left)) => onto(record, unfinished(&id, left)),
        Some(Fate::Unreadable) => {
            let mut record = onto(record, unfinished(&id, &[]));
            record["message"] =
                json!("上次写回的记录读不出来了，没法确认写到了哪一步。请自己看一眼文件夹里的内容；确认没问题就结束这一轮。");
            record
        }
    }
}

#[cfg(test)]
#[path = "publish_tests.rs"]
mod tests;
