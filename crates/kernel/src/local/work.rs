//! A local folder project at work (design 4.2, 4.8): which folder a run's Git commands use, and the
//! moments the mirror is brought up to date: when a plan is approved, when a run that needs no
//! approval is dispatched, and before a planning, which reads the mirror and never the user's folder.
//! Everything here answers `None` (or the folder as given) for a Git project at the first line of
//! `registered`, before it touches the database, so the callers' Git path stays what it was.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Mutex as StdMutex, OnceLock, Weak};
use std::time::{Duration, Instant};

use chrono::TimeZone;
use serde_json::{Map, Value, json};
use tokio::sync::{Mutex, OwnedMutexGuard};

use super::cleanup::Name;
use super::files;
use super::jobs;
use super::lock::{self, FileLock};
use super::mirror::{self, MirrorError};
use super::publish::blocking;
use super::registry::{self, LocalProject, Status};
use super::removal;
use super::scan::Native;
use super::{ProjectKind, classify, undo};
use crate::db::Db;
use crate::error::{ApiError, ApiResult};
use crate::orchestrator::managed::{approval_facts, approval_workspace, not_checked};
use crate::orchestrator::recovery;
use crate::orchestrator::stopping::NOT_STARTED;
use crate::server::Shared;
use crate::worktree::{Answers, NoAnswer};
use crate::{logging, repo};

/// `targetKind` of a run on a local folder project; a Git run has no such key.
pub const LOCAL_FOLDER: &str = "localFolder";

/// Whether members may work on local folder projects. With `false` nothing is dispatched on them any
/// more, for the case that the write-back (`publish`) has to be taken out of use.
pub const WRITE_BACK_READY: bool = true;

/// How long a planning waits for someone else who has the project before it plans on the copy as it is.
const PLANNING_WAIT: Duration = Duration::from_secs(20);
/// How long an automatic write (dispatch sync, write-back, undo) waits for active readers before refusing.
const READERS_WAIT: Duration = Duration::from_secs(5);
const GIT_LIMIT: Duration = Duration::from_secs(30);
const LOCK_PAUSE: Duration = Duration::from_millis(50);
/// Whoever only looks whether a copy could be deleted or updated keeps readers out for a moment.
const READING_ATTEMPTS: u32 = 40;
/// More of this program's own commits than this after a delivery are not looked through.
const MAX_SYNCS: usize = 1_000;

/// What kind of reader currently reads inside a project's internal copy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReaderKind {
    Planning,
    Compact,
    CodeIndex,
    ConflictView,
    Other,
}

impl ReaderKind {
    fn label(self) -> &'static str {
        match self {
            ReaderKind::Planning => "正在规划",
            ReaderKind::Compact => "正在整理对话摘要",
            ReaderKind::CodeIndex => "正在建立或读取代码索引",
            ReaderKind::ConflictView => "正在查看写回冲突",
            ReaderKind::Other => "正在读取程序里保存的那一份",
        }
    }
}

#[derive(Debug, Default, Clone, Copy)]
struct ReaderCounts {
    planning: usize,
    compact: usize,
    code_index: usize,
    conflict_view: usize,
    other: usize,
}

impl ReaderCounts {
    fn slot(&mut self, kind: ReaderKind) -> &mut usize {
        match kind {
            ReaderKind::Planning => &mut self.planning,
            ReaderKind::Compact => &mut self.compact,
            ReaderKind::CodeIndex => &mut self.code_index,
            ReaderKind::ConflictView => &mut self.conflict_view,
            ReaderKind::Other => &mut self.other,
        }
    }

    fn total(&self) -> usize {
        self.planning + self.compact + self.code_index + self.conflict_view + self.other
    }

    fn labels(&self) -> Vec<&'static str> {
        let mut out = Vec::new();
        for (count, kind) in [
            (self.planning, ReaderKind::Planning),
            (self.compact, ReaderKind::Compact),
            (self.code_index, ReaderKind::CodeIndex),
            (self.conflict_view, ReaderKind::ConflictView),
            (self.other, ReaderKind::Other),
        ] {
            if count > 0 {
                out.push(kind.label());
            }
        }
        out
    }
}

/// Truthful description of who is currently reading an internal copy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReadersBusy {
    /// Registered readers in this process.
    Local(Vec<&'static str>),
    /// A tool-enabled supervisor CLI (`direct.rs::run_cli`) holds `<project>.cli.lock`.
    DirectCli,
    /// Another process (e.g. `--mcp-stdio`) holds `<project>.reading.lock`.
    OtherProcess,
}

impl ReadersBusy {
    pub fn who(&self) -> String {
        match self {
            ReadersBusy::Local(labels) => format!("当前{}", labels.join("、")),
            ReadersBusy::DirectCli => "主控命令行正在读取程序里保存的那一份".into(),
            ReadersBusy::OtherProcess => "另一个进程正在读取程序里保存的那一份".into(),
        }
    }
}

static ACTIVE_READERS: LazyLock<StdMutex<HashMap<(String, String), ReaderCounts>>> = LazyLock::new(StdMutex::default);
static HELD_NO_READERS: LazyLock<StdMutex<HashMap<(String, String), Keepers>>> = LazyLock::new(StdMutex::default);

/// How many [`NoReadersGuard`]s this process has on a copy, by who took them.
#[derive(Debug, Default, Clone, Copy)]
struct Keepers {
    turns: usize,
    removals: usize,
    steps: usize,
}

/// Who took a [`NoReadersGuard`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Keeper {
    /// A writer, for all it does (`Turn`).
    Turn,
    /// The same of a removal of the copy, from the look at what is in it on.
    Removal,
    /// One step on the copy that found no `Turn` keeping readers out (`mirror::ensure_no_readers`).
    Step,
}

impl Keepers {
    fn slot(&mut self, by: Keeper) -> &mut usize {
        match by {
            Keeper::Turn => &mut self.turns,
            Keeper::Removal => &mut self.removals,
            Keeper::Step => &mut self.steps,
        }
    }

    fn total(&self) -> usize {
        self.turns + self.removals + self.steps
    }
}

fn data_dir_key(data_dir: &Path) -> String {
    let norm = registry::normalize(data_dir);
    let raw = norm.to_string_lossy();
    #[cfg(windows)]
    let stripped = if let Some(unc) = raw.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{unc}")
    } else if let Some(rest) = raw.strip_prefix(r"\\?\") {
        rest.to_string()
    } else {
        raw.into_owned()
    };
    #[cfg(not(windows))]
    let stripped = raw.into_owned();

    #[cfg(windows)]
    let mut out = stripped.replace('/', "\\");
    #[cfg(not(windows))]
    let mut out = stripped;

    #[cfg(windows)]
    {
        while out.len() > 3 && out.ends_with('\\') {
            out.pop();
        }
        out.to_lowercase()
    }
    #[cfg(target_os = "macos")]
    {
        while out.len() > 1 && out.ends_with('/') {
            out.pop();
        }
        if super::writeback::volume_ignores_case(&norm) { out.to_lowercase() } else { out }
    }
    #[cfg(all(not(windows), not(target_os = "macos")))]
    {
        while out.len() > 1 && out.ends_with('/') {
            out.pop();
        }
        out
    }
}

fn reader_key(data_dir: &Path, project_id: &str) -> (String, String) {
    (data_dir_key(data_dir), project_id.to_string())
}

/// Whether this process currently has any registered reader on `(data_dir, project_id)`.
pub(super) fn has_local_readers(data_dir: &Path, project_id: &str) -> bool {
    let key = reader_key(data_dir, project_id);
    ACTIVE_READERS.lock().unwrap_or_else(|p| p.into_inner()).get(&key).is_some_and(|c| c.total() > 0)
}

/// Truthful description of this process's active readers on `(data_dir, project_id)`, if any.
pub(super) fn describe_local_readers(data_dir: &Path, project_id: &str) -> Option<ReadersBusy> {
    let key = reader_key(data_dir, project_id);
    let table = ACTIVE_READERS.lock().unwrap_or_else(|p| p.into_inner());
    let labels = table.get(&key)?.labels();
    (!labels.is_empty()).then_some(ReadersBusy::Local(labels))
}

/// Whether this process's outer `Turn` already holds exclusive `no_readers` + `try_no_cli`.
pub(super) fn holds_no_readers(data_dir: &Path, project_id: &str) -> bool {
    let held = keepers(data_dir, project_id);
    held.turns + held.removals > 0
}

fn keepers(data_dir: &Path, project_id: &str) -> Keepers {
    let key = reader_key(data_dir, project_id);
    HELD_NO_READERS.lock().unwrap_or_else(|p| p.into_inner()).get(&key).copied().unwrap_or_default()
}

/// Whether this process holds `<project>.cli.lock` alone right now, for a whole `Turn` or for one step: then no supervisor
/// CLI, of any process, has it shared. It says nothing of who asks and lets nobody change the copy: that is
/// [`holds_no_readers`]. A guard is counted after it has both locks and no more before it gives one back.
pub(super) fn keeps_clis_out(data_dir: &Path, project_id: &str) -> bool {
    keepers(data_dir, project_id).total() > 0
}

/// Tells a test when it is let go.
#[cfg(test)]
#[derive(Debug)]
struct LetGo(String, &'static str);

#[cfg(test)]
impl Drop for LetGo {
    fn drop(&mut self) {
        test_hooks::record_guard_drop(&self.0, self.1);
    }
}

/// One of the two locks; a test is told when it is let go.
#[derive(Debug)]
struct GuardLock {
    _lock: FileLock,
    #[cfg(test)]
    _gone: LetGo,
}

/// Cross-process exclusive guard keeping all readers and direct CLIs out while a writer mutates the copy.
#[derive(Debug)]
pub(super) struct NoReadersGuard {
    key: (String, String),
    by: Keeper,
    // In this order: whoever takes both takes them the other way round.
    _no_cli: GuardLock,
    _no_readers: GuardLock,
}

impl NoReadersGuard {
    /// Both locks, held alone, for one step on the copy.
    pub(super) fn of_step(data_dir: &Path, project_id: &str, no_readers: FileLock, no_cli: FileLock) -> Self {
        Self::new(data_dir, project_id, Keeper::Step, no_readers, no_cli)
    }

    fn new(data_dir: &Path, project_id: &str, by: Keeper, no_readers: FileLock, no_cli: FileLock) -> Self {
        let key = reader_key(data_dir, project_id);
        *HELD_NO_READERS.lock().unwrap_or_else(|p| p.into_inner()).entry(key.clone()).or_default().slot(by) += 1;
        let no_cli = GuardLock {
            _lock: no_cli,
            #[cfg(test)]
            _gone: LetGo(key.1.clone(), "cli"),
        };
        let no_readers = GuardLock {
            _lock: no_readers,
            #[cfg(test)]
            _gone: LetGo(key.1.clone(), "readers"),
        };
        Self { key, by, _no_cli: no_cli, _no_readers: no_readers }
    }
}

impl Drop for NoReadersGuard {
    fn drop(&mut self) {
        let mut table = HELD_NO_READERS.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(held) = table.get_mut(&self.key) {
            let count = held.slot(self.by);
            *count = count.saturating_sub(1);
            if held.total() == 0 {
                table.remove(&self.key);
            }
        }
    }
}

fn try_no_readers_now(data_dir: &Path, project_id: &str) -> Result<Result<NoReadersGuard, ReadersBusy>, String> {
    try_no_readers_as(data_dir, project_id, Keeper::Turn)
}

fn try_no_readers_as(data_dir: &Path, project_id: &str, by: Keeper) -> Result<Result<NoReadersGuard, ReadersBusy>, String> {
    if let Some(local) = describe_local_readers(data_dir, project_id) {
        return Ok(Err(local));
    }
    let Some(no_readers) = lock::no_readers(data_dir, project_id).map_err(|e| no_lock(&e))? else {
        return Ok(Err(describe_local_readers(data_dir, project_id).unwrap_or(ReadersBusy::OtherProcess)));
    };
    let Some(no_cli) = lock::try_no_cli(data_dir, project_id).map_err(|e| no_lock(&e))? else {
        return Ok(Err(describe_local_readers(data_dir, project_id).unwrap_or(ReadersBusy::DirectCli)));
    };
    Ok(Ok(NoReadersGuard::new(data_dir, project_id, by, no_readers, no_cli)))
}

fn readers_wait_limit(_project_id: &str) -> Duration {
    #[cfg(test)]
    if let Some(limit) = test_hooks::readers_wait(_project_id) {
        return limit;
    }
    READERS_WAIT
}

/// What the user is told when a stop ended the wait of work that is no dispatch: a write-back, an undo.
const STOPPED_WAITING: &str = "你点了停止，这次没有继续，没有动你的文件夹。需要的话请再试一次。";

/// `stopped`: what is said when a stop of the session ends the wait.
async fn wait_no_readers(state: &Shared, project: &LocalProject, stopped: &str) -> Result<NoReadersGuard, String> {
    let deadline = Instant::now() + readers_wait_limit(&project.id);
    loop {
        match try_no_readers_now(&state.data_dir, &project.id)? {
            Ok(guard) => return Ok(guard),
            Err(busy) => {
                #[cfg(test)]
                test_hooks::notify_waiting(&project.id);
                if state.orchestrator.shutting_down() {
                    return Err("程序正在退出，没有开始。".into());
                }
                if crate::orchestrator::stopping::overtaken(state) {
                    return Err(stopped.into());
                }
                if Instant::now() >= deadline {
                    return Err(format!("{}，等待超时仍未结束，这次没有继续。你的文件夹没有改动，请等它结束后再试。", busy.who()));
                }
                tokio::time::sleep(LOCK_PAUSE).await;
            }
        }
    }
}

#[cfg(test)]
pub(crate) mod test_hooks {
    use std::collections::HashMap;
    use std::sync::{LazyLock, Mutex};
    use std::time::Duration;

    type Job = Box<dyn FnOnce() + Send>;
    type PausePair = (tokio::sync::oneshot::Sender<()>, tokio::sync::oneshot::Receiver<()>);

    static READERS_WAIT_OVERRIDE: LazyLock<Mutex<HashMap<String, Duration>>> = LazyLock::new(Mutex::default);
    static WAIT_NOTIFY: LazyLock<Mutex<HashMap<String, tokio::sync::oneshot::Sender<()>>>> = LazyLock::new(Mutex::default);
    static LOCK_WAIT_NOTIFY: LazyLock<Mutex<HashMap<String, tokio::sync::oneshot::Sender<()>>>> = LazyLock::new(Mutex::default);
    static READING_WAIT_NOTIFY: LazyLock<Mutex<HashMap<String, tokio::sync::oneshot::Sender<()>>>> = LazyLock::new(Mutex::default);
    static AFTER_READING_LOCK: LazyLock<Mutex<HashMap<String, Job>>> = LazyLock::new(Mutex::default);
    static GUARD_DROP_LOG: LazyLock<Mutex<HashMap<String, Vec<&'static str>>>> = LazyLock::new(Mutex::default);
    static DISPATCH_PAUSES: LazyLock<Mutex<HashMap<(String, DispatchAt), PausePair>>> = LazyLock::new(Mutex::default);

    pub fn set_readers_wait(project_id: &str, limit: Duration) {
        READERS_WAIT_OVERRIDE.lock().unwrap().insert(project_id.to_string(), limit);
    }

    pub fn clear_readers_wait(project_id: &str) {
        READERS_WAIT_OVERRIDE.lock().unwrap().remove(project_id);
    }

    pub fn readers_wait(project_id: &str) -> Option<Duration> {
        READERS_WAIT_OVERRIDE.lock().unwrap().get(project_id).copied()
    }

    pub fn on_wait(project_id: &str) -> tokio::sync::oneshot::Receiver<()> {
        let (tx, rx) = tokio::sync::oneshot::channel();
        WAIT_NOTIFY.lock().unwrap().insert(project_id.to_string(), tx);
        rx
    }

    pub fn notify_waiting(project_id: &str) {
        if let Some(tx) = WAIT_NOTIFY.lock().unwrap().remove(project_id) {
            let _ = tx.send(());
        }
    }

    /// Told when somebody has found the project's own lock taken and waits for it.
    pub fn on_lock_wait(project_id: &str) -> tokio::sync::oneshot::Receiver<()> {
        let (tx, rx) = tokio::sync::oneshot::channel();
        LOCK_WAIT_NOTIFY.lock().unwrap().insert(project_id.to_string(), tx);
        rx
    }

    pub fn notify_lock_waiting(project_id: &str) {
        if let Some(tx) = LOCK_WAIT_NOTIFY.lock().unwrap().remove(project_id) {
            let _ = tx.send(());
        }
    }

    pub fn on_reading_wait(project_id: &str) -> tokio::sync::oneshot::Receiver<()> {
        let (tx, rx) = tokio::sync::oneshot::channel();
        READING_WAIT_NOTIFY.lock().unwrap().insert(project_id.to_string(), tx);
        rx
    }

    pub fn notify_reading_waiting(project_id: &str) {
        if let Some(tx) = READING_WAIT_NOTIFY.lock().unwrap().remove(project_id) {
            let _ = tx.send(());
        }
    }

    pub fn set_after_reading_lock(project_id: &str, f: impl FnOnce() + Send + 'static) {
        AFTER_READING_LOCK.lock().unwrap().insert(project_id.to_string(), Box::new(f));
    }

    pub fn hit_after_reading_lock(project_id: &str) {
        if let Some(f) = AFTER_READING_LOCK.lock().unwrap().remove(project_id) {
            f();
        }
    }

    pub fn start_guard_drop_capture(project_id: &str) {
        GUARD_DROP_LOG.lock().unwrap().insert(project_id.to_string(), Vec::new());
    }

    pub fn record_guard_drop(project_id: &str, tag: &'static str) {
        if let Some(log) = GUARD_DROP_LOG.lock().unwrap().get_mut(project_id) {
            log.push(tag);
        }
    }

    pub fn take_guard_drops(project_id: &str) -> Vec<&'static str> {
        GUARD_DROP_LOG.lock().unwrap().remove(project_id).unwrap_or_default()
    }

    /// Where a dispatch can be stopped.
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
    pub enum DispatchAt {
        /// It may start (synced, or checked on the copy as it is), and nothing is recorded yet.
        Checked,
        /// The run is registered, and has neither tasks nor a candidate yet.
        Registered,
    }

    pub fn pause_dispatch(run_id: &str, at: DispatchAt) -> (tokio::sync::oneshot::Receiver<()>, tokio::sync::oneshot::Sender<()>) {
        let (arrived_tx, arrived_rx) = tokio::sync::oneshot::channel();
        let (resume_tx, resume_rx) = tokio::sync::oneshot::channel();
        DISPATCH_PAUSES.lock().unwrap().insert((run_id.to_string(), at), (arrived_tx, resume_rx));
        (arrived_rx, resume_tx)
    }

    pub async fn reach_dispatch(run_id: &str, at: DispatchAt) {
        let pair = DISPATCH_PAUSES.lock().unwrap().remove(&(run_id.to_string(), at));
        if let Some((arrived_tx, resume_rx)) = pair {
            let _ = arrived_tx.send(());
            let _ = resume_rx.await;
        }
    }
}

/// `WRITE_BACK_READY`, which a test can take back for one project.
fn write_back_ready(_project: &LocalProject) -> bool {
    #[cfg(test)]
    if closed::has(&_project.id) {
        return false;
    }
    WRITE_BACK_READY
}

/// Projects of tests that run as if `WRITE_BACK_READY` were `false`.
#[cfg(test)]
pub mod closed {
    use std::sync::Mutex;

    static PROJECTS: Mutex<Vec<String>> = Mutex::new(Vec::new());

    pub fn add(id: &str) {
        PROJECTS.lock().unwrap().push(id.into());
    }

    pub fn has(id: &str) -> bool {
        PROJECTS.lock().unwrap().iter().any(|p| p == id)
    }
}

/// The project registered for `folder`; `None` for a Git project (decided by looking for `.git`
/// only, unless the path leads through a link: see `classify`) and for a folder nobody registered.
async fn registered(state: &Shared, folder: &str) -> Result<Option<LocalProject>, String> {
    let path = PathBuf::from(folder);
    if registry::in_place(&path) && registry::git_marker(&path).is_some() {
        return Ok(None);
    }
    let kind = state.db.call(move |conn| Ok(classify(conn, &path)?)).await.map_err(|e| e.told_of("读取项目记录"))?;
    Ok(match kind {
        ProjectKind::LocalFolder(project) => Some(*project),
        ProjectKind::Git { .. } | ProjectKind::Unregistered => None,
    })
}

/// What a removal that stopped on its way has left of the project, for the user, with where they go on; the same words
/// for everyone who cannot work for it.
async fn left(state: &Shared, project: &LocalProject) -> Result<Option<String>, String> {
    let (data, row) = (state.data_dir.clone(), project.clone());
    let left = blocking(move || removal::left(&data, &row).map(|left| left.map(|left| removal::told_with_way(&data, &row, left))));
    left.await?.map_err(|error| format!("读不到程序里保存的那一份以前的删除记录：{error}。请重试。"))
}

/// [`left`] of the project at `folder`, when it is one.
pub async fn stopped_removal(state: &Shared, folder: &str) -> Option<String> {
    let project = registered(state, folder).await.ok()??;
    left(state, &project).await.ok()?
}

/// `mine`: the caller has the project's lock.
async fn ready(state: &Shared, project: &LocalProject, mine: bool) -> Result<(), String> {
    if let Some(why) = left(state, project).await? {
        // Whoever has the lock may be removing it at this moment, and may still give it its name back.
        if mine || lock::project(&state.data_dir, &project.id).map_err(|e| no_lock(&e))?.is_some() {
            return Err(why);
        }
        if project.status == Status::Failed {
            return Err("这个本地文件夹项目正在被移除，请等它结束。".into());
        }
    }
    match project.status {
        Status::Ready => Ok(()),
        Status::Scanning | Status::Copying | Status::Recording => Err("这个文件夹还没导入完，请等导入完成后再试。".into()),
        Status::TooLarge | Status::Failed => Err("这个文件夹没有导入成功，请先在项目里重新导入。".into()),
    }
}

/// The local folder project at `folder`, ready to work on. `None` for a Git project (decided by
/// looking for `.git` only) and for a folder nobody registered.
pub async fn find(state: &Shared, folder: &str) -> Result<Option<LocalProject>, String> {
    find_as(state, folder, false).await
}

async fn find_as(state: &Shared, folder: &str, mine: bool) -> Result<Option<LocalProject>, String> {
    let Some(project) = registered(state, folder).await? else { return Ok(None) };
    if !write_back_ready(&project) {
        return Err("这个版本还不能把改动写回本地文件夹，暂时不能在这个项目里派工。".into());
    }
    ready(state, &project, mine).await?;
    Ok(Some(project))
}

/// The half of a mirror's lock that lives in this process: waiters line up here. Everything that
/// changes a copy takes a whole [`Turn`] (`hold`, `claim`), never this alone.
pub fn turn(mirror: &Path) -> Arc<Mutex<()>> {
    static TURNS: OnceLock<StdMutex<HashMap<PathBuf, Arc<Mutex<()>>>>> = OnceLock::new();
    let mut turns = TURNS.get_or_init(Default::default).lock().unwrap_or_else(|p| p.into_inner());
    turns.entry(mirror.to_path_buf()).or_default().clone()
}

/// The lock of one project, against every other task and every other process on this data folder
/// (`lock.rs`): a sync, a refresh, a deletion, a write-back or an undo each hold it to the end, and a
/// dispatch until its run is registered.
#[derive(Debug)]
pub struct Turn {
    // In this order: reader exclusivity is released first, then the project file lock, then the in-process mutex.
    no_readers: Option<NoReadersGuard>,
    _file: FileLock,
    _here: OwnedMutexGuard<()>,
}

/// A copy that did not get its name back from a deletion that was not carried out keeps others from taking it for missing
/// and making another one. Nobody asked for its name here, so it is left as it is: that takes a click of the user
/// (`with_its_name`). For the holder of the lock.
async fn has_its_name(state: &Shared, project: &LocalProject) -> Result<(), String> {
    let (data, Some(name)) = (state.data_dir.clone(), Name::of(&project.id)) else { return Ok(()) };
    match blocking(move || removal::is_renamed(&data, &name)).await? {
        Ok(false) => Ok(()),
        Ok(true) => left(state, project).await?.map_or(Ok(()), Err),
        Err(error) => Err(format!("读不到程序里保存的那一份以前的删除记录：{error}。请重试。")),
    }
}

/// The copy is all there under its own name: whatever the project says of a deletion that was to begin is over. For the
/// holder of the lock, at a click of the user.
pub(super) async fn whole_again(state: &Shared, project: &LocalProject) -> ApiResult<()> {
    let Some(base) = files::base(&state.data_dir, &project.id) else { return Ok(()) };
    if !removal::was_told(project) || project.last_sync_sha.is_none() || !matches!(files::stands(&base), Ok(true)) {
        return Ok(());
    }
    let id = project.id.clone();
    state.db.call(move |conn| Ok(registry::set_status(conn, &id, Status::Ready, "")?)).await?;
    Ok(())
}

/// The user wants the copy read again: then it gets its name back first. `Err`: it still does not.
async fn with_its_name(state: &Shared, project: &LocalProject) -> Result<(), String> {
    let (data, Some(name)) = (state.data_dir.clone(), Name::of(&project.id)) else { return Ok(()) };
    let back = blocking(move || removal::take_back(&data, &name)).await?;
    back.map_err(|why| {
        logging::warn("LOCAL", "内部副本还没有改回原来的名字", json!({ "project": project.id, "error": why.detail }));
        format!("程序里保存的那一份上次{}。关掉正在用它的程序后请再试，或者再点一次移除。", why.said)
    })
}

fn no_lock(error: &std::io::Error) -> String {
    format!("没法占住程序里保存的那一份：{error}。你的文件夹没有改动，请重试。")
}

/// `stopped`: what is said when a stop of the session ends the wait; `None` for what a stop must not keep from being done.
async fn take(state: &Shared, project: &LocalProject, stopped: Option<&str>) -> Result<Turn, String> {
    let here = turn(&project.mirror_path).lock_owned().await;
    loop {
        if let Some(file) = lock::project(&state.data_dir, &project.id).map_err(|e| no_lock(&e))? {
            let turn = Turn { no_readers: None, _file: file, _here: here };
            has_its_name(state, project).await?;
            super::purge::recover::recover_if_unfinished(&state.data_dir, &state.db, project).await?;
            return Ok(turn);
        }
        if state.orchestrator.shutting_down() {
            return Err("程序正在退出，没有开始。".into());
        }
        if let Some(why) = stopped.filter(|_| crate::orchestrator::stopping::overtaken(state)) {
            return Err(why.into());
        }
        #[cfg(test)]
        test_hooks::notify_lock_waiting(&project.id);
        tokio::time::sleep(LOCK_PAUSE).await;
    }
}

/// The project whose internal copy is at `mirror`, with its lock, whatever state either is in; `None`
/// when it was deleted.
pub async fn lock_for(state: &Shared, mirror: &Path) -> Result<Option<(LocalProject, Turn)>, String> {
    let find = async || {
        let mirror = registry::normalize(mirror);
        let rows = state.db.call(|conn| Ok(registry::list(conn)?)).await.map_err(|e| e.message)?;
        Ok::<_, String>(rows.into_iter().find(|row| registry::normalize(&row.mirror_path) == mirror))
    };
    let Some(project) = find().await? else { return Ok(None) };
    let turn = take(state, &project, None).await?;
    match find().await? {
        Some(now) if now.id == project.id => Ok(Some((now, turn))),
        _ => {
            lock::forget_project(&state.data_dir, &project.id);
            Ok(None)
        }
    }
}

/// The project's lock for a refresh or a deletion: refused at once (`jobs::in_use` /
/// `jobs::reading_in_use`) while someone else has it, anyone reads in the copy, or a run of the
/// project works, in this process or another. A run that waits for the user's decision keeps a
/// refresh out too; a deletion asks the user about it first (`undecided`).
pub async fn claim(state: &Shared, project: &LocalProject, deleting: bool) -> ApiResult<Turn> {
    let (turn, busy) = idle(state, project, deleting).await?;
    // Who deletes it looks for it under both names. A run that waits for the user needs it under its own as well.
    if !deleting {
        with_its_name(state, project).await.map_err(|why| ApiError::conflict(why, Some("LOCAL_PROJECT_IN_USE")))?;
        whole_again(state, project).await?;
    }
    match busy {
        Some(goals) if !deleting => Err(jobs::undecided(&goals)),
        _ => Ok(turn),
    }
}

/// The same for work the user did not ask for: refused as for a refresh, and the copy keeps the name it has.
pub async fn claim_unasked(state: &Shared, project: &LocalProject) -> ApiResult<Turn> {
    let (turn, busy) = idle(state, project, false).await?;
    busy.map_or(Ok(turn), |goals| Err(jobs::undecided(&goals)))
}

/// The lock of a project nobody works on and nobody reads, and the goals of the runs that wait for the user.
async fn idle(state: &Shared, project: &LocalProject, deleting: bool) -> ApiResult<(Turn, Option<Vec<String>>)> {
    let here = turn(&project.mirror_path).try_lock_owned().map_err(|_| jobs::in_use())?;
    let file = lock::project(&state.data_dir, &project.id).map_err(|e| ApiError::internal(no_lock(&e)))?;
    let mut turn = Turn { no_readers: None, _file: file.ok_or_else(jobs::in_use)?, _here: here };
    let busy_state = match busy(state, project).await.map_err(ApiError::internal)? {
        None => None,
        Some(Busy::Working) => return Err(jobs::in_use()),
        Some(Busy::Undecided(goals)) => Some(goals),
    };
    let by = if deleting { Keeper::Removal } else { Keeper::Turn };
    let guard = try_no_readers_as(&state.data_dir, &project.id, by)
        .map_err(ApiError::internal)?
        .map_err(|readers| jobs::reading_in_use(&readers, deleting))?;
    turn.no_readers = Some(guard);
    if !deleting {
        super::purge::recover::recover_if_unfinished(&state.data_dir, &state.db, project)
            .await
            .map_err(|why| ApiError::conflict(why, Some("LOCAL_PROJECT_IN_USE")))?;
    }
    Ok((turn, busy_state))
}

/// Marks a run as working on the project for every other process, until the lock is dropped. Every run
/// on a local folder passes here before a member starts, also one that goes on after an interruption and
/// is not synced: its copy may be from a version that let the user's global git settings lose results.
pub async fn mark(state: &Shared, project: &LocalProject, run_id: &str) -> Result<FileLock, String> {
    own_lists(state, project).await.map_err(|e| {
        let what = "没法让程序里保存的那一份不受你电脑上的全局 git 忽略清单和属性文件影响";
        match e {
            MirrorError::Blocked(why) => format!("{what}：{why}为免漏收成果，没有开始；你的文件夹没有改动。"),
            e => format!("{what}：{e}。为免漏收成果，没有开始；你的文件夹没有改动，请重试。"),
        }
    })?;
    let (data_dir, id, run_id) = (state.data_dir.clone(), project.id.clone(), run_id.to_string());
    let marked = tokio::task::spawn_blocking(move || lock::run(&data_dir, &id, &run_id)).await.map_err(|e| e.to_string())?;
    marked.map_err(|e| no_lock(&e))?.ok_or_else(|| "这一轮任务正在另一个进程里执行，没有重复开始。".into())
}

async fn own_lists(state: &Shared, project: &LocalProject) -> Result<(), MirrorError> {
    let base = files::base(&state.data_dir, &project.id).ok_or_else(|| MirrorError::Io("not a project id".into()))?;
    mirror::only_own_lists(&mirror::Area::new(&base, &project.root_path)?).await
}

/// A local folder project held for one approval: nothing else syncs or writes it back meanwhile.
pub struct Hold {
    project: LocalProject,
    turn: Arc<Turn>,
}

/// Holds the project at `folder`; `None` when it is not a local folder project (see `find`). A
/// project that is gone once the wait is over is an error: its folder must never pass for a Git one.
/// Waits up to `READERS_WAIT` for active readers to finish so the copy is never mutated under them.
pub async fn hold(state: &Shared, folder: &str) -> Result<Option<Hold>, String> {
    hold_as(state, folder, NOT_STARTED).await
}

/// [`hold`] for what is no dispatch (a write-back, an undo): a stop of the session is told in other words.
pub(super) async fn hold_to_change(state: &Shared, folder: &str) -> Result<Option<Hold>, String> {
    hold_as(state, folder, STOPPED_WAITING).await
}

async fn hold_as(state: &Shared, folder: &str, stopped: &str) -> Result<Option<Hold>, String> {
    let Some(project) = find(state, folder).await? else { return Ok(None) };
    let mut turn = take(state, &project, Some(stopped)).await?;
    // The row may have changed while this waited.
    match find_as(state, folder, true).await? {
        Some(now) if now.id == project.id => {
            let guard = wait_no_readers(state, &now, stopped).await?;
            turn.no_readers = Some(guard);
            Ok(Some(Hold { project: now, turn: Arc::new(turn) }))
        }
        _ => {
            lock::forget_project(&state.data_dir, &project.id);
            Err("这个本地文件夹项目刚刚被删除或换掉了，没有派工。请重新打开它。".into())
        }
    }
}

fn format_mapped_sync_time<Tz: TimeZone>(mapped: chrono::LocalResult<chrono::DateTime<Tz>>) -> String
where
    Tz::Offset: std::fmt::Display,
{
    mapped.earliest().map_or_else(|| "上次导入时".to_string(), |t| t.format("%Y-%m-%d %H:%M").to_string())
}

fn format_sync_time(last_sync_at: Option<i64>) -> String {
    last_sync_at.map_or_else(|| "上次导入时".to_string(), |ms| format_mapped_sync_time(chrono::Local.timestamp_millis_opt(ms)))
}

/// Like [`hold`], for an unapproved dispatch (a direct `@member` mention or MCP `dispatch_worker`):
/// if no reader is active, takes exclusive reader protection so the caller syncs the copy normally;
/// if any reader or direct supervisor CLI is active, keeps the copy as it is without blocking and
/// returns the active readers plus a truthful note explaining why the copy was not refreshed first.
/// The caller MUST still run [`Hold::check_kept`] before starting the run.
pub async fn hold_or_keep(state: &Shared, folder: &str) -> Result<Option<(Hold, Option<(ReadersBusy, String)>)>, String> {
    let Some(project) = find(state, folder).await? else { return Ok(None) };
    let mut turn = take(state, &project, Some(NOT_STARTED)).await?;
    match find_as(state, folder, true).await? {
        Some(now) if now.id == project.id => match try_no_readers_now(&state.data_dir, &now.id)? {
            Ok(guard) => {
                turn.no_readers = Some(guard);
                Ok(Some((Hold { project: now, turn: Arc::new(turn) }, None)))
            }
            Err(readers) => {
                let at = format_sync_time(now.last_sync_at);
                let note = format!(
                    "这次派工用的是 {at} 程序里保存的那一份，在那之后你对文件夹的改动，这次派工看不到。没有先更新的原因：{}，为免影响正在读取的内容，没有先刷新。",
                    readers.who()
                );
                Ok(Some((Hold { project: now, turn: Arc::new(turn) }, Some((readers, note)))))
            }
        },
        _ => {
            lock::forget_project(&state.data_dir, &project.id);
            Err("这个本地文件夹项目刚刚被删除或换掉了，没有派工。请重新打开它。".into())
        }
    }
}

/// Shared pre-start gate: whether a run may start or go on in a local folder project. With `readers` it changes
/// nothing in the copy.
enum StartCheck<'a> {
    /// Starting a new run (with or without active readers). Runs all pre-copy guards identically.
    New { readers: Option<&'a ReadersBusy> },
    /// Resuming an already-recorded undecided run (which is itself undecided and runs without sync).
    Resume,
}

async fn check_can_start(state: &Shared, project: &LocalProject, mode: StartCheck<'_>) -> Result<(), String> {
    match mode {
        StartCheck::Resume => super::lost::nothing_unknown(state, project, &HashMap::new()).await,
        StartCheck::New { readers } => {
            match busy(state, project).await? {
                None => {}
                Some(Busy::Working) => return Err("这个文件夹还有一轮任务没结束，请等它结束或取消后再批准新的方案。".into()),
                Some(Busy::Undecided(goals)) => {
                    return Err(format!(
                        "这个文件夹还有一轮任务在等你决定（{}）：成果还没写回，或者中断后还没继续。请先在恢复区写回、继续或结束它，再批准新的方案。",
                        goals.join("、")
                    ));
                }
            }
            undo::catch_up(state, project, readers).await?;
            if !project.mirror_path.join(".git").is_dir() {
                return Err(told(&MirrorError::NotImported));
            }
            if files::base(&state.data_dir, &project.id).is_none() {
                return Err(told(&MirrorError::Io("not a project id".into())));
            }
            if !registry::in_place(&project.root_path) {
                return Err(told(&MirrorError::Scan(super::scan::ScanError::NotADirectory)));
            }
            // Without a reader the sync that follows asks this itself, right before it copies (`mirror::sync`): once is enough.
            if readers.is_some() { may_operate(state, project).await } else { Ok(()) }
        }
    }
}

/// What a sync would refuse the folder or the copy for before it copies anything: the folder is too large or cannot be read,
/// a link in the copy leads elsewhere. In the words of the sync.
async fn may_operate(state: &Shared, project: &LocalProject) -> Result<(), String> {
    let cancel = Arc::new(AtomicBool::new(false));
    tokio::spawn(cancel_on_shutdown(state.clone(), Arc::downgrade(&cancel)));
    let (st, project, runtime) = (state.clone(), project.clone(), tokio::runtime::Handle::current());
    let looked = tokio::task::spawn_blocking(move || runtime.block_on(jobs::may_operate(&st, &project, &cancel)));
    looked.await.map_err(|e| format!("更新程序里保存的那一份时中断了: {e}"))?.map_err(|e| told(&e))
}

/// Shared pre-start check for resuming a run that goes on without a sync (`recovery_ops.rs`).
pub async fn check_can_resume(state: &Shared, folder: &str) -> Result<(), String> {
    match registered(state, folder).await? {
        Some(project) => check_can_start(state, &project, StartCheck::Resume).await,
        None => Ok(()),
    }
}

/// Alias kept for existing unit tests; delegates to [`check_can_resume`].
#[cfg(test)]
pub async fn nothing_unknown(state: &Shared, folder: &str) -> Result<(), String> {
    check_can_resume(state, folder).await
}

/// Before the conversation `session` is deleted: refused while an undo in it is not over (`lost::keeps_the_session`).
pub fn free_to_delete(conn: &rusqlite::Connection, session: &str) -> ApiResult<()> {
    super::lost::keeps_the_session(conn, session)?.map_or(Ok(()), |why| Err(ApiError::conflict(why, Some("SESSION_UNDO_OPEN"))))
}

/// Whether `folder` is a registered local folder project, whatever state it is in.
pub async fn is_local(state: &Shared, folder: &str) -> bool {
    matches!(registered(state, folder).await, Ok(Some(_)))
}

/// Whether a plan for `folder` has to be approved as one for the user's own files: on its card, in the
/// version it shows. The project is looked up as for the dispatch and the write-back (`registered`); when
/// that cannot be told, it is taken for a local folder.
pub async fn needs_card(state: &Shared, folder: &str) -> bool {
    !matches!(registered(state, folder).await, Ok(None))
}

/// What a plan card says of where its results go: `targetKind`, `targetName` and `targetPath` for a local
/// folder project, `targetKind` alone when the project cannot be looked up, nothing for any other one.
pub async fn card_target(state: &Shared, folder: &str) -> Map<String, Value> {
    let mut facts = Map::new();
    match registered(state, folder).await {
        Ok(None) => {}
        Ok(Some(project)) => {
            let path = project.root_path.to_string_lossy().into_owned();
            let name = project.root_path.file_name().map_or_else(|| path.clone(), |n| n.to_string_lossy().into_owned());
            facts.insert("targetKind".into(), json!(LOCAL_FOLDER));
            facts.insert("targetName".into(), json!(name));
            facts.insert("targetPath".into(), json!(path));
        }
        Err(error) => {
            logging::warn("LOCAL", "读不到项目登记，方案按本地文件夹处理", json!({ "error": error }));
            facts.insert("targetKind".into(), json!(LOCAL_FOLDER));
        }
    }
    facts
}

/// Where a supervisor reads a project.
pub struct Planning {
    /// The folder to plan in: the internal copy of a local folder project, any other folder as given.
    pub folder: String,
    /// For the user, when the copy could not be brought up to date first.
    pub note: Option<String>,
    /// For the user, when something only the copy had was put aside.
    pub aside: Option<String>,
    /// To keep for as long as anything reads there.
    pub reading: Reading,
}

#[derive(Debug)]
struct LocalReaderEntry {
    key: (String, String),
    kind: ReaderKind,
}

impl LocalReaderEntry {
    fn register(data_dir: &Path, project_id: &str, kind: ReaderKind) -> Self {
        let key = reader_key(data_dir, project_id);
        {
            let mut table = ACTIVE_READERS.lock().unwrap_or_else(|p| p.into_inner());
            *table.entry(key.clone()).or_default().slot(kind) += 1;
        }
        Self { key, kind }
    }
}

impl Drop for LocalReaderEntry {
    fn drop(&mut self) {
        let mut table = ACTIVE_READERS.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(counts) = table.get_mut(&self.key) {
            let slot = counts.slot(self.kind);
            *slot = slot.saturating_sub(1);
            if counts.total() == 0 {
                table.remove(&self.key);
            }
        }
    }
}

#[derive(Debug)]
struct HeldReading {
    // Drop OS lock first, then remove in-process registration so there is zero window where
    // the OS lock is held without `ACTIVE_READERS` knowing who holds it.
    _file: FileLock,
    _entry: LocalReaderEntry,
}

/// Somebody reads in an internal copy: nobody changes or deletes it meanwhile, in this process or
/// another. Nothing for any other folder.
#[derive(Debug)]
#[must_use = "the copy may be changed or deleted as soon as this is dropped"]
pub struct Reading(Option<HeldReading>);

/// Why nobody may read now. What this process does it knows. Of another one (the kernel for a `--mcp-stdio` process, or
/// the other way round) it only sees the lock, and that is the same for a removal and an update: a removal that still
/// looks through the copy has left no mark, and a mark may be from one that was stopped (`removal::Job::carry_out`). Then
/// either is said to be possible.
fn reading_refused_message(data_dir: &Path, project_id: &str) -> String {
    const REMOVED: &str = "这个本地文件夹项目正在被移除，没有读取。";
    match jobs::live(project_id).running {
        Some(r) if r.status == "DELETING" => return REMOVED.into(),
        Some(_) => return "这个本地文件夹项目正在导入或刷新，现在不能读取，请等刷新结束后再试。".into(),
        None => {}
    }
    let held = keepers(data_dir, project_id);
    if held.removals > 0 {
        REMOVED.into()
    } else if held.total() > 0 {
        "程序正在更新这个本地文件夹项目里保存的那一份，现在不能读取，请稍后再试。".into()
    } else {
        "这个本地文件夹项目正在被移除或更新，现在不能读取，请稍后再试。".into()
    }
}

fn reading_interrupted(state: Option<&Shared>) -> Option<String> {
    let st = state?;
    if st.orchestrator.shutting_down() {
        return Some("程序正在退出，没有读取。".into());
    }
    if crate::orchestrator::stopping::overtaken(st) {
        return Some("开始之前你点了停止，没有读取。".into());
    }
    None
}

async fn begin_reading_in(state: Option<&Shared>, data_dir: &Path, project_id: &str, kind: ReaderKind) -> Result<Reading, String> {
    for attempt in 0..READING_ATTEMPTS {
        if attempt > 0 {
            tokio::time::sleep(LOCK_PAUSE).await;
        }
        if let Some(why) = reading_interrupted(state) {
            return Err(why);
        }
        // Register in-process BEFORE acquiring the OS lock so a same-process writer can never
        // observe the OS lock held while `ACTIVE_READERS` is empty and misreport `OtherProcess`.
        let entry = LocalReaderEntry::register(data_dir, project_id, kind);
        if let Some(held) = lock::reading(data_dir, project_id).map_err(|e| no_lock(&e))? {
            #[cfg(test)]
            test_hooks::hit_after_reading_lock(project_id);
            return Ok(Reading(Some(HeldReading { _file: held, _entry: entry })));
        }
        drop(entry);
        #[cfg(test)]
        test_hooks::notify_reading_waiting(project_id);
        if let Some(why) = reading_interrupted(state) {
            return Err(why);
        }
    }
    Err(reading_refused_message(data_dir, project_id))
}

async fn begin_reading(state: &Shared, project: &LocalProject, kind: ReaderKind) -> Result<Reading, String> {
    begin_reading_in(Some(state), &state.data_dir, &project.id, kind).await
}

/// Acquires a shared [`Reading`] lock when `mirror` is a registered internal copy's mirror path;
/// returns `Ok(Reading(None))` without touching disk for any other folder.
pub async fn reading_mirror(mirror: &Path, kind: ReaderKind) -> Result<Reading, String> {
    reading_mirror_opt(None, mirror, kind).await
}

/// Like [`reading_mirror`], also honoring session stop and kernel shutdown while waiting.
pub async fn reading_mirror_in(state: &Shared, mirror: &Path, kind: ReaderKind) -> Result<Reading, String> {
    reading_mirror_opt(Some(state), mirror, kind).await
}

async fn reading_mirror_opt(state: Option<&Shared>, mirror: &Path, kind: ReaderKind) -> Result<Reading, String> {
    let Some(base) = super::killed_locks::mirror_base(mirror) else {
        return Ok(Reading(None));
    };
    let (Some(id), Some(data_dir)) = (base.file_name().and_then(|n| n.to_str()), base.parent().and_then(Path::parent)) else {
        return Ok(Reading(None));
    };
    begin_reading_in(state, data_dir, id, kind).await
}

/// The folder the supervisor may read for the project at `folder`, and the right to read there. The user's own folder
/// of a local folder project is never it: what was left out of the copy is kept from every member.
pub async fn reading_folder(state: &Shared, folder: &str) -> Result<(String, Reading), String> {
    reading_folder_as(state, folder, ReaderKind::Other).await
}

/// [`reading_folder`] recording a specific [`ReaderKind`] for truthful user messages.
pub async fn reading_folder_as(state: &Shared, folder: &str, kind: ReaderKind) -> Result<(String, Reading), String> {
    let Some(project) = registered(state, folder).await? else { return Ok((folder.to_string(), Reading(None))) };
    ready(state, &project, false).await?;
    let reading = begin_reading(state, &project, kind).await?;
    // It may have been removed right before.
    match registered(state, folder).await? {
        Some(now) if now.id == project.id => Ok((copy_of(state, &now, false).await?, reading)),
        _ => Err("这个本地文件夹项目刚刚被删除或换掉了，没有读取。请重新打开它。".into()),
    }
}

/// Read-locks the registered local folder project that `run` belongs to, verifying the internal copy
/// matches `run["workspace"]` and still exists. Nothing changes or removes the copy while `Reading` is held.
pub(super) async fn reading_project(state: &Shared, run: &Value) -> Result<(LocalProject, Reading), String> {
    let folder = run["workspaceKey"].as_str().unwrap_or_default();
    let copy = run["workspace"].as_str().unwrap_or_default();
    let Some(project) = registered(state, folder).await? else {
        return Err("找不到这个本地文件夹项目的登记记录。".into());
    };
    ready(state, &project, false).await?;
    let reading = begin_reading(state, &project, ReaderKind::ConflictView).await?;
    match registered(state, folder).await? {
        Some(now)
            if now.id == project.id
                && !copy.is_empty()
                && registry::normalize(Path::new(copy)) == registry::normalize(&now.mirror_path) =>
        {
            copy_of(state, &now, false).await?;
            Ok((now, reading))
        }
        _ => Err("这个本地文件夹项目刚刚被删除或换掉了，没有读取。请重新打开它。".into()),
    }
}

async fn copy_of(state: &Shared, project: &LocalProject, mine: bool) -> Result<String, String> {
    ready(state, project, mine).await?;
    if !project.mirror_path.join(".git").is_dir() {
        return Err("程序里保存的那一份不见了，请先在项目里重新导入。".into());
    }
    Ok(project.mirror_path.to_string_lossy().into_owned())
}

/// `reading_folder` for a planning that starts now: the copy is brought up to date first unless a run
/// works on it, someone else reads or keeps it for long, or the user has to be asked; then it is used as it is.
pub async fn planning(state: &Shared, folder: &str) -> Result<Planning, String> {
    let Some(project) = registered(state, folder).await? else {
        return Ok(Planning { folder: folder.to_string(), note: None, aside: None, reading: Reading(None) });
    };
    ready(state, &project, false).await?;
    let taken = tokio::time::timeout(PLANNING_WAIT, take(state, &project, Some(NOT_STARTED))).await;
    // The row may have changed while this waited. A project deleted meanwhile must not be taken for a
    // folder nobody registered: that one is read where it is.
    let project = match registered(state, folder).await? {
        Some(now) if now.id == project.id => now,
        _ => return Err("这个本地文件夹项目刚刚被删除或换掉了，没有规划。请重新打开它。".into()),
    };
    let (copy, reading, synced) = match taken {
        Ok(Ok(mut turn)) => {
            let copy = copy_of(state, &project, true).await?;
            match try_no_readers_now(&state.data_dir, &project.id) {
                Ok(Ok(guard)) => {
                    turn.no_readers = Some(guard);
                    let hold = Hold { project: project.clone(), turn: Arc::new(turn) };
                    let synced = hold.update(state).await.map(|_| ());
                    // Hand off seamlessly while still holding `<project>.lock`: release exclusive
                    // reader lock, acquire shared `Reading`, then release `<project>.lock`.
                    let mut turn = Arc::try_unwrap(hold.turn).expect("update completed");
                    turn.no_readers = None;
                    let reading = begin_reading(state, &project, ReaderKind::Planning).await?;
                    drop(turn);
                    (copy, reading, synced)
                }
                Ok(Err(readers)) => {
                    let reading = begin_reading(state, &project, ReaderKind::Planning).await?;
                    drop(turn);
                    (copy, reading, Err(format!("{}，为免影响正在读取的内容，没有先刷新。", readers.who())))
                }
                Err(why) => {
                    let reading = begin_reading(state, &project, ReaderKind::Planning).await?;
                    drop(turn);
                    (copy, reading, Err(why))
                }
            }
        }
        Ok(Err(why)) => {
            let reading = begin_reading(state, &project, ReaderKind::Planning).await?;
            let copy = copy_of(state, &project, false).await?;
            (copy, reading, Err(why))
        }
        Err(_) => {
            let why = "这个文件夹正在导入、刷新或派工，或者程序正在整理保存的那一份。".into();
            let reading = begin_reading(state, &project, ReaderKind::Planning).await?;
            let copy = copy_of(state, &project, false).await?;
            (copy, reading, Err(why))
        }
    };
    let note = synced.err().map(|why| {
        let at = format_sync_time(project.last_sync_at);
        format!("这次规划看的是 {at} 程序里保存的那一份，在那之后你对文件夹的改动，规划时看不到。没有先更新的原因：{why}")
    });
    Ok(Planning { folder: copy, note, aside: set_aside(&project), reading })
}

/// What was put aside in the copy and no conversation was told of yet (`mirror::aside`).
fn set_aside(project: &LocalProject) -> Option<String> {
    mirror::aside::news(project.mirror_path.parent()?)
}

/// The facts to record for a plan that needs no card, with the hold of a local folder project; a Git
/// project has none. `Err` when it cannot start now.
pub async fn approve_now(state: &Shared, folder: &str) -> Result<(Option<Hold>, Map<String, Value>), String> {
    let Some(hold) = hold(state, folder).await? else { return Ok((None, approval_facts(folder).await?)) };
    let facts = hold.sync(state).await?;
    Ok((Some(hold), facts))
}

impl Hold {
    pub fn project(&self) -> &LocalProject {
        &self.project
    }

    /// For the user, once: what a sync has put aside because only the copy had it.
    pub fn set_aside(&self) -> Option<String> {
        set_aside(&self.project)
    }

    /// Whether `run` worked on this project: its folder's place may lead to another project by now.
    pub fn is_of(&self, run: &Value) -> bool {
        let copy = run["workspace"].as_str().unwrap_or_default();
        !copy.is_empty() && registry::normalize(Path::new(copy)) == registry::normalize(&self.project.mirror_path)
    }

    /// Refused while a run needs the copy where it is.
    pub async fn free(&self, state: &Shared, what: &str) -> Result<(), String> {
        match busy(state, &self.project).await? {
            None => Ok(()),
            Some(Busy::Working) => Err(format!("这个文件夹还有一轮任务没结束，请等它结束或取消后再{what}。")),
            Some(Busy::Undecided(goals)) => {
                Err(format!("这个文件夹还有一轮任务在等你决定（{}）。请先在恢复区处理完它，再{what}。", goals.join("、")))
            }
        }
    }

    /// The mirror as text: what the callers use where a Git project uses its own folder.
    pub fn git_folder(&self) -> String {
        self.project.mirror_path.to_string_lossy().into_owned()
    }

    /// Whether a stage planned on `previous`, the commit the stage before it delivered, may start:
    /// `main` is still there, or has moved on by this program's own syncs of the user's edits only.
    /// Those are known by their ids (`registry::all_syncs`), never by what a commit says about itself.
    pub async fn continues(&self, state: &Shared, previous: &str) -> Result<bool, String> {
        if !crate::orchestrator::git_run::is_full_sha(previous) {
            return Ok(false);
        }
        // The copy only shows an undo that could be recorded in it.
        if undo::took_back(state, &self.project, previous).await? {
            return Ok(false);
        }
        let (answers, copy) = (Answers::within(GIT_LIMIT), self.project.mirror_path.as_path());
        // No answer is not a "no": the plan stays as it is and can be approved again.
        let silent = |silent: NoAnswer| not_checked(&silent);
        let head = answers.head(copy).await.map_err(silent)?;
        if head == previous {
            return Ok(true);
        }
        if !answers.are_commits(copy, &[previous]).await.map_err(silent)?
            || !answers.contains(copy, &head, previous).await.map_err(silent)?
        {
            return Ok(false);
        }
        let shas = answers.between(copy, previous, &head, MAX_SYNCS + 1).await.map_err(silent)?;
        if shas.is_empty() || shas.len() > MAX_SYNCS {
            return Ok(false);
        }
        let id = self.project.id.clone();
        state.db.call(move |conn| Ok(registry::all_syncs(conn, &id, &shas)?)).await.map_err(|e| e.message)
    }

    /// Brings the mirror up to date with the user's folder (`update`) and returns the facts an
    /// approval records: those of `approval_workspace` for the mirror, and what kind of target this is.
    pub async fn sync(&self, state: &Shared) -> Result<Map<String, Value>, String> {
        let head = self.update(state).await?;
        let mut facts = approval_workspace(&self.git_folder()).await?;
        let found = facts.get("originalSha").and_then(Value::as_str);
        if found != Some(head.as_str()) {
            // Git did answer: a silent one is refused above, in its own words.
            logging::warn("LOCAL", "内部副本核对不上", json!({ "project": self.project.id, "expected": head, "found": found }));
            return Err("程序里保存的那一份核对不上，请重试；你的文件夹没有改动。".into());
        }
        facts.insert("targetKind".into(), json!(LOCAL_FOLDER));
        Ok(facts)
    }

    /// Runs every pre-copy "can a new run start on this folder?" check without copying files from
    /// the user's folder, for the skip-sync path when readers are active (invariant V).
    pub async fn check_kept(&self, state: &Shared, readers: &ReadersBusy) -> Result<(), String> {
        check_can_start(state, &self.project, StartCheck::New { readers: Some(readers) }).await
    }

    /// Brings the mirror up to date with the user's folder; its commit. Refused while a run of this
    /// project still works or waits for the user's decision, because its merge needs `main` unmoved.
    async fn update(&self, state: &Shared) -> Result<String, String> {
        check_can_start(state, &self.project, StartCheck::New { readers: None }).await?;
        let cancel = Arc::new(AtomicBool::new(false));
        tokio::spawn(cancel_on_shutdown(state.clone(), Arc::downgrade(&cancel)));
        let (st, project, turn) = (state.clone(), self.project.clone(), self.turn.clone());
        let runtime = tokio::runtime::Handle::current();
        // Scanning and copying block, and must end in order even when the caller goes away: the
        // task keeps the lock (`turn`) until the mirror is at a commit again.
        let synced = tokio::task::spawn_blocking(move || {
            let _turn = turn;
            runtime.block_on(bring_up_to_date(&st, &project, &cancel))
        });
        synced.await.map_err(|e| format!("更新程序里保存的那一份时中断了: {e}"))?
    }
}

async fn cancel_on_shutdown(state: Shared, cancel: Weak<AtomicBool>) {
    while let Some(cancel) = cancel.upgrade() {
        if state.orchestrator.shutting_down() {
            cancel.store(true, Ordering::Relaxed);
            return;
        }
        drop(cancel);
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

/// Why `main` of a project's copy must stay where it is.
enum Busy {
    /// A run has not reported its result yet, here or in another process.
    Working,
    /// Nothing runs, but these runs (their goals) wait for the user: to be merged, or to go on.
    Undecided(Vec<String>),
}

/// Only for the holder of the project's lock: a run starts under it.
async fn busy(state: &Shared, project: &LocalProject) -> Result<Option<Busy>, String> {
    if working(state, project).await? {
        return Ok(Some(Busy::Working));
    }
    let goals = undecided(state, project).await?;
    Ok((!goals.is_empty()).then_some(Busy::Undecided(goals)))
}

/// The goals of the runs on this copy that the user can still merge or continue. Only from where the
/// copy is now: were it brought up to date, their results could never reach the folder. The user ends
/// such a wait in the recovery list; a run whose approval no longer holds can only be looked at and
/// keeps nothing.
pub async fn undecided(state: &Shared, project: &LocalProject) -> Result<Vec<String>, String> {
    undecided_in(&state.db, project).await
}

pub(super) async fn undecided_in(db: &Db, project: &LocalProject) -> Result<Vec<String>, String> {
    let mirror = registry::normalize(&project.mirror_path);
    db.call(move |conn| {
        let mut goals = Vec::new();
        for run in repo::list_managed_runs(conn, None)? {
            let here = || run["workspace"].as_str().is_some_and(|w| registry::normalize(Path::new(w)) == mirror);
            if run["targetKind"] == LOCAL_FOLDER && recovery::undecided(&run) && here() && recovery::assert_approved(conn, &run).is_ok() {
                let goal = run["goal"].as_str().unwrap_or_default().trim();
                goals.push(crate::orchestrator::text::js_head(if goal.is_empty() { "任务批次" } else { goal }, 40).to_string());
            }
        }
        Ok(goals)
    })
    .await
    .map_err(|e| e.message)
}

/// Whether a run of any session on this folder has not reported its result yet, here or in another
/// process.
async fn working(state: &Shared, project: &LocalProject) -> Result<bool, String> {
    let runs = state.orchestrator.registry().all();
    let own: HashSet<String> = runs.iter().map(|(_, ctl)| lock::run_file(&project.id, &ctl.run_id)).collect();
    let (data_dir, id) = (state.data_dir.clone(), project.id.clone());
    let elsewhere = tokio::task::spawn_blocking(move || lock::others_work(&data_dir, &id, &own)).await.map_err(|e| e.to_string())?;
    if elsewhere.map_err(|e| no_lock(&e))? {
        return Ok(true);
    }
    let sessions: HashSet<String> =
        runs.into_iter().filter(|(_, ctl)| !ctl.feedback.load(Ordering::SeqCst)).map(|(_, ctl)| ctl.session_id.clone()).collect();
    if sessions.is_empty() {
        return Ok(false);
    }
    let root = project.root_path.clone();
    state
        .db
        .call(move |conn| {
            for id in &sessions {
                let session = repo::get_session(conn, id)?.unwrap_or(Value::Null);
                if session["workspacePath"].as_str().is_some_and(|p| registry::normalize(Path::new(p)) == root) {
                    return Ok(true);
                }
            }
            Ok(false)
        })
        .await
        .map_err(|e| e.message)
}

async fn bring_up_to_date(state: &Shared, project: &LocalProject, cancel: &AtomicBool) -> Result<String, String> {
    // `operate` would import a copy that is gone; a run needs the history of the one it was planned on.
    if !project.mirror_path.join(".git").is_dir() {
        return Err(told(&MirrorError::NotImported));
    }
    let outcome = jobs::operate(state, project, cancel, None, &Native, &mut |_, _, _| {}).await.map_err(|e| told(&e))?;
    let (id, head, committed) = (project.id.clone(), outcome.head.clone(), outcome.committed);
    state
        .db
        .call(move |conn| {
            let tx = conn.transaction()?;
            registry::record_outcome(&tx, &id, &head, committed, crate::util::now_ms()).map_err(|e| ApiError::internal(e.to_string()))?;
            Ok(tx.commit()?)
        })
        .await
        .map_err(|e| e.message)?;
    Ok(outcome.head)
}

fn told(error: &MirrorError) -> String {
    match error {
        MirrorError::NeedsApproval(r) => {
            format!("你的文件夹现在有 {} 个文件，超出了你同意过的大小，需要你先在项目里刷新并重新确认。", r.total_files)
        }
        MirrorError::HalfWritten(why) | MirrorError::OnlyHere(why) => why.clone(),
        MirrorError::Blocked(why) => format!("更新程序里保存的那一份没有成功：{why}你的文件夹没有改动。"),
        MirrorError::Refused(_) => "你的文件夹现在太大，不能派工；请先把不需要的大文件夹加入忽略。".into(),
        e => format!("更新程序里保存的那一份没有成功：{e}。你的文件夹没有改动，请重试。"),
    }
}

#[cfg(test)]
#[path = "read_guard_tests.rs"]
mod read_guard_tests;

#[cfg(test)]
#[path = "read_guard_paths_tests.rs"]
mod read_guard_paths_tests;

#[cfg(test)]
#[path = "lkr1m_tests.rs"]
mod lkr1m_tests;
