//! Git work trees for worker threads, mirroring the fork's `pty/worktree-manager.ts` and
//! `pty/worktree-queue.ts`.
//!
//! Each thread gets `<data>/worktrees/<sessionId>/<threadId>` on branch `agentoffice/<threadId>`.
//! Every git call goes through the child process layer with a fixed argv, a 15 s limit and
//! `core.fsmonitor=false`; commands that change work-tree metadata (`worktree`, `branch`, `update-ref`) run one
//! at a time per common git folder. Setup commands from `.agentoffice.json` run only after the user
//! approved their exact text (consent.rs), without a shell. Nothing outside the worktrees folder is
//! ever removed.
//!
//! A run removes the work trees it made itself when it is through with them ([`Worktrees::cleanup`]). What is left over
//! of others goes only when the user says so (`worktree_removing.rs`).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use serde_json::{Value, json};

use crate::consent::{self, Command, CommandSet};
use crate::logging;
use crate::process::{self, Env, Output, Spec};
use crate::routes::confirmed::Confirmed;
use crate::worktree_quarantine::{Quarantine, Target};

#[path = "worktree_disk.rs"]
mod disk;
#[path = "worktree_leftovers.rs"]
pub(crate) mod leftovers;
#[path = "worktree_list.rs"]
pub(crate) mod list;
#[path = "worktree_removing.rs"]
pub(crate) mod removing;
#[path = "worktree_unused.rs"]
pub(crate) mod unused;

use leftovers::{Kept, Whereabouts};

pub(crate) const GIT_TIME_LIMIT: Duration = Duration::from_secs(15);
const GIT_OUTPUT_BYTES: usize = 10 * 1024 * 1024;
const SETUP_TIME_LIMIT: Duration = Duration::from_secs(30);
const SETUP_COMMANDS: usize = 3;
/// Folders tried per thread: `<thread>`, then `<thread>-r2` … (TS `MAX_SLOT_CANDIDATES`).
const MAX_SLOTS: usize = 50;
const DEFAULT_SHARED_PATTERNS: &[&str] =
    &["node_modules", "packages/*/node_modules", "apps/*/node_modules", ".venv", ".turbo", ".next/cache"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Git {
    pub ok: bool,
    pub stdout: String,
    pub stderr: String,
}

/// One git command in `cwd`; never through a shell, never prompting.
pub async fn git(cwd: &Path, args: &[&str]) -> Git {
    git_limited(cwd, args, GIT_TIME_LIMIT).await
}

/// [`git`] with another time limit (managed-run integration waits 30 s, as in TypeScript).
pub async fn git_limited(cwd: &Path, args: &[&str], limit: Duration) -> Git {
    git_with_env(cwd, args, limit, &[]).await
}

/// [`git_limited`] with these variables set, whatever the kernel's own environment has.
/// The variables of `process::git::LOCAL_VARS` cannot be set this way; they are always removed.
pub async fn git_with_env(cwd: &Path, args: &[&str], limit: Duration, vars: &[(&str, &str)]) -> Git {
    if !matches!(args.first(), Some(&"worktree") | Some(&"branch") | Some(&"update-ref")) {
        return run_git(cwd, args, limit, vars).await;
    }
    let lock = metadata_lock(cwd, limit).await;
    let _turn = match &lock {
        Some(lock) => Some(lock.lock().await),
        None => None,
    };
    run_git(cwd, args, limit, vars).await
}

fn git_spec(cwd: &Path, args: &[&str], limit: Duration, vars: &[(&str, &str)]) -> Spec {
    #[cfg(test)]
    started::note(cwd, args);
    let mut argv = vec!["-c", "core.fsmonitor=false"];
    argv.extend_from_slice(args);
    let mut env = vec![("GIT_TERMINAL_PROMPT".to_string(), Some("0".to_string()))];
    env.extend(vars.iter().map(|(name, value)| (name.to_string(), Some(value.to_string()))));
    process::git::spec(argv, Env::Worker(env)).cwd(cwd).time_limit(limit).output(Output::Capture(GIT_OUTPUT_BYTES))
}

/// The git commands a test's own task starts, in order.
#[cfg(test)]
pub(crate) mod started {
    use std::cell::RefCell;
    use std::path::{Path, PathBuf};

    pub(crate) type Started = Vec<(PathBuf, Vec<String>)>;

    thread_local!(static LOG: RefCell<Option<Started>> = const { RefCell::new(None) });

    pub(super) fn note(cwd: &Path, args: &[&str]) {
        let command = || (cwd.to_path_buf(), args.iter().map(|a| a.to_string()).collect());
        LOG.with_borrow_mut(|log| log.iter_mut().for_each(|l| l.push(command())));
    }

    /// What `work` answers and the commands it started. Awaited by the test itself, it stays on one thread.
    pub(crate) async fn during<T>(work: impl Future<Output = T>) -> (T, Started) {
        LOG.set(Some(vec![]));
        let answer = work.await;
        (answer, LOG.take().unwrap_or_default())
    }
}

async fn run_git(cwd: &Path, args: &[&str], limit: Duration, vars: &[(&str, &str)]) -> Git {
    match process::run(git_spec(cwd, args, limit, vars)).await {
        Ok(done) => Git { ok: done.success() && !done.truncated, stdout: done.stdout.clone(), stderr: done.stderr.clone() },
        Err(error) => Git { ok: false, stdout: String::new(), stderr: error.to_string() },
    }
}

/// One git command that reads `input` to its end, with these variables set; its output goes to `sink`
/// undecoded, or is kept as text without one. Not for the commands of the metadata queue.
pub async fn git_fed(
    cwd: &Path,
    args: &[&str],
    limit: Duration,
    vars: &[(&str, &str)],
    input: &[u8],
    sink: Option<process::ByteSink>,
) -> Git {
    let output = sink.map_or(Output::Capture(GIT_OUTPUT_BYTES), Output::Bytes);
    let failed = |error: String| Git { ok: false, stdout: String::new(), stderr: error };
    let running = match process::spawn_async(git_spec(cwd, args, limit, vars).output(output).with_stdin()).await {
        Ok(running) => running,
        Err(error) => return failed(error.to_string()),
    };
    // The output is read meanwhile, so neither side waits for the other.
    let fed = running.write(input).await;
    running.close_input().await;
    let done = running.wait().await;
    let ok = fed && done.success() && !done.truncated;
    Git { ok, stdout: done.stdout.clone(), stderr: done.stderr.clone() }
}

/// withWorktreeMetadata: one metadata change at a time per common git folder.
async fn metadata_lock(cwd: &Path, limit: Duration) -> Option<Arc<tokio::sync::Mutex<()>>> {
    let common = run_git(cwd, &["rev-parse", "--path-format=absolute", "--git-common-dir"], limit, &[]).await;
    let key = common.ok.then(|| common.stdout.trim_end_matches(['\r', '\n']).to_string())?;
    let key = std::fs::canonicalize(&key).unwrap_or_else(|_| PathBuf::from(key));
    static LOCKS: OnceLock<Mutex<HashMap<PathBuf, Arc<tokio::sync::Mutex<()>>>>> = OnceLock::new();
    let mut map = LOCKS.get_or_init(Mutex::default).lock().unwrap_or_else(|p| p.into_inner());
    Some(map.entry(key).or_default().clone())
}

/// Delete a local branch the kernel created, without `git branch -D`: that command always
/// rewrites `.git/config` (lock and rename) to drop `branch.<name>.*`, even when there is none,
/// and on Windows a git process reading the shared config from another work tree at that moment
/// fails with "Permission denied". The kernel writes no config for its branches.
/// Like `branch -D`, a branch that a registered work tree uses is refused. With `expected_sha`,
/// git deletes the branch only while it still points there; without it, a missing branch is no
/// error. Runs in the metadata queue of the common git folder.
pub async fn delete_branch(cwd: &Path, branch: &str, expected_sha: Option<&str>, limit: Duration) -> Git {
    let reference = format!("refs/heads/{branch}");
    let lock = metadata_lock(cwd, limit).await;
    let _turn = match &lock {
        Some(lock) => Some(lock.lock().await),
        None => None,
    };
    let list = run_git(cwd, &["worktree", "list", "--porcelain", "-z"], limit, &[]).await;
    if !list.ok {
        return list;
    }
    let used = format!("branch {reference}");
    if list.stdout.split('\0').any(|entry| entry == used) {
        let stderr = format!("error: cannot delete branch '{branch}' used by a worktree");
        return Git { ok: false, stdout: String::new(), stderr };
    }
    let mut args = vec!["update-ref", "-d", "--end-of-options", reference.as_str()];
    args.extend(expected_sha);
    run_git(cwd, &args, limit, &[]).await
}

/// `WorktreeContext`.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Context {
    pub is_git_worktree: bool,
    pub workspace_path: PathBuf,
    pub execution_path: PathBuf,
    pub branch_name: Option<String>,
    pub base_commit: Option<String>,
    pub shared_links: Vec<String>,
    pub setup_notes: Vec<String>,
}

#[derive(Debug, PartialEq)]
pub enum WorktreeError {
    InvalidId,
    NotGit,
    BadBase(String),
    Exists,
    Create(String),
    /// `WorkspaceCommandsNotApprovedError`: the work tree was removed again.
    NotApproved {
        request: Value,
        refused: bool,
    },
    /// The setup commands could not be checked (for example a hidden character in them); the
    /// reason is shown as it is and the work tree was removed again.
    CommandCheck(String),
    /// Every folder of the thread is quarantined or in use.
    NoSlot,
}

impl std::fmt::Display for WorktreeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            WorktreeError::InvalidId => write!(f, "Invalid Git worktree session or thread identifier"),
            WorktreeError::NotGit => write!(f, "An explicit base ref requires a Git worktree with a valid HEAD"),
            WorktreeError::BadBase(e) => write!(f, "Invalid Git worktree base ref: {e}"),
            WorktreeError::Exists => write!(f, "The managed Git worktree already exists"),
            WorktreeError::Create(e) => write!(f, "Cannot create Git worktree from the explicit base: {e}"),
            WorktreeError::NotApproved { refused: true, .. } => write!(f, "你之前选择了不执行这个工作区的初始化命令，本次没有执行"),
            WorktreeError::NotApproved { refused: false, .. } => write!(f, "这个工作区的初始化命令需要你确认后才会执行，本次没有执行"),
            WorktreeError::CommandCheck(reason) => write!(f, "{reason}"),
            WorktreeError::NoSlot => write!(f, "同一线程的工作树目录均处于隔离中"),
        }
    }
}

/// Session and thread ids become folder and branch names, so only `[A-Za-z0-9_-]+` is accepted.
pub fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// `setupCommandList`: the first three non-empty entries, named `setup 1..3`.
fn setup_commands(config: &Value) -> Vec<Command> {
    let Some(list) = config["worktree"]["setupCommands"].as_array() else { return Vec::new() };
    list.iter()
        .take(SETUP_COMMANDS)
        .enumerate()
        .filter_map(|(i, raw)| {
            let command = raw.as_str().map(str::trim).unwrap_or_default();
            (!command.is_empty()).then(|| Command { name: format!("setup {}", i + 1), command: command.to_string() })
        })
        .collect()
}

/// Splits an approved setup command into argv. Text that needs a shell (pipes, redirection,
/// chaining, substitution, variables) is refused: the kernel never starts a shell.
pub fn setup_argv(command: &str) -> Result<Vec<String>, &'static str> {
    if command.chars().any(|c| "|&;<>()`$\n\r*?~".contains(c)) {
        return Err("needs a shell");
    }
    match shell_words::split(command) {
        Ok(words) if !words.is_empty() => Ok(words),
        _ => Err("cannot be split into arguments"),
    }
}

fn read_config(workspace: &Path) -> Value {
    std::fs::read_to_string(workspace.join(".agentoffice.json"))
        .ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .filter(Value::is_object)
        .unwrap_or(Value::Null)
}

/// `expandSharedDirCandidates`: existing folders inside the workspace, never `.git`, never above it.
fn shared_dir_candidates(workspace: &Path, custom: &Value) -> Vec<String> {
    let mut found: Vec<String> = Vec::new();
    let mut add = |rel: &str| {
        let clean = rel.trim().replace('\\', "/");
        let clean = clean.trim_matches('/');
        if clean.is_empty() || clean == "." || clean == ".git" || clean.starts_with(".git/") {
            return;
        }
        if Path::new(clean).is_absolute() || clean.split('/').any(|p| p == "..") || clean.contains(':') {
            return;
        }
        if workspace.join(clean).is_dir() && !found.iter().any(|f| f == clean) {
            found.push(clean.to_string());
        }
    };
    for pattern in DEFAULT_SHARED_PATTERNS {
        match pattern.split_once("/*/") {
            None => add(pattern),
            Some((parent, rest)) => {
                let Ok(entries) = std::fs::read_dir(workspace.join(parent)) else { continue };
                let mut names: Vec<String> = entries
                    .flatten()
                    .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
                    .map(|e| e.file_name().to_string_lossy().to_string())
                    .collect();
                names.sort();
                for name in names {
                    add(&format!("{parent}/{name}/{rest}"));
                }
            }
        }
    }
    for raw in custom.as_array().into_iter().flatten().filter_map(Value::as_str) {
        add(raw);
    }
    found
}

#[cfg(unix)]
fn symlink_dir(src: &Path, dst: &Path) -> std::io::Result<()> {
    std::os::unix::fs::symlink(src, dst)
}

#[cfg(windows)]
fn symlink_dir(src: &Path, dst: &Path) -> std::io::Result<()> {
    std::os::windows::fs::symlink_dir(src, dst)
}

fn is_inside(child: &Path, parent: &Path) -> bool {
    child != parent && child.starts_with(parent) && !child.components().any(|c| matches!(c, std::path::Component::ParentDir))
}

/// What is there still after [`Worktrees::cleanup_session`], and why.
#[derive(Debug, Default, PartialEq)]
pub struct Cleaned {
    /// Folders that were not deleted, or not all of them; or the conversation's, when it could not be looked into.
    pub stay: Vec<Kept>,
    /// Folders that are gone, and whose registration in the project is there still, or may be.
    pub still_registered: Vec<Kept>,
}

/// Work trees under `<data>/worktrees`, with the quarantine list they respect
/// (`worktree_quarantine.rs`).
#[derive(Clone)]
pub struct Worktrees {
    base: PathBuf,
    quarantine: Quarantine,
}

impl Worktrees {
    /// Uses the process-wide quarantine list.
    #[cfg(not(test))]
    pub fn new(data_dir: &Path) -> Worktrees {
        Worktrees::with_quarantine(data_dir, Quarantine::global())
    }

    /// Uses a per-data-dir memory quarantine list in unit tests so concurrent tests with distinct
    /// data directories do not share [`Quarantine::global`].
    #[cfg(test)]
    pub fn new(data_dir: &Path) -> Worktrees {
        Worktrees::with_quarantine(data_dir, Quarantine::for_data_dir_for_test(data_dir))
    }

    pub fn with_quarantine(data_dir: &Path, quarantine: Quarantine) -> Worktrees {
        Worktrees { base: data_dir.join("worktrees"), quarantine }
    }

    pub fn base(&self) -> &Path {
        &self.base
    }

    pub fn quarantine_list(&self) -> &Quarantine {
        &self.quarantine
    }

    /// TS `pickSlot`: the first of `<thread>`, `<thread>-r2` … `<thread>-r50` that is neither
    /// quarantined nor in use (a folder found in use is quarantined on the way). With `empty` it is also one that
    /// nothing is left of, neither folder nor branch: nobody said that it may go.
    async fn pick_slot(
        &self,
        workspace: &Path,
        session_id: &str,
        thread_id: &str,
        empty: bool,
    ) -> Result<(PathBuf, String), WorktreeError> {
        for slot in 1..=MAX_SLOTS {
            let id = if slot == 1 { thread_id.to_string() } else { format!("{thread_id}-r{slot}") };
            let dir = self.base.join(session_id).join(&id);
            let branch = format!("agentoffice/{id}");
            if self.is_quarantined(&dir).await {
                continue;
            }
            if dir.symlink_metadata().is_ok() {
                let target = Target {
                    path: dir.clone(),
                    workspace_path: workspace.into(),
                    branch_name: Some(branch.clone()),
                    thread_id: Some(thread_id.into()),
                };
                if self.guard(&target, "准备").await || empty {
                    continue;
                }
            }
            if empty && git(workspace, &["show-ref", "--verify", "--quiet", &format!("refs/heads/{branch}")]).await.ok {
                continue;
            }
            return Ok((dir, branch));
        }
        Err(WorktreeError::NoSlot)
    }

    /// `isGitRepoWithHead`.
    pub async fn is_git_repo_with_head(&self, path: &Path) -> bool {
        if !path.exists() {
            return false;
        }
        let inside = git(path, &["rev-parse", "--is-inside-work-tree"]).await;
        inside.ok && inside.stdout.trim() == "true" && git(path, &["rev-parse", "--verify", "HEAD"]).await.ok
    }

    /// `prepareWorktree`. With `base_ref` the work tree starts at that commit and gets neither
    /// shared folders nor setup commands (managed runs).
    pub async fn prepare(
        &self,
        db: &crate::db::Db,
        workspace: &Path,
        session_id: &str,
        thread_id: &str,
        base_ref: Option<&str>,
    ) -> Result<Context, WorktreeError> {
        if !valid_id(session_id) || !valid_id(thread_id) {
            return Err(WorktreeError::InvalidId);
        }
        if let Some(base_ref) = base_ref {
            if !self.is_git_repo_with_head(workspace).await {
                return Err(WorktreeError::NotGit);
            }
            let spec = format!("{base_ref}^{{commit}}");
            let base = git(workspace, &["rev-parse", "--verify", "--end-of-options", &spec]).await;
            if !base.ok {
                return Err(WorktreeError::BadBase(base.stderr.trim().to_string()));
            }
            let commit = base.stdout.trim().to_string();
            let (dir, branch) = self.pick_slot(workspace, session_id, thread_id, false).await?;
            let dir_text = dir.to_string_lossy().to_string();
            if dir.exists() {
                return Err(WorktreeError::Exists);
            }
            let _ = std::fs::create_dir_all(self.base.join(session_id));
            let added = git(workspace, &["worktree", "add", "-b", &branch, &dir_text, &commit]).await;
            if !added.ok {
                return Err(WorktreeError::Create(added.stderr.trim().to_string()));
            }
            return Ok(Context {
                is_git_worktree: true,
                workspace_path: workspace.into(),
                execution_path: dir,
                branch_name: Some(branch),
                base_commit: Some(commit),
                ..Context::default()
            });
        }

        if !self.is_git_repo_with_head(workspace).await {
            let execution_path = if workspace.exists() {
                workspace.to_path_buf()
            } else {
                let (dir, _) = self.pick_slot(workspace, session_id, thread_id, false).await?;
                let _ = std::fs::create_dir_all(&dir);
                dir
            };
            return Ok(Context { workspace_path: workspace.into(), execution_path, ..Context::default() });
        }

        let (dir, branch) = self.pick_slot(workspace, session_id, thread_id, true).await?;
        let dir_text = dir.to_string_lossy().to_string();
        let _ = std::fs::create_dir_all(self.base.join(session_id));
        let added = git(workspace, &["worktree", "add", "-b", &branch, &dir_text, "HEAD"]).await;
        if !added.ok || !dir.exists() {
            // As in the TypeScript kernel: fall back to the workspace itself.
            return Ok(Context { workspace_path: workspace.into(), execution_path: workspace.into(), ..Context::default() });
        }
        let mut context = Context {
            is_git_worktree: true,
            workspace_path: workspace.into(),
            execution_path: dir.clone(),
            branch_name: Some(branch),
            ..Context::default()
        };
        let config = read_config(workspace);
        let commands = setup_commands(&config);
        if !commands.is_empty() {
            let set = CommandSet {
                workspace_key: workspace.to_string_lossy().to_string(),
                source: ".agentoffice.json".into(),
                origin: ".agentoffice.json 里的 worktree.setupCommands".into(),
                commands: commands.clone(),
            };
            let request = match db.call(move |conn| consent::check_commands(conn, &set)).await {
                Ok(request) => request,
                Err(error) => {
                    // The reason (a hidden character, an unreadable database) is what the user
                    // needs to see; it is not a missing approval.
                    self.cleanup(&context).await;
                    return Err(WorktreeError::CommandCheck(error.message));
                }
            };
            if request["status"] != "approved" {
                self.cleanup(&context).await;
                return Err(WorktreeError::NotApproved { refused: request["status"] == "refused", request });
            }
        }
        context.shared_links = self.link_shared_dirs(workspace, &dir, &config["worktree"]["sharedDirs"]).await;
        context.setup_notes = run_setup_commands(&dir, &commands).await;
        Ok(context)
    }

    async fn link_shared_dirs(&self, workspace: &Path, worktree: &Path, custom: &Value) -> Vec<String> {
        let mut linked = Vec::new();
        for rel in shared_dir_candidates(workspace, custom) {
            let dst = worktree.join(&rel);
            if !is_inside(&dst, worktree) || dst.symlink_metadata().is_ok() {
                continue;
            }
            if let Some(parent) = dst.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            // Missing rights or no symlink support: the folder is simply not shared.
            if symlink_dir(&workspace.join(&rel), &dst).is_ok() {
                linked.push(rel);
            }
        }
        if !linked.is_empty() {
            append_to_exclude(worktree, &linked).await;
        }
        linked
    }

    /// `cleanupWorktree`. A path outside the worktrees folder is never removed; a quarantined
    /// folder is left as it is, and one still in use (or that cannot be checked) is quarantined
    /// and left too, with its branch.
    pub async fn cleanup(&self, context: &Context) {
        if !context.is_git_worktree || !is_inside(&context.execution_path, &self.base) {
            return;
        }
        let target = Target {
            path: context.execution_path.clone(),
            workspace_path: context.workspace_path.clone(),
            branch_name: context.branch_name.clone(),
            thread_id: None,
        };
        if self.guard(&target, "清理").await {
            return;
        }
        unlink_shared_dirs(context);
        let dir = context.execution_path.to_string_lossy().to_string();
        git(&context.workspace_path, &["worktree", "remove", "--force", &dir]).await;
        if context.execution_path.exists() {
            let _ = std::fs::remove_dir_all(&context.execution_path);
        }
        if let Some(branch) = &context.branch_name {
            delete_branch(&context.workspace_path, branch, None, GIT_TIME_LIMIT).await;
        }
    }

    /// Thread folders of a session that hold a work tree.
    pub fn list(&self, session_id: &str) -> Vec<PathBuf> {
        if !valid_id(session_id) {
            return Vec::new();
        }
        let Ok(entries) = std::fs::read_dir(self.base.join(session_id)) else { return Vec::new() };
        let mut found: Vec<PathBuf> = entries.flatten().map(|e| e.path()).filter(|p| p.is_dir() && p.join(".git").exists()).collect();
        found.sort();
        found
    }

    /// `cleanupSessionWorktrees`: the user deleted the conversation, and whatever is in its folders goes with it. What is
    /// quarantined or in use stays, and so does what could not be deleted: the answer and the log say which and why.
    pub async fn cleanup_session(&self, session_id: &str, yes: &Confirmed) -> Cleaned {
        let (dir, mut cleaned) = (self.base.join(session_id), Cleaned::default());
        if !valid_id(session_id) {
            return cleaned;
        }
        let entries = match leftovers::whereabouts(&dir) {
            // A link in its place is not looked behind.
            Whereabouts::Here if !dir.symlink_metadata().is_ok_and(|m| m.is_dir()) => Err("它是一个文件或联接，没有动它".to_string()),
            Whereabouts::Here => std::fs::read_dir(&dir)
                .and_then(|all| all.map(|entry| entry.map(|entry| entry.path())).collect::<Result<Vec<_>, _>>())
                .map_err(|e| format!("有的内容读不了：{e}")),
            Whereabouts::Gone | Whereabouts::As(_) => return cleaned,
            Whereabouts::Unknown(why) => Err(why),
        };
        let entries = entries.unwrap_or_else(|why| {
            logging::warn("WORKTREE", "对话的成员工作目录没有删", json!({ "path": dir.to_string_lossy(), "why": why }));
            cleaned.stay.push(Kept { path: dir.clone(), why });
            Vec::new()
        });
        for path in entries {
            let repository = crate::worktree_quarantine::owning_repository(&path);
            let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            let target = Target {
                path: path.clone(),
                workspace_path: repository.clone().unwrap_or_else(|| path.clone()),
                branch_name: repository.is_some().then(|| format!("agentoffice/{name}")),
                thread_id: None,
            };
            // One that a stop left under another name is on that list by its own.
            let plain = path.with_file_name(leftovers::plain_name(&name));
            if path.is_dir() && (self.is_quarantined(&plain).await || self.guard(&target, "清理").await) {
                cleaned.stay.push(Kept { path, why: "它在隔离清单里，或者有程序正在用它".into() });
                continue;
            }
            match self.remove(&leftovers::Item { path: path.clone(), repository, registration: None }, yes).await {
                Ok(None) => {}
                Ok(Some(why)) => cleaned.still_registered.push(Kept { path, why }),
                Err(why) => cleaned.stay.push(Kept { path, why }),
            }
        }
        // Only when it is empty.
        let _ = std::fs::remove_dir(&dir);
        cleaned
    }
}

async fn append_to_exclude(worktree: &Path, rels: &[String]) {
    let res = git(worktree, &["rev-parse", "--git-path", "info/exclude"]).await;
    let path = res.stdout.trim();
    if !res.ok || path.is_empty() {
        return;
    }
    let exclude = worktree.join(path);
    if let Some(parent) = exclude.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let existing = std::fs::read_to_string(&exclude).unwrap_or_default();
    let lines: Vec<&str> = existing.lines().map(str::trim).collect();
    let additions: Vec<String> = rels
        .iter()
        .filter(|rel| !lines.contains(&rel.as_str()) && !lines.contains(&format!("/{rel}").as_str()))
        .map(|rel| format!("/{rel}"))
        .collect();
    if additions.is_empty() {
        return;
    }
    let prefix = if !existing.is_empty() && !existing.ends_with('\n') { "\n" } else { "" };
    let _ = std::fs::write(&exclude, format!("{existing}{prefix}{}\n", additions.join("\n")));
}

fn unlink_shared_dirs(context: &Context) {
    for rel in &context.shared_links {
        let target = context.execution_path.join(rel);
        if is_inside(&target, &context.execution_path) && target.symlink_metadata().is_ok_and(|m| m.file_type().is_symlink()) {
            // A directory symlink is removed with remove_dir on Windows and remove_file elsewhere.
            if std::fs::remove_file(&target).is_err() {
                let _ = std::fs::remove_dir(&target);
            }
        }
    }
}

fn clip(text: &str, max: usize) -> String {
    text.chars().take(max).collect()
}

/// `runSetupCommands`, without a shell: one note per command.
pub(crate) async fn run_setup_commands(dir: &Path, commands: &[Command]) -> Vec<String> {
    let mut notes = Vec::new();
    for Command { command, .. } in commands {
        let argv = match setup_argv(command) {
            Ok(argv) => argv,
            Err(why) => {
                notes.push(format!("setup failed ({}): {why}", clip(command, 40)));
                continue;
            }
        };
        // A setup command may be git itself or start it (`git submodule update`, an npm script).
        let spec = Spec::new(argv[0].clone(), argv[1..].iter().cloned())
            .cwd(dir)
            .env(process::git::without_local_vars(Env::Worker(Vec::new())))
            .time_limit(SETUP_TIME_LIMIT)
            .output(Output::Capture(1024 * 1024));
        let note = match process::run(spec).await {
            Ok(done) if done.success() => format!("setup OK: {}", clip(command, 60)),
            Ok(done) if done.timed_out => format!("setup failed ({}): {}", clip(command, 40), "timed out"),
            Ok(done) => format!(
                "setup failed ({}): {}",
                clip(command, 40),
                clip(&format!("exit code {:?}: {}", done.code, done.stderr.trim()), 100)
            ),
            Err(error) => format!("setup failed ({}): {}", clip(command, 40), clip(&error.to_string(), 100)),
        };
        notes.push(note);
    }
    notes
}

#[cfg(test)]
#[path = "worktree_tests.rs"]
mod tests;
