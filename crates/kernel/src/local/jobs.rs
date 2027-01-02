//! Imports and refreshes of local folder projects: at most one operation per project at a time, the
//! live progress, and the question a large folder raises. A question belongs to one project and one
//! scan; answering it takes it out of the table, and the [`Grant`] made from the answer is used up
//! by the one import it starts; the size the user agreed to is kept (`registry::size_consent`), so
//! only a folder that grew past it asks again. This module cannot say yes itself: the answer is
//! built only by `routes::answer`.
//!
//! The table is memory only. After a restart nothing runs and no question is open; a project whose
//! first import did not end is shown as interrupted (`view::project`).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::files;
use super::mirror::{self, Area, MirrorError, Outcome, Phase, Source};
use super::registry::{self, LocalProject, Status};
use super::rules::Rules;
use super::scan::{self, ScanError, ScanOptions, ScanReport, Thresholds, UserApproval};
use super::settle;
use super::view::{self, Problem, Snapshot};
use super::work;
use crate::error::{ApiError, ApiResult};
use crate::server::Shared;
use crate::{logging, util};

/// Progress events of one operation are at least this far apart; a new phase is told at once.
const PROGRESS_EVERY: Duration = Duration::from_secs(1);
/// `<data>/worktrees/<session>/<thread>` is this much longer than the data folder at most.
const WORKTREE_UNITS: usize = "/worktrees/".len() + 36 + 1 + 36;
/// Lowers (never raises) the file counts of the size tiers, as `<direct>,<confirm>`; for tests of
/// the finished program.
const TEST_LIMITS_ENV: &str = "AGENTHUB_LOCAL_TEST_FILE_LIMITS";

/// A running operation as the project shows it.
#[derive(Debug, Clone)]
pub struct Running {
    /// `SCANNING` | `COPYING` | `RECORDING` | `DELETING`
    pub status: &'static str,
    pub files: u64,
    pub bytes: u64,
    /// Known once the scan is done.
    pub total_files: Option<u64>,
    pub total_bytes: Option<u64>,
    pub started_at: i64,
}

/// The open question as the project shows it.
#[derive(Debug, Clone)]
pub struct AskView {
    pub id: String,
    pub files: u64,
    pub bytes: u64,
}

/// What `view::project` lays over the stored row.
#[derive(Debug, Clone, Default)]
pub struct Live {
    pub running: Option<Running>,
    pub ask: Option<AskView>,
    pub problem: Option<Problem>,
}

/// "This folder is large, import anyway?" for one scan of one project.
#[derive(Debug)]
pub struct Ask {
    id: String,
    project_id: String,
    root: PathBuf,
    report: ScanReport,
}

impl Ask {
    pub fn report(&self) -> &ScanReport {
        &self.report
    }
}

/// The user's yes to one [`Ask`]. Not `Clone`; starting the import uses it up.
#[derive(Debug)]
pub struct Grant {
    project_id: String,
    root: PathBuf,
    approval: UserApproval,
}

impl Grant {
    pub fn new(ask: Ask, approval: UserApproval) -> Grant {
        Grant { project_id: ask.project_id, root: ask.root, approval }
    }

    /// The approval, only for the project and folder it was given for.
    fn redeem(self, project: &LocalProject) -> Option<UserApproval> {
        (self.project_id == project.id && self.root == project.root_path).then_some(self.approval)
    }
}

#[derive(Default)]
struct Slot {
    running: Option<(Running, Arc<AtomicBool>)>,
    ask: Option<Ask>,
    problem: Option<Problem>,
    report: Option<Value>,
}

/// Keyed by project id (random, so unique across data folders).
static TABLE: LazyLock<Mutex<HashMap<String, Slot>>> = LazyLock::new(Mutex::default);

fn table() -> MutexGuard<'static, HashMap<String, Slot>> {
    TABLE.lock().unwrap_or_else(|p| p.into_inner())
}

/// The right to work on a project; given back when dropped, whatever happened.
#[derive(Debug)]
pub struct Turn {
    id: String,
    cancel: Arc<AtomicBool>,
    /// A deletion: runs that wait for the user do not keep it out (`work::claim`), its route asks.
    deleting: bool,
    /// The question and the problem it took off the table, for `refuse`.
    before: Option<(Option<Ask>, Option<Problem>)>,
    /// The project's own lock, shared with everything the orchestrator does (`work::claim`).
    held: Option<work::Turn>,
}

impl Turn {
    pub(super) fn project_id(&self) -> &str {
        &self.id
    }

    /// Takes the project's lock too; on failure gives the turn back so the caller can record why
    /// before releasing it.
    pub async fn try_claim(
        mut self,
        state: &Shared,
        project: &LocalProject,
        ask: Option<Ask>,
    ) -> Result<(Turn, Option<Ask>), (Turn, ApiError)> {
        match work::claim(state, project, self.deleting).await {
            Ok(held) => {
                self.held = Some(held);
                self.before = None;
                Ok((self, ask))
            }
            Err(error) => {
                let (open, problem) = self.before.take().unwrap_or_default();
                if let Some(slot) = table().get_mut(&self.id) {
                    slot.ask = ask.or(open);
                    slot.problem = problem;
                }
                Err((self, error))
            }
        }
    }

    /// Takes the project's lock too, or, when a run or a dispatch has the project, ends this turn as
    /// if it had never begun; `ask` is the question `take_ask` took for it.
    pub async fn claim(self, state: &Shared, project: &LocalProject, ask: Option<Ask>) -> ApiResult<(Turn, Option<Ask>)> {
        self.try_claim(state, project, ask).await.map_err(|(turn, error)| {
            drop(turn);
            error
        })
    }

    /// Ends a turn that did nothing: an open question and the last problem stay as they were.
    pub fn refuse(mut self, ask: Option<Ask>) {
        let (open, problem) = self.before.take().unwrap_or_default();
        if let Some(slot) = table().get_mut(&self.id) {
            slot.ask = ask.or(open);
            slot.problem = problem;
        }
    }

    /// Ends a turn that could not start, keeping `problem` live for readers until the next operation.
    pub fn fail(self, problem: Problem) {
        if let Some(slot) = table().get_mut(&self.id) {
            slot.problem = Some(problem);
        }
        drop(self);
    }
}

impl Drop for Turn {
    fn drop(&mut self) {
        // The lock first: whoever sees the project idle can take it at once.
        self.held = None;
        if let Some(slot) = table().get_mut(&self.id) {
            slot.running = None;
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum NoTurn {
    Busy,
    /// No such question is open for this project: answered already, replaced by a newer scan, asked
    /// of another project, or the kernel was restarted.
    NoSuchAsk,
}

fn occupy(slot: &mut Slot, id: &str, status: &'static str) -> Turn {
    let cancel = Arc::new(AtomicBool::new(false));
    let running = Running { status, files: 0, bytes: 0, total_files: None, total_bytes: None, started_at: util::now_ms() };
    slot.running = Some((running, cancel.clone()));
    let before = Some((slot.ask.take(), slot.problem.take()));
    Turn { id: id.to_string(), cancel, deleting: status == "DELETING", before, held: None }
}

/// Takes the project for one operation. An open question is dropped: it was about an older scan.
pub fn begin(id: &str, status: &'static str) -> Result<Turn, NoTurn> {
    let mut table = table();
    let slot = table.entry(id.to_string()).or_default();
    if slot.running.is_some() { Err(NoTurn::Busy) } else { Ok(occupy(slot, id, status)) }
}

/// Takes the open question `ask_id` of project `id` out of the table, together with the turn to
/// act on it. A wrong id leaves the question open.
pub fn take_ask(id: &str, ask_id: &str) -> Result<(Ask, Turn), NoTurn> {
    let mut table = table();
    let slot = table.get_mut(id).ok_or(NoTurn::NoSuchAsk)?;
    if slot.running.is_some() {
        return Err(NoTurn::Busy);
    }
    let ask = slot.ask.take_if(|a| a.id == ask_id && a.project_id == id).ok_or(NoTurn::NoSuchAsk)?;
    Ok((ask, occupy(slot, id, "SCANNING")))
}

/// Asks the running operation to stop, or drops the open question. The stop takes effect between
/// two files; once the copy is being recorded the operation goes through.
pub fn cancel(id: &str) {
    if let Some(slot) = table().get_mut(id) {
        if let Some((_, cancel)) = &slot.running {
            cancel.store(true, Ordering::Relaxed);
        } else if slot.ask.take().is_some() {
            slot.problem = Some(cancelled());
        }
    }
}

/// The user changed what an import takes: a question about the old scan no longer counts.
pub fn rules_changed(id: &str) {
    if let Some(slot) = table().get_mut(id)
        && slot.ask.take().is_some()
    {
        slot.problem = Some(Problem::new("LOCAL_PROJECT_CHANGED", "设置改过了，请重新导入"));
    }
}

pub fn forget(id: &str) {
    table().remove(id);
}

pub fn live(id: &str) -> Live {
    let table = table();
    let Some(slot) = table.get(id) else { return Live::default() };
    Live {
        running: slot.running.as_ref().map(|(r, _)| r.clone()),
        ask: slot.ask.as_ref().map(|a| AskView { id: a.id.clone(), files: a.report.total_files, bytes: a.report.total_bytes }),
        problem: slot.problem.clone(),
    }
}

/// The report of the last scan; after a restart the one kept next to the copy.
pub fn report(data_dir: &Path, id: &str) -> Option<Value> {
    let known = table().get(id).and_then(|s| s.report.clone());
    known.or_else(|| files::read_report(data_dir, id))
}

/// Tells every client, and returns what it told.
pub fn announce(state: &Shared, snapshot: &Snapshot) -> Value {
    let project = view::project(snapshot);
    state.hub.broadcast(&json!({ "type": "LOCAL_PROJECT_UPDATED", "id": snapshot.row().id, "project": project }));
    project
}

fn cancelled() -> Problem {
    Problem::new("LOCAL_PROJECT_CANCELLED", "已取消")
}

fn thresholds(root: &Path) -> Thresholds {
    #[cfg(test)]
    if let Some(limits) = super::routes::tests::limits_for(root) {
        return limits;
    }
    let _ = root;
    lowered(Thresholds::V1, std::env::var(TEST_LIMITS_ENV).ok().as_deref())
}

/// `limits` with the file counts of `text` where they are lower. The byte limits stay.
pub fn lowered(limits: Thresholds, text: Option<&str>) -> Thresholds {
    let Some((direct, confirm)) = text.and_then(|t| t.split_once(',')) else { return limits };
    let (Ok(direct), Ok(confirm)) = (direct.trim().parse::<u64>(), confirm.trim().parse::<u64>()) else { return limits };
    Thresholds { direct_files: limits.direct_files.min(direct), confirm_files: limits.confirm_files.min(confirm), ..limits }
}

/// Starts the import (no copy yet) or refresh in the background and announces the project. `grant`
/// is the user's answer when this is the import they said yes to. Returns the project as announced: how
/// it was when the operation began, however far that is by now.
pub fn start(state: &Shared, snapshot: Snapshot, turn: Turn, grant: Option<Grant>) -> Value {
    let begun = announce(state, &snapshot);
    let project = snapshot.into_row();
    #[cfg(test)]
    let at_once = super::routes::tests::done_at_once(&project.root_path);
    let state = state.clone();
    let runtime = tokio::runtime::Handle::current();
    // Copying blocks, so the whole operation has a blocking thread of its own.
    let work = tokio::task::spawn_blocking(move || runtime.block_on(run(&state, project, turn, grant, &scan::Native)));
    #[cfg(test)]
    if at_once {
        tokio::task::block_in_place(|| tokio::runtime::Handle::current().block_on(work)).unwrap();
        return begun;
    }
    drop(work);
    begun
}

/// One operation from scan to stored result.
pub async fn run(state: &Shared, project: LocalProject, turn: Turn, grant: Option<Grant>, source: &dyn Source) {
    let approval = grant.and_then(|g| g.redeem(&project));
    let mut last: Option<(Phase, Instant)> = None;
    let mut progress = |phase: Phase, files: u64, bytes: u64| {
        note(&project.id, phase, files, bytes);
        if last.is_none_or(|(p, at)| p != phase || at.elapsed() >= PROGRESS_EVERY) {
            last = Some((phase, Instant::now()));
            if let Some(snapshot) = Snapshot::while_running(&project, &turn) {
                announce(state, &snapshot);
            }
        }
    };
    let result = operate(state, &project, &turn.cancel, approval, source, &mut progress).await;
    let had_copy = project.last_sync_sha.is_some();
    let mut report = None;
    let mut ask = None;
    let mut problem = None;
    let mut synced = None;
    match result {
        Ok(outcome) => {
            report = Some(view::report(&outcome.report, Some(&outcome)));
            synced = Some((outcome.head, outcome.committed));
        }
        Err(MirrorError::NeedsApproval(scan)) => {
            report = Some(view::report(&scan, None));
            ask = Some(Ask {
                id: util::base64url(&util::random_bytes::<16>()),
                project_id: project.id.clone(),
                root: project.root_path.clone(),
                report: *scan,
            });
        }
        Err(MirrorError::Refused(scan)) => {
            report = Some(view::report(&scan, None));
            problem = Some(Problem::new("LOCAL_PROJECT_TOO_LARGE", "这个文件夹太大，不能导入。把占地方的文件夹加进忽略后再试"));
        }
        Err(error) => problem = Some(explain(&project.id, error)),
    }
    if let (Some(report), true) = (&report, synced.is_some())
        && let Err(e) = files::write_report(&state.data_dir, &project.id, &project.root_path, report)
    {
        logging::warn("LOCAL", "保存导入报告失败", json!({ "project": project.id, "error": e.to_string() }));
    }
    let id = project.id.clone();
    let stored = problem.clone();
    let saved = state
        .db
        .call(move |conn| {
            if let Some((head, committed)) = synced {
                let tx = conn.transaction()?;
                registry::record_outcome(&tx, &id, &head, committed, util::now_ms()).map_err(|e| ApiError::internal(e.to_string()))?;
                registry::set_status(&tx, &id, Status::Ready, "")?;
                tx.commit()?;
            } else if let (Some(problem), false) = (stored, had_copy) {
                // With a copy the project stays ready at its last content; the problem is live only.
                let status = if problem.code == "LOCAL_PROJECT_TOO_LARGE" { Status::TooLarge } else { Status::Failed };
                registry::set_status(conn, &id, status, &problem.stored())?;
            }
            Ok(registry::get(conn, &id)?)
        })
        .await;
    if let Err(ref e) = saved {
        logging::error("LOCAL", "记录导入结果失败", json!({ "project": project.id, "error": e.message }));
        if problem.is_none() {
            problem = Some(Problem::new("LOCAL_PROJECT_COPY_FAILED", "程序里保存的那一份已经更新，但结果没有保存下来，请再刷新一次"));
        }
    }
    if let Some(slot) = table().get_mut(&project.id) {
        // `turn` alone ends the operation: clearing `running` here too would let a next one start and
        // then lose its own mark to this turn's drop.
        slot.ask = ask;
        slot.problem = problem;
        slot.report = report.or_else(|| slot.report.take());
    }
    drop(turn);
    let id = project.id.clone();
    match state.db.call(move |conn| Ok(Snapshot::get(conn, &id)?)).await {
        Ok(Some(snapshot)) => drop(announce(state, &snapshot)),
        Ok(None) => {}
        Err(e) => {
            logging::error("LOCAL", "读取导入结果快照失败", json!({ "project": project.id, "error": e.message }));
            if let Some(row) = fallback_row(saved, project) {
                let snapshot = Snapshot::after_unreadable_finish(row);
                announce(state, &snapshot);
            }
        }
    }
}

/// Picks which row to broadcast when the post-`drop(turn)` `Snapshot::get` fails.
///
/// - `Ok(Some(row))`: save succeeded and returned the written row (already at its settled status).
/// - `Ok(None)`: save succeeded and found the project row gone, so nothing should be broadcast.
/// - `Err(_)`: save failed too, so `jobs::live` carries the recorded `problem` and the starting
///   row is truthful.
fn fallback_row<E>(saved: Result<Option<LocalProject>, E>, started: LocalProject) -> Option<LocalProject> {
    match saved {
        Ok(row) => row,
        Err(_) => Some(started),
    }
}

fn scan_options<'a>(data_dir: &Path, project: &LocalProject, rules: &'a Rules, user_rules: &'a [String]) -> ScanOptions<'a> {
    ScanOptions {
        thresholds: thresholds(&project.root_path),
        single_file_bytes: rules.single_file_bytes,
        disabled_rules: &rules.disabled,
        user_rules,
        path_prefix_units: data_dir.to_string_lossy().encode_utf16().count() + WORKTREE_UNITS,
        stop_after_files: scan::WALK_STOP_FILES,
    }
}

/// The user's files that are not what the copy has now. Only reads (`publish`, before a write-back).
pub async fn drifted(data_dir: &Path, project: &LocalProject, cancel: &AtomicBool) -> Result<Vec<String>, MirrorError> {
    let base = files::base(data_dir, &project.id).ok_or_else(|| MirrorError::Io("not a project id".into()))?;
    let area = Area::new(&base, &project.root_path)?;
    let rules = Rules::of(project);
    let user_rules = rules.scan_rules();
    mirror::out::drifted(&area, &scan_options(data_dir, project, &rules, &user_rules), &super::scan::Native, cancel).await
}

/// Brings the copy up to date with the user's folder by the project's own rules, or imports it when
/// there is no copy yet, once nothing in the folder is half written any more; for the routes and, on an existing copy, for `work::Hold::sync`. A large
/// folder goes in with `approval`, or with the size the user agreed to earlier for this folder.
pub async fn operate(
    state: &Shared,
    project: &LocalProject,
    cancel: &AtomicBool,
    approval: Option<UserApproval>,
    source: &dyn Source,
    progress: &mut dyn FnMut(Phase, u64, u64),
) -> Result<Outcome, MirrorError> {
    let base = files::base(&state.data_dir, &project.id).ok_or_else(|| MirrorError::Io("not a project id".into()))?;
    if !registry::in_place(&project.root_path) {
        return Err(MirrorError::Scan(ScanError::NotADirectory));
    }
    super::purge::recover::recover_if_unfinished(&state.data_dir, &state.db, project).await.map_err(MirrorError::HalfWritten)?;
    settle::before_sync(state, project).await.map_err(MirrorError::HalfWritten)?;
    let approval = match approval {
        Some(given) => Some(given),
        None => agreed_size(state, project).await?,
    };
    let area = Area::new(&base, &project.root_path)?;
    let rules = Rules::of(project);
    let user_rules = rules.scan_rules();
    let options = scan_options(&state.data_dir, project, &rules, &user_rules);
    if area.mirror().join(".git").is_dir() {
        mirror::sync(&area, &options, source, approval.as_ref(), cancel, progress).await
    } else {
        mirror::import(&area, &options, source, approval.as_ref(), cancel, progress).await
    }
}

async fn agreed_size(state: &Shared, project: &LocalProject) -> Result<Option<UserApproval>, MirrorError> {
    let row = project.clone();
    state.db.call(move |conn| Ok(registry::size_consent(conn, &row)?)).await.map_err(|e| MirrorError::Io(e.message))
}

/// Whether [`operate`] would refuse the user's folder or the copy as they are now, before it copies anything
/// (`mirror::may_sync`). Only reads.
pub async fn may_operate(state: &Shared, project: &LocalProject, cancel: &AtomicBool) -> Result<(), MirrorError> {
    let base = files::base(&state.data_dir, &project.id).ok_or_else(|| MirrorError::Io("not a project id".into()))?;
    let approval = agreed_size(state, project).await?;
    let area = Area::new(&base, &project.root_path)?;
    let rules = Rules::of(project);
    let user_rules = rules.scan_rules();
    let options = scan_options(&state.data_dir, project, &rules, &user_rules);
    mirror::may_sync(&area, &options, &scan::Native, approval.as_ref(), cancel)
}

fn note(id: &str, phase: Phase, files: u64, bytes: u64) {
    if let Some((running, _)) = table().get_mut(id).and_then(|s| s.running.as_mut()) {
        if phase != Phase::Scanning && running.total_files.is_none() {
            // The last scan report is the total of what follows.
            (running.total_files, running.total_bytes) = (Some(running.files), Some(running.bytes));
        }
        running.status = match phase {
            Phase::Scanning => "SCANNING",
            Phase::Copying => "COPYING",
            Phase::Recording => "RECORDING",
        };
        (running.files, running.bytes) = (files, bytes);
    }
}

/// What the user is told; the raw reason of an internal failure goes to the log only.
fn explain(id: &str, error: MirrorError) -> Problem {
    let internal = |error: &MirrorError| {
        logging::error("LOCAL", "内部副本没有建好", json!({ "project": id, "error": error.to_string() }));
        Problem::new(
            "LOCAL_PROJECT_COPY_FAILED",
            "程序里保存的那一份没有更新成功，你的文件夹没有动过。请重试；反复失败就删除这个项目后重新导入",
        )
    };
    match &error {
        MirrorError::Cancelled | MirrorError::Scan(ScanError::Cancelled) => cancelled(),
        MirrorError::HalfWritten(why) | MirrorError::OnlyHere(why) => Problem::new("LOCAL_PROJECT_IN_USE", why.clone()),
        // Trying again is the way on: the copy is not known to be damaged, so nobody is told to delete it.
        MirrorError::GitSilent { silent, .. } => {
            logging::warn("LOCAL", "git 没有给出结果，内部副本没有更新", json!({ "project": id, "error": error.to_string() }));
            let message = format!("{silent}，程序里保存的那一份这次没有更新成功，你的文件夹没有动过。请稍后再试一次");
            Problem::new("GIT_NOT_RESPONDING", message)
        }
        MirrorError::DiskFull => Problem::new("LOCAL_PROJECT_DISK_FULL", "磁盘空间不够，这次导入已撤销，你的文件夹没有动过"),
        MirrorError::Scan(ScanError::GitRepository { .. }) => Problem::new("LOCAL_FOLDER_IS_GIT", error.to_string()),
        MirrorError::Scan(ScanError::NotADirectory | ScanError::NotAbsolute) => {
            Problem::new("LOCAL_FOLDER_MISSING", "文件夹找不到了：可能被移动、改名或删除，也可能是它所在的磁盘没接上")
        }
        MirrorError::Scan(ScanError::RootUnreadable(_)) => Problem::new("LOCAL_FOLDER_UNREADABLE", "读不了这个文件夹，请检查权限"),
        MirrorError::Scan(_) => Problem::new("LOCAL_PROJECT_RULES_INVALID", error.to_string()),
        MirrorError::Linked(_) => Problem {
            message: "程序里保存的那一份中，有文件夹被换成了指向别处的链接，为免改到别的地方，这次没有更新。请删除这个项目后重新导入"
                .into(),
            ..internal(&error)
        },
        MirrorError::Blocked(why) => Problem {
            message: format!("程序里保存的那一份没有更新成功，你的文件夹没有动过。{why}"),
            ..internal(&error)
        },
        _ => internal(&error),
    }
}

pub fn busy() -> ApiError {
    ApiError::conflict("这个文件夹正在导入或刷新，等它做完或先取消", Some("LOCAL_PROJECT_BUSY"))
}

/// A dispatch, a planning or a run has the project; nothing was done.
pub fn in_use() -> ApiError {
    ApiError::conflict(
        "这个文件夹正在派工或规划，或者还有一轮任务没结束，或者程序正在整理保存的那一份。请等它结束或取消后再试，你的文件夹没有动过",
        Some("LOCAL_PROJECT_IN_USE"),
    )
}

/// Someone is actively reading the internal copy (planning, compacting, indexing, or another process).
pub fn reading_in_use(readers: &work::ReadersBusy, deleting: bool) -> ApiError {
    let action = if deleting { "移除" } else { "刷新或导入" };
    ApiError::conflict(format!("{}，现在不能{}。请等它结束后再试，你的文件夹没有动过", readers.who(), action), Some("LOCAL_PROJECT_IN_USE"))
}

/// A run waits for the user's decision (`work::undecided`): a refresh would make it impossible to merge.
pub fn undecided(goals: &[String]) -> ApiError {
    ApiError::conflict(
        format!(
            "这个文件夹还有一轮任务在等你决定（{}）：成果还没写回，或者中断后还没继续。请先在恢复区写回、继续或结束它，这次刷新没有动你的文件夹",
            goals.join("、")
        ),
        Some("LOCAL_PROJECT_IN_USE"),
    )
}

/// [`begin`] for the routes.
pub fn turn(id: &str, status: &'static str) -> ApiResult<Turn> {
    begin(id, status).map_err(|_| busy())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_row(id: &str, status: Status, last_sync_sha: Option<&str>) -> LocalProject {
        LocalProject {
            id: id.to_string(),
            root_path: PathBuf::from("/sample/folder"),
            root_identity: None,
            mirror_path: PathBuf::from("/sample/data/local").join(id).join("mirror"),
            consent_at: 1,
            consent_text_hash: "0".repeat(64),
            ignore_user: vec![],
            limits: json!({}),
            last_sync_sha: last_sync_sha.map(str::to_string),
            last_sync_at: last_sync_sha.map(|_| 2),
            status,
            status_detail: String::new(),
            created_at: 1,
            updated_at: 2,
        }
    }

    #[test]
    fn fallback_row_uses_saved_row_when_save_returned_it() {
        let started = sample_row("jobs-fallback-saved", Status::Scanning, None);
        let saved = sample_row("jobs-fallback-saved", Status::Ready, Some(&"a".repeat(40)));
        let picked = fallback_row::<()>(Ok(Some(saved.clone())), started);
        assert_eq!(picked, Some(saved));
    }

    #[test]
    fn fallback_row_skips_broadcast_when_saved_row_is_gone() {
        let started = sample_row("jobs-fallback-gone", Status::Scanning, None);
        let picked = fallback_row::<()>(Ok(None), started);
        assert_eq!(picked, None);
    }

    #[test]
    fn fallback_row_uses_starting_row_when_save_failed() {
        let started = sample_row("jobs-fallback-err", Status::Scanning, None);
        let picked = fallback_row(Err("db closed"), started.clone());
        assert_eq!(picked, Some(started));
    }
}
