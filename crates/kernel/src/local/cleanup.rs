//! Internal copies that belong to no project any more (design 4.9): `<data>/local/<id>` without a row in
//! `local_projects`. That is what a database that was lost, or put back from an older backup, leaves behind; a
//! project the user removes takes its copy along (`routes::delete`). A copy with a row is never touched
//! here, wherever its folder is: a disk that is not plugged in is no reason to lose anything.
//!
//! So a copy gets here just when the database is not to be believed. The database may speak for a copy, never
//! against it: what is deleted is only what the disk itself shows to have nothing in it that is not elsewhere
//! (`unmerged`, [`holds`]). Everything else stays, for good, until the user decides (`leftovers`).
//!
//! Only `<data>/local/<id>` is ever deleted. No path is taken from the database or from inside a copy, no link is
//! followed, and nothing is deleted on a guess: whatever cannot be read, or is not known here, keeps the copy.
//!
//! How long a copy has had no project is counted in looks, one at each start, because neither its times nor
//! the clock alone say it: each look adds the time since the latest one, [`STEP_MS`] at most, and nothing while the
//! clock is behind that. So a clock that is wrong once, or that jumps to and fro, brings no copy closer to its
//! end by more than that, and a copy that was only just made has waited for nothing yet. The count starts anew once
//! there was a row. It is kept next to the copies (`notes`): in the database, an older one would bring back an older count.
//!
//! A copy that is let go gets another name first (`<id>.deleting`), in one step, so that there is never half a
//! copy under the name of a project. Then it is written down that it was looked through, and only then the first file
//! goes. What a stop in the middle leaves goes at the next start by that note. A folder of such a name without
//! the note is judged like any other copy, and neither of the two names says anything about the other.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, UNIX_EPOCH};

use rusqlite::{Connection, TransactionBehavior};
use serde_json::{Value, json};

use super::notes::{self, Cleared, Copy, Notes, State};
use super::publish::{HISTORY, JOURNAL, KEPT_MS, REPLACED, blocking};
use super::registry::{self, LocalProject};
use super::{files, journal, lock, mirror, tidy, unmerged};
use crate::db::Db;
use crate::error::ApiResult;
use crate::orchestrator::recovery;
use crate::server::Shared;
use crate::{logging, util};

/// As long as a write-back can be undone.
const WAIT_MS: i64 = KEPT_MS;
/// The most that one look adds, so at least three starts lie between the first look and the end.
const STEP_MS: i64 = 10 * 24 * 60 * 60 * 1000;
const GOING: &str = ".deleting";
const ATTEMPTS: u32 = 3;
const PAUSE: Duration = Duration::from_millis(200);
/// What the system itself puts into folders.
const SYSTEM_FILES: [&str; 3] = [".DS_Store", "Thumbs.db", "desktop.ini"];

/// A folder of `<data>/local`: `<id>`, or `<id>.deleting` (`going`).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Name {
    id: String,
    going: bool,
}

impl Name {
    pub fn parse(name: &str) -> Option<Name> {
        let id = name.strip_suffix(GOING).unwrap_or(name);
        files::base(Path::new(""), id).map(|_| Name { id: id.to_string(), going: id != name })
    }

    pub fn text(&self) -> String {
        format!("{}{}", self.id, if self.going { GOING } else { "" })
    }

    pub fn is_going(&self) -> bool {
        self.going
    }

    /// The same id under its other name.
    fn as_going(&self) -> Name {
        Name { id: self.id.clone(), going: true }
    }

    pub fn path(&self, data_dir: &Path) -> PathBuf {
        registry::normalize(data_dir).join("local").join(self.text())
    }
}

/// What became of a copy without a project.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum Fate {
    /// It has had no project for this long, in milliseconds.
    Waits(i64),
    /// Its time is over, but this is in it, or may be. Only the user can decide on it.
    Kept(String),
    /// Nobody can delete it now, for this reason.
    Held(String),
    Deleted,
    /// Some of it is still there, under its other name; the next start goes on.
    Half(String),
}

/// Who wants a copy deleted.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum By {
    Cleanup,
    /// `given_up`: they were told what is in it, and do not want it.
    User {
        given_up: bool,
    },
}

/// In the background, once at a start.
pub fn start(state: &Shared) {
    let state = state.clone();
    tokio::spawn(async move {
        if let Err(error) = sweep(&state.data_dir, &state.db, util::now_ms(), delete).await {
            logging::warn("LOCAL", "没有清理无主的内部副本：没法确认哪些是无主的", json!({ "error": error }));
            let data = state.data_dir.clone();
            let _ = blocking(move || notes::change(&data, |notes| notes.problem = Some(error))).await;
        }
        tidy::keep_tidy(&state).await;
    });
}

/// Looks at every copy, and deletes those without a project whose time is over and that have nothing in them. `Err`:
/// nobody can say which ones have none, and nothing was deleted. The answer is by the names the folders had.
pub(super) async fn sweep(
    data_dir: &Path,
    db: &Db,
    now: i64,
    remove: fn(&Path) -> io::Result<()>,
) -> Result<BTreeMap<String, Fate>, String> {
    let data = data_dir.to_path_buf();
    // The folders first and the rows after: a project has its row before it has a folder.
    let found = blocking(move || look(&data)).await?.map_err(|e| e.to_string())?;
    let owned = owned(db, &found, TransactionBehavior::Immediate).await?;
    if found.is_empty() && !data_dir.join("local").is_dir() {
        return Ok(BTreeMap::new());
    }
    let (data, names) = (data_dir.to_path_buf(), found.iter().filter(|name| !owned.contains(*name)).cloned().collect::<Vec<_>>());
    let waited = blocking(move || notes::change(&data, |notes| count(notes, &names, now)))
        .await?
        .map_err(|e| format!("没法记下每一份等了多久：{e}"))?;
    let mut fates = BTreeMap::new();
    // What an earlier start left of a copy before the copy itself, which needs that name.
    let order = found.iter().filter(|name| name.going).chain(found.iter().filter(|name| !name.going));
    for name in order {
        let fate = match waited.get(name) {
            Some(waited) if *waited < WAIT_MS => Fate::Waits(*waited),
            Some(_) => let_go(data_dir, db, name, now, By::Cleanup, remove).await,
            // The copy of a project; half a one next to it, or instead of it, is told.
            None if name.going => Fate::Held("这个编号有项目登记着，程序不会自己删它".into()),
            None => continue,
        };
        let fields = |more: &str| json!({ "copy": name.text(), "why": more });
        match &fate {
            Fate::Waits(_) => {}
            Fate::Kept(why) | Fate::Held(why) => logging::info("LOCAL", "无主的内部副本留着没删", fields(why)),
            Fate::Deleted => logging::info("LOCAL", "已清理无主的内部副本", fields("")),
            Fate::Half(why) => logging::warn("LOCAL", "无主的内部副本没有删干净，下次启动接着删", fields(why)),
        }
        record(data_dir, name, &fate).await;
        fates.insert(name.text(), fate);
    }
    let data = data_dir.to_path_buf();
    let told = blocking(move || {
        notes::change(&data, |notes| {
            notes.checked_at = Some(now);
            notes.problem = None;
        })
    });
    told.await?.map_err(|e| format!("没法记下这次检查的结果：{e}"))?;
    Ok(fates)
}

/// The folders of copies, and of what is left of them.
pub(super) fn look(data_dir: &Path) -> io::Result<BTreeSet<Name>> {
    let local = registry::normalize(data_dir).join("local");
    if !files::stands(&local)? {
        return Ok(BTreeSet::new());
    }
    let names = fs::read_dir(&local)?.map(|entry| entry.map(|e| e.file_name().to_str().and_then(Name::parse)));
    names.filter_map(Result::transpose).collect()
}

/// Which of `names` have a project. `Err` unless the registry can be believed; asked with `Immediate`, also while
/// somebody else is writing, who may be about to add one.
pub(super) async fn owned(db: &Db, names: &BTreeSet<Name>, how: TransactionBehavior) -> Result<BTreeSet<Name>, String> {
    let names = names.clone();
    let asked = db.call(move |conn| {
        // With its reason: what an internal error says is not told to anyone.
        let tx = conn.transaction_with_behavior(how)?;
        let rows = match projects(&tx) {
            Ok(rows) => rows,
            Err(why) => return Ok(Err(why)),
        };
        Ok(Ok(names.into_iter().filter(|name| rows.iter().any(|row| owns(row, &name.id))).collect()))
    });
    asked.await.map_err(|e| e.message)?.map_err(|why| format!("项目登记读不完整，没法确认哪些有项目：{why}"))
}

/// Whether the row `project` is the owner of the copy `id`, by its id or by where it has its files.
fn owns(project: &LocalProject, id: &str) -> bool {
    project.id == id || [&project.mirror_path, &project.root_path].iter().any(|path| path.iter().any(|part| part == id))
}

/// The registry, if it can be believed: every row was read and its indexes agree with it.
fn projects(conn: &Connection) -> Result<Vec<LocalProject>, String> {
    let rows = registry::list(conn).map_err(|e| e.to_string())?;
    let state: String = conn.query_row("PRAGMA integrity_check(local_projects)", [], |row| row.get(0)).map_err(|e| e.to_string())?;
    if state == "ok" { Ok(rows) } else { Err(format!("local_projects is damaged: {state}")) }
}

/// Counts this look at the copies `names`, none of which has a project; how long each has waited by now.
/// What was begun and is not there any more came to its end.
fn count(notes: &mut Notes, names: &[Name], now: i64) -> BTreeMap<Name, i64> {
    let gone = |one: &Cleared| !names.iter().any(|name| name.going && name.id == one.id);
    let over: Vec<String> = notes.cleared.iter().filter(|one| !one.done && gone(one)).map(|one| one.id.clone()).collect();
    over.iter().for_each(|id| notes.finish(id));
    let mut before = std::mem::take(&mut notes.copies);
    let mut waited = BTreeMap::new();
    for name in names {
        let copy = before.remove(&name.text()).map_or(Copy { last: now, ..Copy::default() }, |copy| Copy {
            waited: copy.waited.max(0).saturating_add(now.saturating_sub(copy.last).clamp(0, STEP_MS)),
            // Never back: a clock that jumps to and fro would add something at every other start.
            last: copy.last.max(now),
            ..copy
        });
        // What was looked through already waits for nothing.
        let begun = name.going && notes.begun(&name.id).is_some();
        waited.insert(name.clone(), if begun { WAIT_MS } else { copy.waited });
        notes.copies.insert(name.text(), copy);
    }
    waited
}

/// Writes down why a copy is still there; that it could not be written down changes nothing about the copy.
pub(super) async fn record(data_dir: &Path, name: &Name, fate: &Fate) {
    let (state, why) = match fate {
        Fate::Waits(_) => (State::Waits, ""),
        Fate::Kept(why) | Fate::Held(why) => (State::Kept, why.as_str()),
        Fate::Half(why) => (State::Half, why.as_str()),
        Fate::Deleted => return,
    };
    let (data, why) = (data_dir.to_path_buf(), why.to_string());
    let name = if state == State::Half { name.as_going() } else { name.clone() };
    let done = blocking(move || {
        let bytes = size(&name.path(&data)).ok();
        notes::change(&data, |notes| {
            let copy = notes.copies.entry(name.text()).or_default();
            (copy.state, copy.why, copy.bytes) = (state, why, bytes);
        })
    });
    if let Err(error) = done.await.and_then(|done| done.map_err(|e| e.to_string())) {
        logging::warn("LOCAL", "没法记下无主的内部副本为什么还在", json!({ "error": error }));
    }
}

/// What the files below `dir` take, links not followed.
fn size(dir: &Path) -> io::Result<u64> {
    let (mut bytes, mut open) = (0, vec![dir.to_path_buf()]);
    while let Some(dir) = open.pop() {
        if files::is_link(&dir)? {
            continue;
        }
        for entry in fs::read_dir(&dir)? {
            let entry = entry?;
            let meta = entry.metadata()?;
            if meta.is_dir() {
                open.push(entry.path());
            } else if meta.is_file() {
                bytes += meta.len();
            }
        }
    }
    Ok(bytes)
}

/// Deletes the copy `name`, unless something speaks for it, under the lock everyone takes who works on a copy.
pub(super) async fn let_go(data_dir: &Path, db: &Db, name: &Name, now: i64, by: By, remove: fn(&Path) -> io::Result<()>) -> Fate {
    let held = match lock::project(data_dir, &name.id) {
        Ok(Some(held)) => held,
        Ok(None) => return Fate::Held("有程序正在用它".into()),
        Err(error) => return Fate::Held(format!("没法占住它：{error}")),
    };
    let fate = match lock::others_work(data_dir, &name.id, &HashSet::new()) {
        Ok(false) => match speaks(data_dir, db, name, now, by).await {
            Err(why) => Fate::Held(why),
            Ok(whys) if whys.is_empty() || by == (By::User { given_up: true }) => {
                let (data, name) = (data_dir.to_path_buf(), name.clone());
                blocking(move || dispose(&data, &name, now, by, remove)).await.unwrap_or_else(Fate::Half)
            }
            Ok(whys) => Fate::Kept(whys.join("；")),
        },
        Ok(true) => Fate::Held("有一轮任务正在用它".into()),
        Err(error) => Fate::Held(format!("没法确认有没有任务在用它：{error}")),
    };
    lock::forget_project(data_dir, &name.id);
    drop(held);
    fate
}

/// Everything that speaks for the copy `name`: what the database knows, and what is on the disk, which counts
/// whatever the database says. `Err`: it is not to be deleted by anyone.
async fn speaks(data_dir: &Path, db: &Db, name: &Name, now: i64, by: By) -> Result<Vec<String>, String> {
    // Again, and in one look with everything else the database knows of it.
    if !owned(db, &BTreeSet::from([name.clone()]), TransactionBehavior::Immediate).await?.is_empty() && (!name.going || by == By::Cleanup) {
        return Err("它有项目".into());
    }
    let asked = name.id.clone();
    let mut whys = db.call(move |conn| wanted(conn, &asked)).await.map_err(|e| format!("没法确认有没有记录提到它：{}", e.message))?;
    let (data, path) = (data_dir.to_path_buf(), name.path(data_dir));
    let folder = path.clone();
    let (stands, notes) = blocking(move || (files::stands(&folder), notes::read(&data))).await?;
    if !stands.map_err(|e| format!("它的位置不对：{e}"))? {
        return Err("它已经不在了".into());
    }
    let notes = notes.map_err(|e| format!("读不到清理记录：{e}"))?;
    if name.going
        && let Some(begun) = notes.begun(&name.id)
    {
        // Looked through before the first file went; by now git can tell little more than the commits it still
        // has. Those that are not in `main` were not there then.
        if begun.given_up {
            return Ok(Vec::new());
        }
        if let Ok(more) = unmerged::commits(&path.join(mirror::MIRROR_DIR)).await {
            whys.extend(more);
        }
        return Ok(whys);
    }
    let base = path.clone();
    let fresh = by == By::Cleanup;
    let (held, git) = blocking(move || (holds(&base, now, fresh), has_repository(&base))).await?;
    whys.extend(held.unwrap_or_else(|error| vec![format!("有的内容读不了：{error}")]));
    match git {
        Ok(false) => {}
        Ok(true) => whys.extend(unmerged::look(&path.join(mirror::MIRROR_DIR)).await.unwrap_or_else(|why| vec![why])),
        Err(error) => whys.push(format!("有的内容读不了：{error}")),
    }
    Ok(whys)
}

/// Whether git has to be asked: only not when there is nothing but what a first import that never began leaves.
fn has_repository(base: &Path) -> io::Result<bool> {
    let nothing = |name: &str| ["report.json", "report.json.tmp"].contains(&name) || SYSTEM_FILES.contains(&name);
    Ok(!entries(base)?.iter().all(|(name, _)| nothing(name)))
}

/// Why the database still wants the copy `id`; it was asked for a project already.
fn wanted(conn: &mut Connection, id: &str) -> ApiResult<Vec<String>> {
    let tx = conn.transaction()?;
    // As text, so that a record nobody can read counts too.
    let mut settings = tx.prepare(
        "SELECT key, value_json FROM app_settings
          WHERE instr(value_json, ?1) > 0 AND key NOT GLOB 'code_index_head:*' ORDER BY key",
    )?;
    let named = settings.query_map([id], |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)))?;
    let mut whys = Vec::new();
    for setting in named {
        let (key, text) = setting?;
        let over = key.starts_with("orchestration_run:") && serde_json::from_str::<Value>(&text).is_ok_and(|run| is_over(&run));
        if !over {
            whys.push(format!("还有没了结的记录提到它：{key}"));
            break;
        }
    }
    let waiting: bool = tx.query_row(
        "SELECT EXISTS (SELECT 1 FROM messages WHERE instr(plan_payload_json, ?1) > 0
           AND (NOT json_valid(plan_payload_json) OR coalesce(json_extract(plan_payload_json, '$.status'), '') NOT IN ('APPROVED', 'CANCELLED')))",
        [id],
        |row| row.get(0),
    )?;
    if waiting {
        whys.push("还有等你批准的方案提到它".into());
    }
    Ok(whys)
}

/// A run that nobody works on or waits for, and that has nothing half written.
fn is_over(run: &Value) -> bool {
    const RESTING: [&str; 9] =
        ["PUBLISHED", "ENDED", "NO_CHANGES", "MERGED", "COMPLETED", "BLOCKED", "NEEDS_REWORK", "INTERRUPTED", "REVIEWED"];
    let half = |state: &Value| ["writing", "unfinished"].iter().any(|s| state == s);
    let record = &run["writeBack"];
    RESTING.iter().any(|phase| run["phase"] == *phase)
        && !recovery::undecided(run)
        && !half(&record["state"])
        && !half(&record["undo"]["state"])
}

/// Blocking: takes the folder of the copy `name` away. Everything that could speak against it was asked.
fn dispose(data_dir: &Path, name: &Name, now: i64, by: By, remove: fn(&Path) -> io::Result<()>) -> Fate {
    let (base, going) = (Name { going: false, ..name.clone() }.path(data_dir), name.as_going().path(data_dir));
    let bytes = size(&name.path(data_dir)).ok();
    #[cfg(test)]
    moment::now(data_dir);
    if !name.going {
        match files::stands(&going) {
            Ok(false) => {}
            Ok(true) => return Fate::Held(format!("旁边还有一份没删完的 {}，要先处理那一份", name.as_going().text())),
            Err(error) => return Fate::Held(format!("旁边的 {} 位置不对：{error}", name.as_going().text())),
        }
        // All of it or nothing: Windows refuses while any program has a file in it open.
        if let Err(error) = again(|| fs::rename(&base, &going)) {
            return Fate::Held(format!("有程序正开着它里面的文件，或者没有权限：{error}"));
        }
    }
    let begun = Cleared {
        id: name.id.clone(),
        path: base.to_string_lossy().into_owned(),
        bytes,
        why: match by {
            By::Cleanup => "超过 30 天没有项目在用它；没有找到没写回的成果、没提交的文件，也没有还能撤销的写回".into(),
            By::User { given_up: false } => "你在设置里删除的".into(),
            By::User { given_up: true } => "你在设置里删除的，删之前告诉过你里面还有东西".into(),
        },
        at: now,
        by_user: by != By::Cleanup,
        given_up: by == By::User { given_up: true },
        done: false,
    };
    let old_name = name.text();
    let noted = notes::change(data_dir, |notes| {
        if let Some(copy) = notes.copies.remove(&old_name) {
            notes.copies.insert(name.as_going().text(), copy);
        }
        notes.begin(begun);
    });
    if let Err(error) = noted {
        return Fate::Held(format!("没法记下要删它，所以一个文件都没删，只是改名成了 {}：{error}", name.as_going().text()));
    }
    match files::stands(&going) {
        Ok(true) => {}
        Ok(false) => return Fate::Half("改名以后不见了".into()),
        Err(error) => return Fate::Half(error.to_string()),
    }
    if let Err(error) = gone(&going, remove) {
        return Fate::Half(error.to_string());
    }
    let done = notes::change(data_dir, |notes| {
        notes.copies.remove(&name.as_going().text());
        notes.finish(&name.id);
    });
    if let Err(error) = done {
        // The next look finds it gone and writes it down then.
        logging::warn("LOCAL", "没法记下无主的内部副本已经删掉", json!({ "copy": name.id, "error": error.to_string() }));
    }
    Fate::Deleted
}

fn again(mut work: impl FnMut() -> io::Result<()>) -> io::Result<()> {
    let mut last = Ok(());
    for attempt in 0..ATTEMPTS {
        if attempt > 0 {
            std::thread::sleep(PAUSE);
        }
        last = work();
        if last.is_ok() {
            break;
        }
    }
    last
}

/// Links inside are removed, never followed.
pub(super) fn delete(dir: &Path) -> io::Result<()> {
    #[cfg(test)]
    if moment::fails(dir) {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    fs::remove_dir_all(dir)
}

/// Deletes `going`, and looks whether it is gone: only that is a success.
fn gone(going: &Path, remove: fn(&Path) -> io::Result<()>) -> io::Result<()> {
    again(|| {
        let done = remove(going);
        match fs::symlink_metadata(going) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e),
            Ok(_) => done.and_then(|()| Err(io::Error::other("还有内容没删掉"))),
        }
    })
}

fn entries(dir: &Path) -> io::Result<Vec<(String, PathBuf)>> {
    if files::is_link(dir)? {
        return Err(io::Error::other(format!("{} 是链接", dir.display())));
    }
    let entries = match fs::read_dir(dir) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        entries => entries?,
    };
    entries.map(|entry| entry.map(|e| (e.file_name().to_string_lossy().into_owned(), e.path()))).collect()
}

/// Changed less than [`WAIT_MS`] ago, or at a time that is yet to come.
fn is_recent(path: &Path, now: i64) -> io::Result<bool> {
    let changed = fs::symlink_metadata(path)?.modified()?;
    let changed = changed.duration_since(UNIX_EPOCH).map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX));
    Ok(changed > now.saturating_sub(WAIT_MS))
}

/// What in the copy at `base` must not be lost yet, but for what git knows. An error keeps it as well. `fresh`: something
/// that changed lately speaks for it too.
fn holds(base: &Path, now: i64, fresh: bool) -> io::Result<Vec<String>> {
    let mut whys = Vec::new();
    let mut recent = is_recent(base, now)?;
    for (name, path) in entries(base)? {
        let ours = [mirror::MIRROR_DIR, JOURNAL, HISTORY, REPLACED, "report.json", "report.json.tmp"].contains(&name.as_str())
            || name.starts_with(mirror::STAGING_PREFIX)
            || SYSTEM_FILES.contains(&name.as_str());
        if !ours {
            whys.push(format!("里面有不是本程序放的东西：{name}"));
        }
        recent |= is_recent(&path, now)?;
    }
    if fresh && recent {
        whys.push("最近还有改动".into());
    }
    // Whatever stopped half way, was not filed yet or cannot be read: it may have the only version of a file.
    if !entries(&base.join(JOURNAL))?.is_empty() {
        whys.push("有没收尾的写回或撤销".into());
    }
    let mut filed = BTreeSet::new();
    let mut open = false;
    for (id, dir) in entries(&base.join(HISTORY))? {
        let journal = journal::read(&dir)?;
        open |= journal.is_open() || journal.created_at_ms > now.saturating_sub(KEPT_MS);
        filed.insert(id);
    }
    if open {
        whys.push("有还能撤销的写回，或者没收尾的撤销".into());
    }
    if entries(&base.join(REPLACED))?.iter().any(|(id, _)| !filed.contains(id)) {
        whys.push("有写回时替你留下的文件".into());
    }
    for (_, dir) in entries(&base.join(mirror::MIRROR_DIR).join(".git").join("worktrees"))? {
        // `gitdir` names the `.git` file of the work tree.
        let named = fs::read_to_string(dir.join("gitdir"))?;
        match fs::symlink_metadata(dir.join(named.trim())) {
            Ok(_) => {
                whys.push(format!("还有成员的工作目录连着它：{}", named.trim().trim_end_matches(".git")));
                break;
            }
            Err(e) if journal::is_absent(&e) => {}
            Err(e) => return Err(e),
        }
    }
    Ok(whys)
}

/// What tests let happen at the worst moment of a deletion, by the data folder.
#[cfg(test)]
pub(super) mod moment {
    use std::path::{Path, PathBuf};
    use std::sync::Mutex;

    type Work = Box<dyn FnOnce() + Send>;
    static BEFORE: Mutex<Vec<(PathBuf, Work)>> = Mutex::new(Vec::new());
    static FAILING: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());

    /// Once, after the copy was looked through and before it is moved.
    pub fn set(data_dir: &Path, work: impl FnOnce() + Send + 'static) {
        BEFORE.lock().unwrap().push((data_dir.to_path_buf(), Box::new(work)));
    }

    pub fn now(data_dir: &Path) {
        let mut all = BEFORE.lock().unwrap();
        let work = all.iter().position(|(at, _)| at == data_dir).map(|n| all.remove(n).1);
        drop(all);
        if let Some(work) = work {
            work();
        }
    }

    /// No file of a copy in this data folder can be deleted from here on, for the user's own clicks.
    pub fn fail_to_delete(data_dir: &Path) {
        FAILING.lock().unwrap().push(super::registry::normalize(data_dir));
    }

    pub fn works_again(data_dir: &Path) {
        FAILING.lock().unwrap().retain(|at| *at != super::registry::normalize(data_dir));
    }

    pub fn fails(dir: &Path) -> bool {
        FAILING.lock().unwrap().iter().any(|at| dir.starts_with(at))
    }
}

#[cfg(test)]
#[path = "cleanup_tests.rs"]
mod tests;
