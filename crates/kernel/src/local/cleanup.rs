//! Internal copies that belong to no project any more (design 4.9): `<data>/local/<id>` without a row in
//! `local_projects`. That is what a database that was lost, or put back from an older backup, leaves behind; a
//! project the user removes takes its copy along (`routes::delete`).
//!
//! So a copy gets here just when the database is not to be believed, and nothing here deletes one for that. They are
//! listed: where they are, since when they have no project, and what was found in them (`check`). Only the user decides
//! (`leftovers`), after they were told. How long a copy has been here changes nothing.
//!
//! A start goes on with one thing only: a deletion the user agreed to and that was stopped in the middle, by the note
//! that was written before its first file went (`removal`). A folder of the name `<id>.deleting` without that note is a copy
//! like any other, and neither of the two names says anything about the other.
//!
//! No path is taken from the database or from inside a copy, and no link is followed.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use rusqlite::{Connection, TransactionBehavior};
use serde_json::json;

use super::check;
use super::notes::{self, Copy, State};
use super::publish::blocking;
use super::registry::{self, LocalProject, Status};
use super::removal::{self, Job, Outcome, Why};
use super::watch::Watch;
use super::{files, lock, tidy};
use crate::db::Db;
use crate::server::Shared;
use crate::{logging, util};

const GOING: &str = ".deleting";
const ATTEMPTS: u32 = 3;
const PAUSE: Duration = Duration::from_millis(200);

/// A folder of `<data>/local`: `<id>`, or `<id>.deleting` (`going`).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Name {
    pub id: String,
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

    pub fn of(id: &str) -> Option<Name> {
        Name::parse(id).filter(|name| !name.going)
    }

    /// The same id under its first name.
    pub fn as_whole(&self) -> Name {
        Name { id: self.id.clone(), going: false }
    }

    /// The same id under its other name.
    pub fn as_going(&self) -> Name {
        Name { id: self.id.clone(), going: true }
    }

    pub fn path(&self, data_dir: &Path) -> PathBuf {
        registry::normalize(data_dir).join("local").join(self.text())
    }
}

/// What a start did about a copy.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum Fate {
    /// It is there, and the user is told of it.
    Listed,
    /// So is this one, but nobody could look into it, for this reason.
    Held(String),
    /// A deletion that was still being checked was taken back: it has its first name again.
    Back,
    /// The user had agreed to it, and now it is gone.
    Deleted,
    /// Some of it is still there; the next start goes on.
    Half(String),
}

/// In the background, once at a start.
pub fn start(state: &Shared) {
    let state = state.clone();
    tokio::spawn(async move {
        if let Err(error) = sweep(&state.data_dir, &state.db, util::now_ms(), delete).await {
            logging::warn("LOCAL", "没法确认哪些内部副本没有项目在用", json!({ "error": error }));
            let data = state.data_dir.clone();
            let _ = blocking(move || notes::change(&data, |notes| notes.problem = Some(error))).await;
        }
        tidy::keep_tidy(&state).await;
    });
}

/// Writes down which copies have no project and what is in those nobody looked into before, and goes on with the
/// deletions the user agreed to. Nothing else is deleted. `Err`: nobody can say which ones have no project, and nothing
/// was done. The answer is by the names the folders had.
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
    let (data, here, theirs) = (data_dir.to_path_buf(), found.clone(), owned.clone());
    let before = blocking(move || {
        notes::change(&data, |notes| {
            // What was begun and is not there any more came to its end. Asked of the folders alone: whether there is a
            // project says nothing about that.
            let over: Vec<String> = notes.cleared.iter().filter(|one| !one.done).map(|one| one.id.clone()).collect();
            let still = |id: &str| here.iter().any(|name| name.going && name.id == id);
            over.iter().filter(|id| !still(id)).for_each(|id| notes.finish(id));
            notes.moved.retain(|id| still(id));
            notes.copies.retain(|text, _| here.iter().any(|name| name.text() == *text && (name.going || !theirs.contains(name))));
            notes.clone()
        })
    });
    let before = before.await?.map_err(|e| format!("没法记下哪些副本没有项目：{e}"))?;
    let mut fates = BTreeMap::new();
    for name in &found {
        let (begun, moved) = (before.begun(&name.id), before.moved.contains(&name.id));
        let known = before.copies.get(&name.text()).is_some_and(|copy| copy.state == State::Checked);
        let fate = if name.going && moved && !found.contains(&name.as_whole()) {
            put_back(data_dir, name).await
        } else if let Some(begun) = begun.filter(|_| name.going) {
            // An older database may have brought the project back since the user deleted what looked like nobody's.
            if owned.contains(name) && !begun.project {
                Fate::Held("删到一半的时候，这个编号又有项目登记着了，程序没有接着删".into())
            } else {
                go_on(data_dir, db, name, now, remove).await
            }
        } else if owned.contains(name) && !name.going {
            continue;
        } else if known {
            Fate::Listed
        } else {
            first_look(data_dir, db, name, now).await
        };
        let fields = |more: &str| json!({ "copy": name.text(), "why": more });
        match &fate {
            Fate::Listed => {}
            Fate::Held(why) => logging::info("LOCAL", "没有项目在用的内部副本，现在没法查里面有什么", fields(why)),
            Fate::Back => logging::info("LOCAL", "内部副本上次没有删成，已经改回原来的名字", fields("")),
            Fate::Deleted => logging::info("LOCAL", "用户上次确认删除的内部副本，已经接着删完", fields("")),
            Fate::Half(why) => logging::warn("LOCAL", "内部副本没有删干净，下次启动接着删", fields(why)),
        }
        match &fate {
            Fate::Held(why) => write_down(data_dir, name, now, State::Unchecked, Some(why)).await,
            Fate::Half(why) => write_down(data_dir, name, now, State::Half, Some(why)).await,
            Fate::Listed | Fate::Back | Fate::Deleted => {}
        }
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

/// The lock of everyone who works on a copy, for one that has no project. `Err`: it is in use, or nobody can tell.
pub(super) fn hold(data_dir: &Path, id: &str) -> Result<lock::FileLock, Why> {
    let held = match lock::project(data_dir, id) {
        Ok(Some(held)) => held,
        Ok(None) => return Err(Why::new("有程序正在用它", "")),
        Err(error) => return Err(Why::new("没法占住它", error)),
    };
    match lock::others_work(data_dir, id, &HashSet::new()) {
        Ok(false) => Ok(held),
        Ok(true) => Err(Why::new("有一轮任务正在用它", "")),
        Err(error) => Err(Why::new("没法确认有没有任务在用它", error)),
    }
}

/// Nobody has looked into the copy `name` yet.
async fn first_look(data_dir: &Path, db: &Db, name: &Name, now: i64) -> Fate {
    let _held = match hold(data_dir, &name.id) {
        Ok(held) => held,
        Err(why) => return Fate::Held(why.said),
    };
    // Nobody can stop this one.
    if let Some(check) = check::look(db, check::Place::of(data_dir, name), None, &Watch::alone()).await {
        record(data_dir, name, now, &check).await;
    }
    Fate::Listed
}

async fn put_back(data_dir: &Path, name: &Name) -> Fate {
    let (_held, data, name) = match hold(data_dir, &name.id) {
        Ok(held) => (held, data_dir.to_path_buf(), name.clone()),
        Err(why) => return Fate::Held(why.said),
    };
    match blocking(move || removal::put_back(&data, &name)).await {
        Ok(Ok(())) => Fate::Back,
        Ok(Err(why)) => Fate::Held(why.said),
        Err(error) => Fate::Held(error),
    }
}

async fn go_on(data_dir: &Path, db: &Db, name: &Name, now: i64, remove: fn(&Path) -> io::Result<()>) -> Fate {
    let _held = match hold(data_dir, &name.id) {
        Ok(held) => held,
        Err(why) => return Fate::Half(why.said),
    };
    match (Job { data_dir, db, name, project: None, now, watch: &Watch::alone(), remove }).finish().await {
        Outcome::Gone => {}
        Outcome::Half(why) | Outcome::Held(Why { said: why, .. }) => return Fate::Half(why),
        Outcome::Differs(_) | Outcome::Cancelled => return Fate::Half("a deletion that was begun is not looked through again".into()),
    }
    // The project goes with it, unless it has got a new copy since.
    let (id, whole) = (name.id.clone(), name.as_whole().path(data_dir));
    let removed = db.call(move |conn| {
        let stopped =
            registry::get(conn, &id)?.is_some_and(|row| row.status == Status::Failed && row.status_detail.contains(removal::FAILED));
        if stopped && !whole.exists() {
            registry::remove(conn, &id)?;
        }
        Ok(())
    });
    if let Err(error) = removed.await {
        logging::warn("LOCAL", "内部副本已经删完，但没能去掉项目登记", json!({ "copy": name.id, "error": error.message }));
    }
    Fate::Deleted
}

/// Writes down what was found in a copy without a project.
pub(super) async fn record(data_dir: &Path, name: &Name, now: i64, check: &check::Check) {
    let check = check.clone();
    change(data_dir, name, now, move |copy| {
        *copy = Copy {
            since: copy.since,
            state: State::Checked,
            why: None,
            found: check.found,
            files: Some(check.files),
            bytes: check.bytes,
            checked_at: Some(now),
        };
    })
    .await;
}

/// Writes down that a copy is there without anything new being known of what is in it.
pub(super) async fn write_down(data_dir: &Path, name: &Name, now: i64, state: State, why: Option<&str>) {
    let (path, why) = (name.path(data_dir), why.map(str::to_string));
    change(data_dir, name, now, move |copy| {
        (copy.state, copy.why, copy.bytes) = (state, why, size(&path).ok());
    })
    .await;
}

async fn change(data_dir: &Path, name: &Name, now: i64, change: impl FnOnce(&mut Copy) + Send + 'static) {
    let (data, text) = (data_dir.to_path_buf(), name.text());
    let done =
        blocking(move || notes::change(&data, |notes| change(notes.copies.entry(text).or_insert(Copy { since: now, ..Copy::default() }))));
    if let Err(error) = done.await.and_then(|done| done.map_err(|e| e.to_string())) {
        logging::warn("LOCAL", "没法记下没有项目在用的内部副本", json!({ "error": error }));
    }
}

/// The folders of copies, and of what is left of them.
pub(super) fn look(data_dir: &Path) -> io::Result<BTreeSet<Name>> {
    let local = registry::normalize(data_dir).join("local");
    if !files::stands(&local)? {
        return Ok(BTreeSet::new());
    }
    let mut names = BTreeSet::new();
    for entry in fs::read_dir(&local)? {
        let entry = entry?;
        // A plain file is no copy, whatever it is called. A link is told: something else stood there once.
        if !entry.file_type()?.is_file() {
            names.extend(entry.file_name().to_str().and_then(Name::parse));
        }
    }
    Ok(names)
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

/// What the files below `dir` take, links not followed.
pub(super) fn size(dir: &Path) -> io::Result<u64> {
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

pub(super) fn again(mut work: impl FnMut() -> io::Result<()>) -> io::Result<()> {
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
pub(super) fn gone(going: &Path, remove: fn(&Path) -> io::Result<()>) -> io::Result<()> {
    again(|| {
        let done = remove(going);
        match fs::symlink_metadata(going) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e),
            Ok(_) => done.and_then(|()| Err(io::Error::other("还有内容没删掉"))),
        }
    })
}

pub(super) fn entries(dir: &Path) -> io::Result<Vec<(String, PathBuf)>> {
    if files::is_link(dir)? {
        return Err(io::Error::other(format!("{} 是链接", dir.display())));
    }
    let entries = match fs::read_dir(dir) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        entries => entries?,
    };
    entries.map(|entry| entry.map(|e| (e.file_name().to_string_lossy().into_owned(), e.path()))).collect()
}

/// What tests let happen at the worst moment of a deletion, by the data folder.
#[cfg(test)]
pub(super) mod moment {
    use std::path::{Path, PathBuf};
    use std::sync::Mutex;

    type Work = Box<dyn FnOnce() + Send>;
    static BEFORE: Mutex<Vec<(PathBuf, Work)>> = Mutex::new(Vec::new());
    static FAILING: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());
    static STUCK: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());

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

    /// A moment between two steps of a deletion (`removal::Job::carry_out`).
    #[derive(Debug, Clone, Copy, PartialEq)]
    pub enum Stage {
        /// Before a look, also the first one.
        Asked,
        Marked,
        Renamed,
        Looked,
        Told,
        Noted,
    }

    type Then = Box<dyn FnOnce() -> bool + Send>;
    static AT: Mutex<Vec<(PathBuf, Stage, Then)>> = Mutex::new(Vec::new());

    /// Once, when a deletion in this data folder gets to `stage`. With `true` it stays there for good, as one whose kernel
    /// was killed at that moment does once it is dropped.
    pub fn at(data_dir: &Path, stage: Stage, then: impl FnOnce() -> bool + Send + 'static) {
        AT.lock().unwrap().push((data_dir.to_path_buf(), stage, Box::new(then)));
    }

    pub async fn reached(data_dir: &Path, stage: Stage) {
        let then = {
            let mut all = AT.lock().unwrap();
            all.iter().position(|(at, when, _)| at == data_dir && *when == stage).map(|n| all.remove(n).2)
        };
        if then.is_some_and(|then| then()) {
            std::future::pending::<()>().await;
        }
    }

    /// No file of a copy in this data folder can be deleted from here on, for the user's own clicks.
    pub fn fail_to_delete(data_dir: &Path) {
        FAILING.lock().unwrap().push(super::registry::normalize(data_dir));
    }

    pub fn works_again(data_dir: &Path) {
        FAILING.lock().unwrap().retain(|at| *at != super::registry::normalize(data_dir));
    }

    /// From here on a copy in this data folder that is called `.deleting` keeps that name, as one a program has a file of open.
    pub fn keep_the_name(data_dir: &Path) {
        STUCK.lock().unwrap().push(data_dir.to_path_buf());
    }

    pub fn give_it_back(data_dir: &Path) {
        STUCK.lock().unwrap().retain(|at| at != data_dir);
    }

    pub fn is_stuck(data_dir: &Path) -> bool {
        STUCK.lock().unwrap().iter().any(|at| at == data_dir)
    }

    pub fn fails(dir: &Path) -> bool {
        FAILING.lock().unwrap().iter().any(|at| dir.starts_with(at))
    }
}

#[cfg(test)]
#[path = "cleanup_tests.rs"]
mod tests;
