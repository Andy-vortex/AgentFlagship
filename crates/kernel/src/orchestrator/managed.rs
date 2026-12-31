//! Managed runs in memory: the run state, the registry of runs, threads and slots, and the
//! snapshot every step persists (`persistManagedRun`, `endUnstarted` of ops-scheduling.ts,
//! `ExecutionSlots` of task-graph.ts).
//!
//! One run is one `Arc<tokio::sync::Mutex<Run>>`; scheduling, the end of a worker and the batch
//! review take that lock in turn. Cancellation goes through the run's `watch` channel, which needs
//! no lock, so a stop is never held up by a review in progress.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU64};
use std::sync::{Arc, Mutex as StdMutex};

use serde_json::{Map, Value, json};
use tokio::sync::{Mutex, watch};

use super::complexity::Level;
use super::git_run::RunIntegration;
use super::stopping::{self, Epochs, Stops};
use super::take_back::{CARD_BEFORE, launched};
use super::{carry_on, runs, worker};
use crate::error::ApiError;
use crate::logging;
use crate::server::Shared;
use crate::worktree::{Answers, Ended, NoAnswer, NoStart, Place, can_look};

/// `MAX_DELIVERY_ATTEMPTS`.
pub const MAX_ATTEMPTS: i64 = 6;

/// `attemptLimit`.
pub fn attempt_limit(saved: Option<i64>) -> i64 {
    saved.filter(|s| *s > 0).map_or(MAX_ATTEMPTS, |s| s.min(MAX_ATTEMPTS))
}

/// `supportsWorkspaceRole`.
pub fn supports_workspace_role(id: &str) -> bool {
    ["claude", "codex", "opencode", "aider", "antigravity", "grok", "cursor", "codebuddy", "gemini", "qwen", "kimi", "copilot"]
        .contains(&id)
}

const BUILTIN_CLIS: &[&str] = &[
    "claude",
    "codex",
    "opencode",
    "aider",
    "antigravity",
    "grok",
    "cursor",
    "codebuddy",
    "gemini",
    "qwen",
    "kimi",
    "copilot",
    "goose",
    "crush",
    "amp",
    "iflow",
];

pub(crate) fn needs_workspace(task: &Value) -> bool {
    ["verify", "implement", "docs"].contains(&task["role"].as_str().unwrap_or_default())
        || task["writeScope"].as_array().is_some_and(|w| !w.is_empty())
        || task["targetFiles"].as_array().is_some_and(|w| !w.is_empty())
}

/// `roleMatches`.
pub fn role_matches(task: &Value, id: &str) -> bool {
    !needs_workspace(task) || !BUILTIN_CLIS.contains(&id) || supports_workspace_role(id)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskState {
    Pending,
    Running,
    Done,
    Failed,
}

/// `RunBatchState` and `ManagedRun` together.
pub struct Run {
    pub run_id: String,
    pub session_id: String,
    pub user_goal: String,
    pub thread_ids: Vec<String>,
    pub feedback_emitted: bool,
    pub workspace: String,
    pub workspace_key: String,
    pub policy: Value,
    pub supervisor_id: String,
    pub tasks: Vec<Value>,
    /// Task id → thread id, in task order.
    pub threads: Vec<(String, String)>,
    pub states: HashMap<String, TaskState>,
    pub commits: HashMap<String, String>,
    pub locks: Map<String, Value>,
    pub levels: HashMap<String, Level>,
    pub cancelled: bool,
    pub finalizing: bool,
    /// `run.evidence`: attempts, calls, review facts; spread into every snapshot.
    pub evidence: Map<String, Value>,
    pub integration: Option<Arc<RunIntegration>>,
    pub allow_auto_publish: bool,
    pub abort: watch::Receiver<bool>,
    /// The candidate commit as last read (`sourceRef`), kept in step by the integration steps.
    pub candidate_sha: String,
    /// `managed.disablePrerequisites`: no prerequisite skills in the workers' prompts.
    pub disable_prerequisites: bool,
    /// Whether it was stopped or has landed, and the tasks the user ended; shared with its `RunCtl`.
    pub stops: Arc<Stops>,
    /// Why nothing was begun of a run that keeps no card: no candidate could be made.
    pub not_begun: Option<String>,
    /// Task id and why it was not started, while no member has been: what the card tells ([`Run::why_unstarted`]).
    pub unstarted: Vec<(String, String)>,
}

impl Run {
    /// Whether its approval is not used up: it came from a card, and no member has been started (`take_back`). A user
    /// who ended one of its tasks has decided about the run: it did not fail to begin.
    pub fn may_go_back(&self) -> bool {
        self.stops.ended_tasks().is_empty()
            && self.evidence.get(CARD_BEFORE).is_some_and(Value::is_object)
            && !launched(self.evidence.get("attempts").unwrap_or(&Value::Null))
    }

    /// Notes why `task` was not started, as long as nobody was for the click that this works on. The last word on a task
    /// counts, as for one that was tried again.
    pub fn note_unstarted(&mut self, task: &str, why: &str) {
        if self.may_go_back() || carry_on::unbegun(self) {
            self.unstarted.retain(|(id, _)| id != task);
            self.unstarted.push((task.into(), why.into()));
        }
    }

    /// Why no member was started. A task that only waited for one of these is no reason. When several that did not wait
    /// for each other could not be started, each is told once, in the order of the plan; what they have in common alone.
    pub fn why_unstarted(&self) -> Option<String> {
        let why = |task: &str| self.unstarted.iter().find(|(id, _)| id == task).map(|(_, why)| why.trim_end_matches('。'));
        let id = |task: &Value| task["id"].as_str().unwrap_or_default().to_string();
        let waited =
            |task: &Value| task["dependsOn"].as_array().into_iter().flatten().filter_map(Value::as_str).any(|dep| why(dep).is_some());
        let first: Vec<(&Value, &str)> = self.tasks.iter().filter(|t| !waited(t)).filter_map(|t| Some((t, why(&id(t))?))).collect();
        let (_, one) = first.first()?;
        if first.iter().all(|(_, why)| why == one) {
            return Some(one.to_string());
        }
        let told: Vec<String> = first.iter().map(|(t, why)| format!("“{}”：{why}", t["title"].as_str().unwrap_or_default())).collect();
        Some(told.join("；"))
    }

    pub fn thread_of(&self, task: &str) -> Option<&str> {
        self.threads.iter().find(|(t, _)| t == task).map(|(_, th)| th.as_str())
    }

    /// The folder skills are granted to: the run's workspace, or the user's folder when that
    /// workspace is the internal copy of a local folder project.
    pub fn skill_folder(&self) -> &str {
        if self.evidence.get("targetKind").is_some_and(|k| k == crate::local::work::LOCAL_FOLDER) {
            &self.workspace_key
        } else {
            &self.workspace
        }
    }

    pub fn aborted(&self) -> bool {
        *self.abort.borrow()
    }

    pub fn attempts(&self) -> Vec<Value> {
        self.evidence.get("attempts").and_then(Value::as_array).cloned().unwrap_or_default()
    }

    pub fn attempts_mut(&mut self) -> &mut Vec<Value> {
        let entry = self.evidence.entry("attempts").or_insert_with(|| json!([]));
        if !entry.is_array() {
            *entry = json!([]);
        }
        entry.as_array_mut().expect("array")
    }

    /// `persistManagedRun`'s snapshot.
    pub fn snapshot(&self, phase: &str, summary: Option<&str>) -> Value {
        let mut s = Map::new();
        s.insert("sessionId".into(), json!(self.session_id));
        s.insert("workspace".into(), json!(self.workspace));
        s.insert("phase".into(), json!(phase));
        s.insert("threadIds".into(), json!(self.thread_ids));
        s.insert("goal".into(), json!(self.user_goal));
        s.insert("workspaceKey".into(), json!(self.workspace_key));
        s.insert("supervisorId".into(), json!(self.supervisor_id));
        s.insert("allowAutoPublish".into(), json!(self.allow_auto_publish));
        if phase == "INTERRUPTED" && !self.cancelled && !self.aborted() {
            s.insert("interruptedPhase".into(), json!("RUNNING"));
        }
        for (k, v) in &self.evidence {
            s.insert(k.clone(), v.clone());
        }
        if self.cancelled || self.stops.stopped() {
            s.insert("cancelled".into(), json!(true));
        }
        let ended = self.stops.ended_tasks();
        if !ended.is_empty() {
            s.insert("endedTasks".into(), json!(ended));
        }
        s.insert(super::late::STAMP.into(), super::late::stamp());
        s.insert("qualityRequired".into(), json!(true));
        s.insert("taskThreads".into(), Value::Object(self.threads.iter().map(|(t, th)| (t.clone(), json!(th))).collect()));
        s.insert("lockedAgentIds".into(), Value::Object(self.locks.clone()));
        if let Some(i) = &self.integration {
            s.insert("candidateBranch".into(), json!(i.candidate_branch));
            s.insert("candidatePath".into(), json!(i.execution_path.to_string_lossy()));
            s.insert("candidateSha".into(), json!(self.candidate_sha));
            s.insert("originalSha".into(), json!(i.original_head));
        }
        if let Some(summary) = summary {
            s.insert("summary".into(), json!(summary));
        }
        Value::Object(s)
    }
}

pub type RunRef = Arc<Mutex<Run>>;

/// What stays reachable without the run's lock.
pub struct RunCtl {
    pub run_id: String,
    pub session_id: String,
    pub abort: watch::Sender<bool>,
    /// Creation order (`runBatches` keeps insertion order).
    pub order: u64,
    /// `batch.feedbackEmitted`, readable without the run's lock.
    pub feedback: AtomicBool,
    /// `run.finalizing`, readable while the finish holds the run's lock.
    finalizing: watch::Sender<bool>,
    /// The run's own (`Registry::insert`).
    pub stops: Arc<Stops>,
    threads: StdMutex<Vec<String>>,
    /// A run on a local folder project: what tells other processes that it works (`local::lock`).
    mark: StdMutex<Option<crate::local::lock::FileLock>>,
    /// What the click that approved it came to, once that is known.
    answer: watch::Sender<Option<Result<(), String>>>,
}

impl RunCtl {
    pub fn new(run_id: &str, session_id: &str, abort: watch::Sender<bool>, order: u64) -> RunCtl {
        RunCtl {
            run_id: run_id.into(),
            session_id: session_id.into(),
            abort,
            order,
            feedback: AtomicBool::new(false),
            finalizing: watch::channel(false).0,
            stops: Arc::default(),
            threads: StdMutex::new(vec![]),
            mark: StdMutex::new(None),
            answer: watch::channel(None).0,
        }
    }

    pub fn marked(self, mark: Option<crate::local::lock::FileLock>) -> RunCtl {
        *lock(&self.mark) = mark;
        self
    }

    /// Tells whoever approved the run what that came to: work, or waiting for a member (`Ok`), or nothing. The first
    /// answer counts; `false` when there was one.
    pub fn answer(&self, what: Result<(), String>) -> bool {
        self.answer.send_if_modified(|told| {
            let first = told.is_none();
            if first {
                *told = Some(what);
            }
            first
        })
    }

    pub async fn answered(&self) -> Result<(), String> {
        let mut told = self.answer.subscribe();
        // The sender is this very `self`.
        told.wait_for(Option::is_some).await.ok().and_then(|told| told.clone()).unwrap_or(Ok(()))
    }

    /// The run's result is posted: it no longer works.
    pub fn reported(&self) {
        self.answer(Ok(()));
        self.feedback.store(true, std::sync::atomic::Ordering::SeqCst);
        *lock(&self.mark) = None;
    }

    pub fn set_finalizing(&self, value: bool) {
        self.finalizing.send_replace(value);
    }

    pub fn is_finalizing(&self) -> bool {
        *self.finalizing.borrow()
    }

    /// Returns once the run's finish works on it (and holds its lock until it is done).
    pub async fn finalizes(&self) {
        let _ = self.finalizing.subscribe().wait_for(|f| *f).await;
    }

    pub fn thread_ids(&self) -> Vec<String> {
        lock(&self.threads).clone()
    }

    pub fn add_thread(&self, id: &str) {
        lock(&self.threads).push(id.into());
    }
}

/// `ExecutionSlots`: at most six members at once, a per-repository limit, one task per member.
#[derive(Default)]
struct Slots {
    agents: HashSet<String>,
    /// Providers whose member is running: one call per provider at a time.
    providers: HashSet<String>,
    workspaces: HashMap<String, i64>,
}

impl Slots {
    fn busy(&self, agent: &str, provider: Option<&str>) -> bool {
        self.agents.contains(agent) || provider.is_some_and(|p| !p.is_empty() && self.providers.contains(p))
    }
}

/// Releases a slot when dropped.
pub struct SlotGuard {
    registry: Arc<Registry>,
    agent: String,
    provider: Option<String>,
    workspace: String,
}

impl Drop for SlotGuard {
    fn drop(&mut self) {
        let mut slots = self.registry.slots.lock().unwrap_or_else(|p| p.into_inner());
        slots.agents.remove(&self.agent);
        if let Some(p) = &self.provider {
            slots.providers.remove(p);
        }
        let left = slots.workspaces.get(&self.workspace).copied().unwrap_or(1) - 1;
        if left > 0 {
            slots.workspaces.insert(self.workspace.clone(), left);
        } else {
            slots.workspaces.remove(&self.workspace);
        }
    }
}

/// The conversation is being deleted until this is dropped.
pub struct Deleting(Arc<Registry>, String);

impl Drop for Deleting {
    fn drop(&mut self) {
        lock(&self.0.deleting).remove(&self.1);
    }
}

/// Runs, threads and slots the orchestrator holds in memory.
#[derive(Default)]
pub struct Registry {
    /// Conversations that a request deletes right now.
    deleting: StdMutex<HashSet<String>>,
    runs: StdMutex<HashMap<String, (RunRef, Arc<RunCtl>)>>,
    thread_runs: StdMutex<HashMap<String, String>>,
    pub(crate) runtimes: StdMutex<HashMap<String, Arc<worker::Runtime>>>,
    slots: StdMutex<Slots>,
    lifecycles: StdMutex<Vec<(Option<String>, tokio::task::JoinHandle<()>)>>,
    next: AtomicU64,
    /// The ends of runs and the undos of their write-backs take turns.
    pub(crate) wrap_ups: super::wrap_up::WrapUps,
    /// Who decides whether a run is begun, gone on with or given back (`take_back::alone`).
    pub(crate) verdicts: super::wrap_up::WrapUps,
    /// How often each session was stopped (`stopping::Asked`).
    pub stops: Epochs,
}

fn lock<T>(m: &StdMutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

impl Registry {
    pub fn run(&self, run_id: &str) -> Option<(RunRef, Arc<RunCtl>)> {
        lock(&self.runs).get(run_id).cloned()
    }

    pub fn run_id_of_thread(&self, thread_id: &str) -> Option<String> {
        lock(&self.thread_runs).get(thread_id).cloned()
    }

    pub fn run_of_thread(&self, thread_id: &str) -> Option<(RunRef, Arc<RunCtl>)> {
        let id = lock(&self.thread_runs).get(thread_id).cloned()?;
        self.run(&id)
    }

    pub fn runs_of_session(&self, session_id: &str) -> Vec<(RunRef, Arc<RunCtl>)> {
        let mut runs: Vec<_> = lock(&self.runs).values().filter(|(_, c)| c.session_id == session_id).cloned().collect();
        runs.sort_by_key(|(_, c)| c.order);
        runs
    }

    /// `None` when somebody is deleting it already.
    pub fn begin_deleting(self: &Arc<Self>, session_id: &str) -> Option<Deleting> {
        lock(&self.deleting).insert(session_id.into()).then(|| Deleting(self.clone(), session_id.into()))
    }

    pub fn being_deleted(&self, session_id: &str) -> bool {
        lock(&self.deleting).contains(session_id)
    }

    /// Whether a member of the session is at work, or a run of it is not over yet.
    pub fn at_work(&self, session_id: &str) -> bool {
        self.runtimes().iter().any(|rt| rt.session_id == session_id)
            || self.runs_of_session(session_id).iter().any(|(_, ctl)| !ctl.feedback.load(std::sync::atomic::Ordering::SeqCst))
    }

    /// Registers a new run; `None` when one with this id is already held, or when the session was
    /// stopped after the run was asked for. A stop looks for runs after it has raised the epoch, so it
    /// finds the run here or the run is refused.
    pub fn insert(&self, run: RunRef, ctl_for: impl FnOnce(u64) -> RunCtl) -> Option<Arc<RunCtl>> {
        let order = self.next.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let mut ctl = ctl_for(order);
        ctl.stops = run.try_lock().expect("nobody else has a new run yet").stops.clone();
        let ctl = Arc::new(ctl);
        let mut runs = lock(&self.runs);
        if runs.contains_key(&ctl.run_id) || stopping::asked().is_some_and(|a| a.overtaken(&self.stops)) {
            return None;
        }
        runs.insert(ctl.run_id.clone(), (run, ctl.clone()));
        Some(ctl)
    }

    /// Forgets a finished run so a recovery can dispatch it again (`runBatches.delete`).
    pub fn remove(&self, run_id: &str) {
        lock(&self.runs).remove(run_id);
        lock(&self.thread_runs).retain(|_, r| r != run_id);
    }

    pub fn bind_thread(&self, thread_id: &str, run_id: &str) {
        lock(&self.thread_runs).insert(thread_id.into(), run_id.into());
    }

    pub fn all(&self) -> Vec<(RunRef, Arc<RunCtl>)> {
        lock(&self.runs).values().cloned().collect()
    }

    pub fn runtime(&self, thread_id: &str) -> Option<Arc<worker::Runtime>> {
        lock(&self.runtimes).get(thread_id).cloned()
    }

    pub(super) fn add_runtime(&self, runtime: Arc<worker::Runtime>) {
        lock(&self.runtimes).insert(runtime.thread_id.clone(), runtime);
    }

    /// Forgets `runtime`, unless its thread has another by now.
    pub(super) fn drop_runtime(&self, runtime: &Arc<worker::Runtime>) {
        let mut map = lock(&self.runtimes);
        if map.get(&runtime.thread_id).is_some_and(|r| Arc::ptr_eq(r, runtime)) {
            map.remove(&runtime.thread_id);
        }
    }

    pub fn runtimes(&self) -> Vec<Arc<worker::Runtime>> {
        lock(&self.runtimes).values().cloned().collect()
    }

    /// `tryAcquire`: a slot for `agent` (and its `provider`, when it has one).
    pub(crate) fn try_acquire(self: &Arc<Self>, workspace: &str, agent: &str, limit: i64, provider: Option<&str>) -> Option<SlotGuard> {
        let mut slots = lock(&self.slots);
        let count = slots.workspaces.get(workspace).copied().unwrap_or(0);
        if slots.agents.len() >= 6 || count >= limit.clamp(1, 6) || slots.busy(agent, provider) {
            return None;
        }
        slots.agents.insert(agent.into());
        let provider = provider.filter(|p| !p.is_empty()).map(str::to_string);
        if let Some(p) = &provider {
            slots.providers.insert(p.clone());
        }
        slots.workspaces.insert(workspace.into(), count + 1);
        Some(SlotGuard { registry: self.clone(), agent: agent.into(), provider, workspace: workspace.into() })
    }

    /// `isBusy(agentId)`: the member runs a task.
    pub(crate) fn busy(&self, agent: &str) -> bool {
        lock(&self.slots).busy(agent, None)
    }

    /// `isBusy(agentId, providerId)`: the member, or another member of its provider, runs a task.
    pub(crate) fn busy_with(&self, agent: &str, provider: Option<&str>) -> bool {
        lock(&self.slots).busy(agent, provider)
    }

    #[cfg(test)]
    pub fn track(&self, handle: tokio::task::JoinHandle<()>) {
        self.track_inner(None, handle);
    }

    pub fn track_thread(&self, thread_id: String, handle: tokio::task::JoinHandle<()>) {
        self.track_inner(Some(thread_id), handle);
    }

    fn track_inner(&self, thread_id: Option<String>, handle: tokio::task::JoinHandle<()>) {
        let mut list = lock(&self.lifecycles);
        list.retain(|(_, h)| !h.is_finished());
        list.push((thread_id, handle));
    }

    /// Lifecycle tasks still running (shutdown waits for them to record their exits).
    #[cfg(test)]
    pub fn take_lifecycles(&self) -> Vec<tokio::task::JoinHandle<()>> {
        std::mem::take(&mut *lock(&self.lifecycles)).into_iter().map(|(_, h)| h).collect()
    }

    /// Lifecycle tasks with their optional worker thread IDs, so shutdown can skip waiting on
    /// workers already known to be `Unconfirmed`.
    pub fn take_tracked_lifecycles(&self) -> Vec<(Option<String>, tokio::task::JoinHandle<()>)> {
        std::mem::take(&mut *lock(&self.lifecycles))
    }

    /// `pruneRuntimeCaches`: finished runs beyond thirty are forgotten.
    pub(crate) fn prune(&self) {
        let mut runs = lock(&self.runs);
        if runs.len() <= 30 {
            return;
        }
        let done: Vec<String> = runs
            .iter()
            .filter(|(_, (r, _))| r.try_lock().is_ok_and(|r| r.feedback_emitted))
            .map(|(id, _)| id.clone())
            .take(runs.len() - 30)
            .collect();
        let mut threads = lock(&self.thread_runs);
        for id in done {
            runs.remove(&id);
            threads.retain(|_, r| *r != id);
        }
    }
}

pub(crate) fn emit(state: &Shared, kind: &str, key: &str, value: Value) {
    state.hub.broadcast(&json!({"type": kind, key: value}));
}

pub(crate) fn emit_thread(state: &Shared, thread: Option<Value>) {
    if let Some(mut thread) = thread {
        super::exit_confirm::overlay_thread(state, &mut thread);
        emit(state, "THREAD_UPDATED", "thread", thread);
    }
}

/// `updateThread` + `THREAD_UPDATED`.
pub(crate) async fn update_thread(state: &Shared, id: &str, patch: Value) -> Option<Value> {
    if super::exit_confirm::is_shutdown_abandoned(state) {
        return None;
    }
    let id = id.to_string();
    let thread = state.db.call(move |conn| runs::update_thread(conn, &id, &patch)).await.ok().flatten();
    if !super::exit_confirm::is_shutdown_abandoned(state) {
        emit_thread(state, thread.clone());
    }
    thread
}

pub(crate) async fn get_thread(state: &Shared, id: &str) -> Option<Value> {
    let id = id.to_string();
    state.db.call(move |conn| runs::get_thread(conn, &id)).await.ok().flatten()
}

/// `persistManagedRun`.
pub(crate) async fn persist(state: &Shared, run: &Run, phase: &str, summary: Option<&str>) -> Result<Value, ApiError> {
    let (id, snapshot) = (run.run_id.clone(), run.snapshot(phase, summary));
    state
        .db
        .call(move |conn| {
            let tx = conn.transaction()?;
            let saved = runs::save_run(&tx, &id, &snapshot)?;
            tx.commit()?;
            Ok(saved)
        })
        .await
}

pub(crate) async fn persist_logged(state: &Shared, run: &Run, phase: &str) {
    if super::exit_confirm::is_shutdown_abandoned(state) {
        return;
    }
    if let Err(e) = persist(state, run, phase, None).await {
        logging::error("REVIEW", "状态写入失败", json!({"error": e.message}));
    }
}

/// `endUnstarted`.
pub(crate) async fn end_unstarted(state: &Shared, run: &mut Run, task: &str, reason: &str) {
    let Some(tid) = run.thread_of(task).map(str::to_string) else { return };
    run.states.insert(task.into(), TaskState::Failed);
    run.note_unstarted(task, reason);
    update_thread(state, &tid, json!({"status": "FAILED", "latestLine": reason})).await;
}

/// Why an approval did not start anything: git gave no answer about the project. The plan stays on
/// its card, so the way on is always to approve it again.
pub fn not_checked(silent: &NoAnswer) -> String {
    let (why, first) = match silent.ended {
        Ended::Exited if !silent.words.is_empty() => {
            return format!("{silent}，没法核对项目的当前状态，这次没有开始，项目没有任何改动。方案还在，请在方案卡片上点批准。");
        }
        Ended::TimedOut => ("没能在时限内核对项目的当前状态", "方案还在"),
        Ended::Stopped => ("程序正在退出，没来得及核对项目的当前状态", "方案还在，重新打开程序后"),
        Ended::Unsure | Ended::Lost | Ended::Unsound => {
            return format!("{silent}，没法核对项目的当前状态，这次没有开始，项目没有任何改动。方案还在，请在方案卡片上点批准。");
        }
        Ended::Missing => ("电脑上没有找到 git，没法核对项目的当前状态", "方案还在，装好 git 后"),
        Ended::Broken | Ended::Exited => ("git 没能正常运行，没法核对项目的当前状态", "方案还在"),
    };
    format!("{why}，这次没有开始，项目没有任何改动。{first}，请在方案卡片上点批准。")
}

/// `approvalWorkspace`: the facts an approval records about the target branch. A folder that is not
/// a Git work tree on a branch gives its path only, as git says so itself; `Err` when git gave no
/// answer: without the facts nothing may be approved or start, because the check of the baseline
/// at the start (`dispatch`) has nothing to compare with.
pub async fn approval_workspace(workspace_key: &str) -> Result<Map<String, Value>, String> {
    let mut out = Map::new();
    let real = super::git_run::realpath(std::path::Path::new(workspace_key)).map(|p| p.to_string_lossy().into_owned());
    let workspace = real.clone().unwrap_or_else(|_| workspace_key.to_string());
    out.insert("workspace".into(), json!(workspace));
    let Ok(path) = real else { return Ok(out) };
    let (answers, folder) = (Answers::within(std::time::Duration::from_secs(5)), std::path::Path::new(&path));
    let place = async {
        let place = answers.place(folder).await?;
        // Where the branch is, is written in its file. Whether that commit can still be read is asked here, before
        // the approval is used up.
        if matches!(place, Place::Branch { .. }) {
            answers.head(folder).await?;
        }
        Ok(place)
    };
    let place = place.await.map_err(|silent: NoAnswer| {
        logging::warn("PLAN", "没能核对项目的当前状态，没有批准", json!({"ended": format!("{:?}", silent.ended)}));
        not_checked(&silent)
    })?;
    if let Place::Branch { common, branch, sha } = place
        && let Ok(repository) = super::git_run::realpath(&common)
    {
        out.insert("repository".into(), json!(repository.to_string_lossy()));
        out.insert("originalBranch".into(), json!(branch));
        out.insert("originalSha".into(), json!(sha));
    }
    Ok(out)
}

/// [`approval_workspace`] for an approval that starts a run right away: `Err` too when no run can start there, so that
/// the plan stays to be approved once that is put right.
pub async fn approval_facts(workspace_key: &str) -> Result<Map<String, Value>, String> {
    use super::git_run::GitError;
    let folder = std::path::Path::new(workspace_key);
    can_look(folder).map_err(not_startable)?;
    let facts = approval_workspace(workspace_key).await?;
    if facts.contains_key("originalSha") {
        let answers = Answers::within(std::time::Duration::from_secs(5));
        if !answers.in_work_tree(folder).await.map_err(|silent| not_checked(&silent))? {
            return Err(not_startable(NoStart::Storage));
        }
        // The run asks for a "no" at every step. Where none can be had, it would begin and get stuck.
        answers.can_say_no(folder).await.map_err(|silent| not_checked(&silent))?;
        return Ok(facts);
    }
    Err(match RunIntegration::target(folder).await {
        Err(GitError::NoAnswer(silent)) => not_checked(&silent),
        Err(GitError::NoStart(why)) => not_startable(why),
        Err(why) => not_startable(format!("{why}。")),
        Ok(_) => not_startable("没能记下项目的状态。"),
    })
}

/// Why an approval did not start anything: no run can start on the project as it is. The plan stays on its card.
pub fn not_startable(why: impl std::fmt::Display) -> String {
    format!("这次没有开始：{why}方案还在，处理好以后请在方案卡片上点批准。")
}

#[cfg(test)]
pub(crate) fn sample_run(run_id: &str, session_id: &str) -> (Run, watch::Sender<bool>) {
    let (tx, rx) = watch::channel(false);
    let run = Run {
        run_id: run_id.into(),
        session_id: session_id.into(),
        user_goal: "deliver feature".into(),
        thread_ids: vec!["th_1".into(), "th_2".into()],
        feedback_emitted: false,
        workspace: "/repo".into(),
        workspace_key: "/repo".into(),
        policy: json!({"workerConcurrency": 3}),
        supervisor_id: "claude".into(),
        tasks: vec![json!({"id": "t1"}), json!({"id": "t2"})],
        threads: vec![("t1".into(), "th_1".into()), ("t2".into(), "th_2".into())],
        states: HashMap::from([("t1".into(), TaskState::Pending), ("t2".into(), TaskState::Pending)]),
        commits: HashMap::new(),
        locks: Map::from_iter([("t1".into(), json!("codex"))]),
        levels: HashMap::new(),
        cancelled: false,
        finalizing: false,
        evidence: Map::from_iter([("round".into(), json!(1))]),
        integration: None,
        allow_auto_publish: true,
        abort: rx,
        candidate_sha: "a".repeat(40),
        disable_prerequisites: false,
        stops: Arc::default(),
        not_begun: None,
        unstarted: vec![],
    };
    (run, tx)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roles_and_attempt_limits() {
        let write = json!({"role": "implement", "targetFiles": ["a"]});
        assert!(role_matches(&write, "codex"));
        assert!(!role_matches(&write, "goose"));
        assert!(role_matches(&json!({"role": "design"}), "goose"));
        assert!(role_matches(&write, "my-custom-agent"));
        assert_eq!(
            (attempt_limit(None), attempt_limit(Some(3)), attempt_limit(Some(9)), attempt_limit(Some(0)), attempt_limit(Some(-2))),
            (6, 3, 6, 6, 6)
        );
    }

    #[test]
    fn workspace_role_matching_covers_roles_scopes_and_builtin_clis() {
        for role in ["verify", "implement", "docs"] {
            let task = json!({"role": role});
            assert!(needs_workspace(&task), "role {role} needs workspace");
            for capable in
                ["claude", "codex", "opencode", "aider", "antigravity", "grok", "cursor", "codebuddy", "gemini", "qwen", "kimi", "copilot"]
            {
                assert!(supports_workspace_role(capable), "{capable}");
                assert!(role_matches(&task, capable), "{role}/{capable}");
            }
            for non_workspace in ["goose", "crush", "amp", "iflow"] {
                assert!(!supports_workspace_role(non_workspace), "{non_workspace}");
                assert!(!role_matches(&task, non_workspace), "{role}/{non_workspace}");
            }
            assert!(role_matches(&task, "custom-cli"));
        }

        let readonly_design = json!({"role": "design", "writeScope": [], "targetFiles": []});
        assert!(!needs_workspace(&readonly_design));
        assert!(role_matches(&readonly_design, "goose"));
        assert!(role_matches(&readonly_design, "iflow"));

        let scoped_design = json!({"role": "design", "writeScope": ["src/a.rs"]});
        assert!(needs_workspace(&scoped_design));
        assert!(!role_matches(&scoped_design, "goose"));
        assert!(role_matches(&scoped_design, "claude"));

        let targeted_research = json!({"role": "research", "targetFiles": ["README.md"]});
        assert!(needs_workspace(&targeted_research));
        assert!(!role_matches(&targeted_research, "crush"));
    }

    #[tokio::test]
    async fn slots_limit_members_and_workspaces() {
        let r = Arc::new(Registry::default());
        let a = r.try_acquire("/w", "codex", 2, None).unwrap();
        assert!(r.try_acquire("/w", "codex", 2, None).is_none(), "one task per member");
        let b = r.try_acquire("/w", "claude", 2, None).unwrap();
        assert!(r.try_acquire("/w", "gemini", 2, None).is_none(), "workspace limit");
        assert!(r.try_acquire("/x", "gemini", 2, None).is_some());
        drop(a);
        assert!(r.try_acquire("/w", "codex", 2, None).is_some());
        drop(b);
    }

    #[tokio::test]
    async fn slots_enforce_global_cap_of_six_and_clamp_workspace_limits() {
        let r = Arc::new(Registry::default());
        let mut first = vec![
            r.try_acquire("/one", "a", 3, None).unwrap(),
            r.try_acquire("/one", "b", 3, None).unwrap(),
            r.try_acquire("/one", "c", 3, None).unwrap(),
        ];
        assert!(r.try_acquire("/one", "d", 3, None).is_none(), "workspace limit of 3");
        assert!(r.try_acquire("/two", "a", 3, None).is_none(), "member already busy in another workspace");
        let second = vec![
            r.try_acquire("/two", "d", 3, None).unwrap(),
            r.try_acquire("/two", "e", 3, None).unwrap(),
            r.try_acquire("/two", "f", 3, None).unwrap(),
        ];
        assert!(r.try_acquire("/three", "g", 6, None).is_none(), "global cap of 6 across workspaces");
        first.remove(0);
        let g = r.try_acquire("/three", "g", 6, None).expect("slot freed globally");
        assert!(r.try_acquire("/four", "h", 3, None).is_none(), "global cap of 6 restored");
        drop(g);
        drop(second);
        drop(first);

        // limit <= 0 clamps to 1; limit > 6 clamps to 6.
        let one = r.try_acquire("/clamp-low", "m1", 0, None).unwrap();
        assert!(r.try_acquire("/clamp-low", "m2", -5, None).is_none(), "non-positive limit clamps to 1");
        drop(one);

        let six: Vec<_> = (0..6).map(|i| r.try_acquire("/clamp-high", &format!("u{i}"), 99, None).unwrap()).collect();
        assert!(r.try_acquire("/clamp-high", "u6", 99, None).is_none(), "limit > 6 clamps to 6");
        drop(six);
    }

    #[tokio::test]
    async fn one_member_per_provider_runs_at_a_time() {
        let r = Arc::new(Registry::default());
        let a = r.try_acquire("/w", "api_a", 6, Some("prov_1")).unwrap();
        assert!(r.busy_with("api_b", Some("prov_1")), "another member of the same provider waits");
        assert!(!r.busy_with("api_b", Some("prov_2")));
        assert!(!r.busy_with("codex", None) && !r.busy("api_b"));
        assert!(r.try_acquire("/w", "api_b", 6, Some("prov_1")).is_none());
        assert!(r.try_acquire("/other", "api_b", 6, Some("prov_1")).is_none(), "same provider is exclusive across workspaces");
        let b = r.try_acquire("/w", "api_c", 6, Some("prov_2")).unwrap();
        assert!(r.try_acquire("/w", "codex", 6, Some("")).is_some(), "no provider, no provider lock");
        drop(a);
        assert!(!r.busy_with("api_b", Some("prov_1")));
        let next = r.try_acquire("/other", "api_b", 6, Some("prov_1")).expect("acquired across workspace after release");
        assert!(r.busy_with("api_d", Some("prov_1")));
        drop(next);
        assert!(!r.busy_with("api_d", Some("prov_1")));
        drop(b);
    }

    // However long the chain, whichever task of it cannot be started, and in whatever order that is noted: the reason
    // is that task's, not that those behind it waited.
    #[test]
    fn the_reason_on_the_card_is_that_of_the_first_task_that_could_not_be_started() {
        let (mut run, _abort) = sample_run("run_1", "s");
        run.evidence.insert(CARD_BEFORE.into(), json!({}));
        for n in 1..=5 {
            for k in 0..n {
                let id = |i: usize| format!("t{i}");
                run.tasks = (0..n)
                    .map(|i| json!({"id": id(i), "title": id(i), "dependsOn": if i == 0 { vec![] } else { vec![id(i - 1)] }}))
                    .collect();
                for first in k..n {
                    run.unstarted.clear();
                    for i in (first..n).chain(k..first) {
                        run.note_unstarted(&id(i), &if i == k { format!("原因{k}。") } else { "前置任务未交付，本任务未派发".into() });
                    }
                    assert_eq!(run.why_unstarted(), Some(format!("原因{k}")), "{k} of {n}, noted from {first}");
                }
            }
        }
        // Several that do not wait for each other: each with its own, in the order of the plan; the same one once.
        run.tasks = vec![
            json!({"id": "a", "title": "甲"}),
            json!({"id": "b", "title": "乙", "dependsOn": []}),
            json!({"id": "c", "title": "丙", "dependsOn": ["a", "b"]}),
        ];
        run.unstarted.clear();
        assert_eq!(run.why_unstarted(), None);
        for (task, why) in [("c", "前置"), ("b", "没有额度"), ("a", "旧的"), ("a", "没有密钥。")] {
            run.note_unstarted(task, why);
        }
        assert_eq!(run.why_unstarted().unwrap(), "“甲”：没有密钥；“乙”：没有额度");
        run.note_unstarted("b", "没有密钥");
        assert_eq!(run.why_unstarted().unwrap(), "没有密钥");
        // Once a member was started nothing is noted any more.
        run.evidence.insert("attempts".into(), json!([{"id": "x"}]));
        run.note_unstarted("a", "别的");
        assert_eq!(run.why_unstarted().unwrap(), "没有密钥");
    }

    /// A member is at work also when no run is there for it, and only for its own conversation.
    #[test]
    fn a_member_alone_is_at_work() {
        let registry = Registry::default();
        assert!(!registry.at_work("s1"));
        let runtime = Arc::new(worker::Runtime::test_runtime("t1", "s1"));
        registry.runtimes.lock().unwrap().insert("t1".into(), runtime);
        assert!(registry.at_work("s1") && !registry.at_work("s2"));
        registry.runtimes.lock().unwrap().clear();
        assert!(!registry.at_work("s1"));
    }

    #[test]
    fn run_helpers_and_snapshot_cover_interrupted_abort_cancel_and_attempts() {
        let (mut run, tx) = sample_run("run_1", "sess_1");
        assert_eq!(run.thread_of("t1"), Some("th_1"));
        assert_eq!(run.thread_of("missing"), None);
        assert!(!run.aborted());
        assert!(run.attempts().is_empty());

        // Non-array evidence["attempts"] is normalized to [] on attempts_mut.
        run.evidence.insert("attempts".into(), json!("corrupt"));
        assert!(run.attempts().is_empty());
        run.attempts_mut().push(json!({"taskId": "t1", "attempt": 1}));
        assert_eq!(run.attempts().len(), 1);

        // Normal INTERRUPTED without cancel/abort records interruptedPhase = "RUNNING".
        let snap = run.snapshot("INTERRUPTED", Some("kernel stopped"));
        assert_eq!(snap["sessionId"], "sess_1");
        assert_eq!(snap["phase"], "INTERRUPTED");
        assert_eq!(snap["interruptedPhase"], "RUNNING");
        assert_eq!(snap["summary"], "kernel stopped");
        assert_eq!(snap["qualityRequired"], true);
        assert_eq!(snap["round"], 1);
        assert_eq!(snap["taskThreads"]["t1"], "th_1");
        assert_eq!(snap["lockedAgentIds"]["t1"], "codex");
        assert!(snap.get("candidateBranch").is_none());

        // Non-INTERRUPTED phase omits interruptedPhase and optional summary.
        let running = run.snapshot("RUNNING", None);
        assert!(running.get("interruptedPhase").is_none());
        assert!(running.get("summary").is_none());

        // Cancelled run omits interruptedPhase even when phase is INTERRUPTED.
        run.cancelled = true;
        assert!(run.snapshot("INTERRUPTED", None).get("interruptedPhase").is_none());

        // Aborted run via watch channel also omits interruptedPhase.
        run.cancelled = false;
        tx.send(true).unwrap();
        assert!(run.aborted());
        assert!(run.snapshot("INTERRUPTED", None).get("interruptedPhase").is_none());
    }

    #[tokio::test]
    async fn registry_tracks_order_threads_removal_lifecycles_and_pruning() {
        let reg = Arc::new(Registry::default());

        let (r1, tx1) = sample_run("run_1", "sess_a");
        let ctl1 = reg.insert(Arc::new(Mutex::new(r1)), |o| RunCtl::new("run_1", "sess_a", tx1, o)).unwrap();
        ctl1.add_thread("th_1");
        ctl1.add_thread("th_2");
        assert_eq!(ctl1.thread_ids(), ["th_1", "th_2"]);
        reg.bind_thread("th_1", "run_1");

        // Duplicate run_id is rejected without replacing the held run.
        let (dup, tx_dup) = sample_run("run_1", "sess_b");
        assert!(reg.insert(Arc::new(Mutex::new(dup)), |o| RunCtl::new("run_1", "sess_b", tx_dup, o)).is_none());
        assert_eq!(reg.run("run_1").unwrap().1.session_id, "sess_a");

        let (r2, tx2) = sample_run("run_2", "sess_b");
        let _ = reg.insert(Arc::new(Mutex::new(r2)), |o| RunCtl::new("run_2", "sess_b", tx2, o)).unwrap();
        reg.bind_thread("th_b", "run_2");

        let (r3, tx3) = sample_run("run_3", "sess_a");
        let _ = reg.insert(Arc::new(Mutex::new(r3)), |o| RunCtl::new("run_3", "sess_a", tx3, o)).unwrap();

        let sess_a: Vec<String> = reg.runs_of_session("sess_a").into_iter().map(|(_, c)| c.run_id.clone()).collect();
        assert_eq!(sess_a, ["run_1", "run_3"], "session runs are returned in insertion order");
        assert_eq!(reg.run_of_thread("th_1").unwrap().1.run_id, "run_1");
        assert!(reg.run_of_thread("unknown").is_none());

        // Removing run_1 clears its thread binding while keeping run_2's binding.
        reg.remove("run_1");
        assert!(reg.run("run_1").is_none());
        assert!(reg.run_of_thread("th_1").is_none());
        assert_eq!(reg.run_of_thread("th_b").unwrap().1.run_id, "run_2");

        // prune keeps <= 30 runs untouched, then evicts only finished runs down to 30.
        let reg2 = Arc::new(Registry::default());
        for i in 0..34 {
            let id = format!("r_{i}");
            let (mut r, tx) = sample_run(&id, "sess_p");
            r.feedback_emitted = i < 2; // only 2 finished, 32 still active
            let _ = reg2.insert(Arc::new(Mutex::new(r)), |o| RunCtl::new(&id, "sess_p", tx, o)).unwrap();
            reg2.bind_thread(&format!("th_{i}"), &id);
        }
        reg2.prune();
        assert_eq!(reg2.all().len(), 32, "only the 2 finished runs are pruned; active runs stay");
        assert!(reg2.run("r_0").is_none() && reg2.run("r_1").is_none());
        assert!(reg2.run_of_thread("th_0").is_none() && reg2.run_of_thread("th_1").is_none());
        assert!(reg2.run("r_2").is_some() && reg2.run_of_thread("th_2").is_some());

        // track drops finished handles on the next track and take_lifecycles drains the rest.
        let finished = tokio::spawn(async {});
        let _ = finished.await;
        let done_handle = tokio::spawn(async {});
        tokio::task::yield_now().await;
        let (gate_tx, gate_rx) = tokio::sync::oneshot::channel::<()>();
        let pending = tokio::spawn(async move {
            let _ = gate_rx.await;
        });
        reg.track(done_handle);
        reg.track(pending);
        let taken = reg.take_lifecycles();
        assert!(!taken.is_empty());
        assert!(reg.take_lifecycles().is_empty());
        let _ = gate_tx.send(());
        for h in taken {
            let _ = h.await;
        }
    }

    #[tokio::test]
    async fn end_unstarted_persist_and_approval_workspace() {
        let (_dir, state) = crate::orchestrator::exit_confirm::test_state("managed-ops");
        state
            .db
            .call(|conn| {
                let s = crate::repo::create_session(
                    conn,
                    crate::repo::NewSession {
                        title: Some("t".into()),
                        workspace_path: None,
                        supervisor_agent_id: None,
                        require_plan_approval: None,
                    },
                    "/repo",
                    "claude",
                )?;
                let sid = s["id"].as_str().unwrap().to_string();
                runs::create_thread(
                    conn,
                    &json!({
                        "id": "th_1",
                        "sessionId": sid,
                        "agentId": "codex",
                        "agentName": "Codex",
                        "title": "task 1",
                        "status": "PENDING",
                    }),
                )?;
                Ok(())
            })
            .await
            .unwrap();

        let (mut run, _tx) = sample_run("run_db", "s1");
        end_unstarted(&state, &mut run, "t1", "未满足前置条件").await;
        assert_eq!(run.states.get("t1"), Some(&TaskState::Failed));
        let th = get_thread(&state, "th_1").await.unwrap();
        assert_eq!(th["status"], "FAILED");
        assert_eq!(th["latestLine"], "未满足前置条件");

        // Unknown task id is a no-op.
        end_unstarted(&state, &mut run, "no_such_task", "ignored").await;

        // persist saves the snapshot readable via runs::get_run.
        persist(&state, &run, "INTERRUPTED", Some("saved")).await.unwrap();
        let saved = state.db.call(|conn| runs::get_run(conn, "run_db")).await.unwrap().unwrap();
        assert_eq!(saved["phase"], "INTERRUPTED");
        assert_eq!(saved["summary"], "saved");
        assert_eq!(saved["interruptedPhase"], "RUNNING");
        assert_eq!(saved["qualityRequired"], true);

        // approval_workspace: non-git folder has only workspace; git repo has repo/branch/sha; detached HEAD omits them.
        let plain = crate::util::test_dir("managed-plain");
        let plain_info = approval_workspace(&plain.to_string_lossy()).await.unwrap();
        assert!(plain_info.contains_key("workspace"));
        assert!(!plain_info.contains_key("repository"));
        assert!(!plain_info.contains_key("originalBranch"));
        assert!(!plain_info.contains_key("originalSha"));

        let git_dir = crate::util::test_dir("managed-git");
        for args in [
            vec!["init", "-q", "-b", "main"],
            vec!["config", "user.email", "test@example.invalid"],
            vec!["config", "user.name", "Test"],
            vec!["config", "commit.gpgsign", "false"],
        ] {
            assert!(crate::worktree::git(&git_dir, &args).await.ok);
        }
        std::fs::write(git_dir.join("f.txt"), "hello\n").unwrap();
        assert!(crate::worktree::git(&git_dir, &["add", "f.txt"]).await.ok);
        assert!(crate::worktree::git(&git_dir, &["commit", "-q", "-m", "init"]).await.ok);
        let head = crate::worktree::git(&git_dir, &["rev-parse", "HEAD"]).await.stdout.trim().to_string();

        let git_info = approval_workspace(&git_dir.to_string_lossy()).await.unwrap();
        assert_eq!(git_info["originalBranch"], "refs/heads/main");
        assert_eq!(git_info["originalSha"], head);
        assert!(git_info["repository"].as_str().is_some_and(|s| !s.is_empty()));

        // Detached HEAD does not start with refs/heads/, so branch/sha/repository are omitted.
        assert!(crate::worktree::git(&git_dir, &["checkout", "-q", "--detach", "HEAD"]).await.ok);
        let detached = approval_workspace(&git_dir.to_string_lossy()).await.unwrap();
        assert!(detached.contains_key("workspace"));
        assert!(!detached.contains_key("originalBranch"));
        assert!(!detached.contains_key("repository"));

        state.db.close();
    }
}
