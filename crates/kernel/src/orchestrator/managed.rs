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
use super::{runs, worker};
use crate::error::ApiError;
use crate::logging;
use crate::server::Shared;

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
}

impl Run {
    pub fn thread_of(&self, task: &str) -> Option<&str> {
        self.threads.iter().find(|(t, _)| t == task).map(|(_, th)| th.as_str())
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
    pub finalizing: AtomicBool,
    threads: StdMutex<Vec<String>>,
}

impl RunCtl {
    pub fn new(run_id: &str, session_id: &str, abort: watch::Sender<bool>, order: u64) -> RunCtl {
        RunCtl {
            run_id: run_id.into(),
            session_id: session_id.into(),
            abort,
            order,
            feedback: AtomicBool::new(false),
            finalizing: AtomicBool::new(false),
            threads: StdMutex::new(vec![]),
        }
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

/// Runs, threads and slots the orchestrator holds in memory.
#[derive(Default)]
pub struct Registry {
    runs: StdMutex<HashMap<String, (RunRef, Arc<RunCtl>)>>,
    thread_runs: StdMutex<HashMap<String, String>>,
    pub(crate) runtimes: StdMutex<HashMap<String, Arc<worker::Runtime>>>,
    slots: StdMutex<Slots>,
    lifecycles: StdMutex<Vec<tokio::task::JoinHandle<()>>>,
    next: AtomicU64,
}

fn lock<T>(m: &StdMutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

impl Registry {
    pub fn run(&self, run_id: &str) -> Option<(RunRef, Arc<RunCtl>)> {
        lock(&self.runs).get(run_id).cloned()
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

    /// Registers a new run; `None` when one with this id is already held.
    pub fn insert(&self, run: RunRef, ctl_for: impl FnOnce(u64) -> RunCtl) -> Option<Arc<RunCtl>> {
        let order = self.next.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let ctl = Arc::new(ctl_for(order));
        let mut runs = lock(&self.runs);
        if runs.contains_key(&ctl.run_id) {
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

    pub fn track(&self, handle: tokio::task::JoinHandle<()>) {
        let mut list = lock(&self.lifecycles);
        list.retain(|h| !h.is_finished());
        list.push(handle);
    }

    /// Lifecycle tasks still running (shutdown waits for them to record their exits).
    pub fn take_lifecycles(&self) -> Vec<tokio::task::JoinHandle<()>> {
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
    let id = id.to_string();
    let thread = state.db.call(move |conn| runs::update_thread(conn, &id, &patch)).await.ok().flatten();
    emit_thread(state, thread.clone());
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
    if let Err(e) = persist(state, run, phase, None).await {
        logging::error("REVIEW", "状态写入失败", json!({"error": e.message}));
    }
}

/// `endUnstarted`.
pub(crate) async fn end_unstarted(state: &Shared, run: &mut Run, task: &str, reason: &str) {
    let Some(tid) = run.thread_of(task).map(str::to_string) else { return };
    run.states.insert(task.into(), TaskState::Failed);
    update_thread(state, &tid, json!({"status": "FAILED", "latestLine": reason})).await;
}

/// `approvalWorkspace`: the facts an approval records about the target branch, when Git has them.
pub async fn approval_workspace(workspace_key: &str) -> Map<String, Value> {
    let mut out = Map::new();
    let real = super::git_run::realpath(std::path::Path::new(workspace_key)).map(|p| p.to_string_lossy().into_owned());
    let workspace = real.clone().unwrap_or_else(|_| workspace_key.to_string());
    out.insert("workspace".into(), json!(workspace));
    let Ok(path) = real else { return out };
    let git = crate::worktree::git_limited(
        std::path::Path::new(&path),
        &["rev-parse", "--path-format=absolute", "--git-common-dir", "HEAD", "--symbolic-full-name", "HEAD"],
        std::time::Duration::from_secs(5),
    )
    .await;
    if !git.ok {
        return out;
    }
    let lines: Vec<&str> = git.stdout.trim_end().lines().map(|l| l.trim_end_matches('\r')).collect();
    if let [common, sha, branch, ..] = lines[..]
        && std::path::Path::new(common).is_absolute()
        && super::git_run::is_full_sha(sha)
        && branch.starts_with("refs/heads/")
        && let Ok(repository) = super::git_run::realpath(std::path::Path::new(common))
    {
        out.insert("repository".into(), json!(repository.to_string_lossy()));
        out.insert("originalBranch".into(), json!(branch));
        out.insert("originalSha".into(), json!(sha));
    }
    out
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
        assert_eq!((attempt_limit(None), attempt_limit(Some(3)), attempt_limit(Some(9)), attempt_limit(Some(0))), (6, 3, 6, 6));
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
    async fn one_member_per_provider_runs_at_a_time() {
        let r = Arc::new(Registry::default());
        let a = r.try_acquire("/w", "api_a", 6, Some("prov_1")).unwrap();
        assert!(r.busy_with("api_b", Some("prov_1")), "another member of the same provider waits");
        assert!(!r.busy_with("api_b", Some("prov_2")));
        assert!(!r.busy_with("codex", None) && !r.busy("api_b"));
        assert!(r.try_acquire("/w", "api_b", 6, Some("prov_1")).is_none());
        let b = r.try_acquire("/w", "api_c", 6, Some("prov_2")).unwrap();
        assert!(r.try_acquire("/w", "codex", 6, Some("")).is_some(), "no provider, no provider lock");
        drop(a);
        assert!(!r.busy_with("api_b", Some("prov_1")));
        assert!(r.try_acquire("/w", "api_b", 6, Some("prov_1")).is_some());
        drop(b);
    }
}
