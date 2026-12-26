//! Internal copies that belong to no project any more (design 4.9): `<data>/local/<id>` without a row in
//! `local_projects`. That is what a database that was lost, or put back from an older backup, leaves behind; a
//! project the user removes takes its copy along (`routes::delete`). A copy with a row is never touched
//! here, wherever its folder is: a disk that is not plugged in is no reason to lose anything.
//!
//! Only `<data>/local/<id>` is ever deleted. No path is taken from the database or from inside a copy, no link is
//! followed, and nothing is deleted on a guess: whatever cannot be read, or is not known here, keeps the copy.
//!
//! How long a copy has had no project is counted in looks, one at each start, because neither its times nor
//! the clock alone say it: each look adds the time since the last one, [`STEP_MS`] at most, and nothing when the
//! clock went back. So a clock that is wrong once brings no copy closer to its end by more than that, and a copy
//! that was only just made has waited for nothing yet. The count starts anew once there was a row.
//!
//! A copy that is let go gets another name first (`<id>.deleting`), in one step, so that there is never half a
//! copy under the name of a project. What a stop in the middle leaves under that name goes at the next start.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, UNIX_EPOCH};

use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde_json::{Value, json};

use super::publish::{HISTORY, JOURNAL, KEPT_MS, REPLACED, blocking};
use super::registry::{self, LocalProject};
use super::{files, journal, lock, mirror, tidy};
use crate::db::Db;
use crate::error::{ApiError, ApiResult};
use crate::orchestrator::recovery;
use crate::server::Shared;
use crate::{logging, util};

/// As long as a write-back can be undone.
const WAIT_MS: i64 = KEPT_MS;
/// The most that one look adds, so at least three starts lie between the first look and the end.
const STEP_MS: i64 = 10 * 24 * 60 * 60 * 1000;
/// The row of `app_settings` with the looks: `{ id: { waited, last } }`.
const LOOKS: &str = "local_copies_without_project:v1";
const GOING: &str = ".deleting";
const ATTEMPTS: u32 = 3;
const PAUSE: Duration = Duration::from_millis(200);
/// What the system itself puts into folders.
const SYSTEM_FILES: [&str; 3] = [".DS_Store", "Thumbs.db", "desktop.ini"];

/// What became of a copy without a project.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum Fate {
    /// It has had no project for this long, in milliseconds.
    Waits(i64),
    /// Its time is over, but nothing was deleted, for this reason.
    Kept(String),
    Deleted,
    /// Some of it is still there, under its other name; the next start goes on.
    Half(String),
}

/// In the background, once at a start.
pub fn start(state: &Shared) {
    let state = state.clone();
    tokio::spawn(async move {
        if let Err(error) = sweep(&state.data_dir, &state.db, util::now_ms(), delete).await {
            logging::warn("LOCAL", "没有清理无主的内部副本：没法确认哪些是无主的", json!({ "error": error }));
        }
        tidy::keep_tidy(&state).await;
    });
}

/// Looks at every copy, and deletes those without a project whose time is over. `Err`: nobody can say which
/// ones have none, and nothing was deleted.
pub(super) async fn sweep(
    data_dir: &Path,
    db: &Db,
    now: i64,
    remove: fn(&Path) -> io::Result<()>,
) -> Result<BTreeMap<String, Fate>, String> {
    let data = data_dir.to_path_buf();
    // The folders first and the rows after: a project has its row before it has a folder.
    let found = blocking(move || look(&data)).await?.map_err(|e| e.to_string())?;
    // Also when there is none: what was counted for one that is away by now is not for one that comes back.
    let ids = found.clone();
    let waited = db.call(move |conn| note(conn, &ids, now)).await.map_err(|e| e.message)?;
    let mut fates = BTreeMap::new();
    for (id, waited) in waited {
        let fate = if waited < WAIT_MS && !found[&id] { Fate::Waits(waited) } else { let_go(data_dir, db, &id, now, remove).await };
        let fields = |more: &str| json!({ "copy": id, "why": more });
        match &fate {
            Fate::Waits(_) => {}
            Fate::Kept(why) => logging::info("LOCAL", "无主的内部副本留着没删", fields(why)),
            Fate::Deleted => logging::info("LOCAL", "已清理无主的内部副本", fields("")),
            Fate::Half(why) => logging::warn("LOCAL", "无主的内部副本没有删干净，下次启动接着删", fields(why)),
        }
        fates.insert(id, fate);
    }
    Ok(fates)
}

/// The ids that have a folder, each with whether an earlier start had begun to delete it.
fn look(data_dir: &Path) -> io::Result<BTreeMap<String, bool>> {
    let local = registry::normalize(data_dir).join("local");
    let mut found = BTreeMap::new();
    if !files::stands(&local)? {
        return Ok(found);
    }
    for entry in fs::read_dir(&local)? {
        let entry = entry?;
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        let id = name.strip_suffix(GOING).unwrap_or(name);
        if files::base(data_dir, id).is_some() {
            *found.entry(id.to_string()).or_default() |= id != name;
        }
    }
    Ok(found)
}

/// Whether the row `project` is the owner of the copy `id`, by its id or by where it has its files.
fn owns(project: &LocalProject, id: &str) -> bool {
    project.id == id || [&project.mirror_path, &project.root_path].iter().any(|path| path.iter().any(|part| part == id))
}

/// The registry, if it can be believed: every row was read and its indexes agree with it.
fn projects(conn: &Connection) -> ApiResult<Vec<LocalProject>> {
    let rows = registry::list(conn)?;
    let state: String = conn.query_row("PRAGMA integrity_check(local_projects)", [], |row| row.get(0))?;
    if state == "ok" { Ok(rows) } else { Err(ApiError::internal(format!("local_projects is damaged: {state}"))) }
}

/// Writes down this look at the copies `ids`; how long each one without a project has waited by now.
fn note(conn: &mut Connection, ids: &BTreeMap<String, bool>, now: i64) -> ApiResult<BTreeMap<String, i64>> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let rows = projects(&tx)?;
    let stored: Option<String> = tx.query_row("SELECT value_json FROM app_settings WHERE key = ?", [LOOKS], |row| row.get(0)).optional()?;
    // Unreadable: every count starts anew.
    let before: Value = stored.as_deref().and_then(|text| serde_json::from_str(text).ok()).unwrap_or_default();
    let (mut looks, mut waited) = (json!({}), BTreeMap::new());
    for id in ids.keys().filter(|id| !rows.iter().any(|row| owns(row, id))) {
        let known = before[id]["last"].as_i64().zip(before[id]["waited"].as_i64());
        let so_far = known.map_or(0, |(last, waited)| waited.max(0).saturating_add(now.saturating_sub(last).clamp(0, STEP_MS)));
        looks[id] = json!({ "waited": so_far, "last": now });
        waited.insert(id.clone(), so_far);
    }
    if looks != before && (stored.is_some() || !waited.is_empty()) {
        tx.execute(
            "INSERT OR REPLACE INTO app_settings (key, value_json, updated_at) VALUES (?, ?, ?)",
            params![LOOKS, looks.to_string(), now],
        )?;
    }
    tx.commit()?;
    Ok(waited)
}

/// Deletes the copy `id`, unless something speaks for it, under the lock everyone takes who works on a copy.
async fn let_go(data_dir: &Path, db: &Db, id: &str, now: i64, remove: fn(&Path) -> io::Result<()>) -> Fate {
    let held = match lock::project(data_dir, id) {
        Ok(Some(held)) => held,
        Ok(None) => return Fate::Kept("有程序正在用它".into()),
        Err(error) => return Fate::Kept(format!("没法占住它：{error}")),
    };
    let fate = match lock::others_work(data_dir, id, &HashSet::new()) {
        Ok(false) => {
            // Again, and in one look with everything else the database knows of it.
            let asked = id.to_string();
            match db.call(move |conn| wanted(conn, &asked)).await {
                Ok(None) => {
                    let (data, id) = (data_dir.to_path_buf(), id.to_string());
                    blocking(move || dispose(&data, &id, now, remove)).await.unwrap_or_else(Fate::Half)
                }
                Ok(Some(why)) => Fate::Kept(why),
                Err(error) => Fate::Kept(format!("没法确认它是不是无主的：{}", error.message)),
            }
        }
        Ok(true) => Fate::Kept("有一轮任务正在用它".into()),
        Err(error) => Fate::Kept(format!("没法确认有没有任务在用它：{error}")),
    };
    lock::forget_project(data_dir, id);
    drop(held);
    fate
}

/// Why the database still wants the copy `id`; `None` when it knows for certain that it does not.
fn wanted(conn: &mut Connection, id: &str) -> ApiResult<Option<String>> {
    let tx = conn.transaction()?;
    if projects(&tx)?.iter().any(|row| owns(row, id)) {
        return Ok(Some("它有项目".into()));
    }
    // As text, so that a record nobody can read counts too.
    let mut settings = tx.prepare(
        "SELECT key, value_json FROM app_settings
          WHERE instr(value_json, ?1) > 0 AND key <> ?2 AND key NOT GLOB 'code_index_head:*' ORDER BY key",
    )?;
    let named = settings.query_map([id, LOOKS], |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)))?;
    for setting in named {
        let (key, text) = setting?;
        let over = key.starts_with("orchestration_run:") && serde_json::from_str::<Value>(&text).is_ok_and(|run| is_over(&run));
        if !over {
            return Ok(Some(format!("还有没了结的记录提到它：{key}")));
        }
    }
    let waiting: bool = tx.query_row(
        "SELECT EXISTS (SELECT 1 FROM messages WHERE instr(plan_payload_json, ?1) > 0
           AND (NOT json_valid(plan_payload_json) OR coalesce(json_extract(plan_payload_json, '$.status'), '') NOT IN ('APPROVED', 'CANCELLED')))",
        [id],
        |row| row.get(0),
    )?;
    Ok(waiting.then(|| "还有等你批准的方案提到它".into()))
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

/// Blocking: takes the folder of the copy `id` away, if nothing in it speaks against that.
fn dispose(data_dir: &Path, id: &str, now: i64, remove: fn(&Path) -> io::Result<()>) -> Fate {
    let kept = Fate::Kept;
    let Some(base) = files::base(data_dir, id) else { return kept("名字不对".into()) };
    let going = base.with_file_name(format!("{id}{GOING}"));
    // Checked before it got this name; much of what the check needs may be gone by now.
    match files::stands(&going) {
        Ok(false) => {}
        Ok(true) => {
            if let Err(error) = gone(&going, remove) {
                return Fate::Half(error.to_string());
            }
        }
        Err(error) => return kept(error.to_string()),
    }
    match files::stands(&base) {
        Ok(false) => return Fate::Deleted,
        Ok(true) => {}
        Err(error) => return kept(error.to_string()),
    }
    match holds(&base, now) {
        Ok(None) => {}
        Ok(Some(why)) => return kept(why),
        Err(error) => return kept(format!("有的内容读不了：{error}")),
    }
    // All of it or nothing: Windows refuses while any program has a file in it open.
    if let Err(error) = again(|| fs::rename(&base, &going)) {
        return kept(format!("有程序正开着它里面的文件，或者没有权限：{error}"));
    }
    match files::stands(&going) {
        Ok(true) => gone(&going, remove).map_or_else(|error| Fate::Half(error.to_string()), |()| Fate::Deleted),
        Ok(false) => Fate::Half("改名以后不见了".into()),
        Err(error) => Fate::Half(error.to_string()),
    }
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
fn delete(dir: &Path) -> io::Result<()> {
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

/// What in the copy at `base` must not be lost yet. An error keeps it as well.
fn holds(base: &Path, now: i64) -> io::Result<Option<String>> {
    let why = |text: &str| Ok(Some(text.to_string()));
    if is_recent(base, now)? {
        return why("最近还有改动");
    }
    for (name, path) in entries(base)? {
        let ours = [mirror::MIRROR_DIR, JOURNAL, HISTORY, REPLACED, "report.json", "report.json.tmp"].contains(&name.as_str())
            || name.starts_with(mirror::STAGING_PREFIX)
            || SYSTEM_FILES.contains(&name.as_str());
        if !ours {
            return Ok(Some(format!("里面有不是本程序放的东西：{name}")));
        }
        if is_recent(&path, now)? {
            return why("最近还有改动");
        }
    }
    // Whatever stopped half way, was not filed yet or cannot be read: it may have the only version of a file.
    if !entries(&base.join(JOURNAL))?.is_empty() {
        return why("有没收尾的写回或撤销");
    }
    let mut filed = BTreeSet::new();
    for (id, dir) in entries(&base.join(HISTORY))? {
        let journal = journal::read(&dir)?;
        if journal.is_open() || journal.created_at_ms > now.saturating_sub(KEPT_MS) {
            return why("有还能撤销的写回，或者没收尾的撤销");
        }
        filed.insert(id);
    }
    for (id, _) in entries(&base.join(REPLACED))? {
        if !filed.contains(&id) {
            return why("有写回时替你留下的文件");
        }
    }
    for (_, dir) in entries(&base.join(mirror::MIRROR_DIR).join(".git").join("worktrees"))? {
        // `gitdir` names the `.git` file of the work tree.
        let named = fs::read_to_string(dir.join("gitdir"))?;
        match fs::symlink_metadata(dir.join(named.trim())) {
            Ok(_) => return why("还有成员的工作目录连着它"),
            Err(e) if journal::is_absent(&e) => {}
            Err(e) => return Err(e),
        }
    }
    Ok(None)
}

#[cfg(test)]
#[path = "cleanup_tests.rs"]
mod tests;
