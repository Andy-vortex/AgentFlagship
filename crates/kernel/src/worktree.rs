//! Git work trees for worker threads, mirroring the fork's `pty/worktree-manager.ts` and
//! `pty/worktree-queue.ts`.
//!
//! Each thread gets `<data>/worktrees/<sessionId>/<threadId>` on branch `agentoffice/<threadId>`.
//! Every git call goes through the child process layer with a fixed argv, a 15 s limit and
//! `core.fsmonitor=false`; commands that change work-tree metadata (`worktree`, `branch`) run one
//! at a time per common git folder. Setup commands from `.agentoffice.json` run only after the user
//! approved their exact text (consent.rs), without a shell. Nothing outside the worktrees folder is
//! ever removed.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, SystemTime};

use serde_json::Value;

use crate::consent::{self, Command, CommandSet};
use crate::process::{self, Env, Output, Spec};

const GIT_TIME_LIMIT: Duration = Duration::from_secs(15);
const GIT_OUTPUT_BYTES: usize = 10 * 1024 * 1024;
const SETUP_TIME_LIMIT: Duration = Duration::from_secs(30);
const SETUP_COMMANDS: usize = 3;
const STALE_AFTER: Duration = Duration::from_secs(24 * 60 * 60);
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
    let run = || async {
        let mut argv = vec!["-c", "core.fsmonitor=false"];
        argv.extend_from_slice(args);
        let spec = Spec::new("git", argv)
            .cwd(cwd)
            .env(Env::Worker(vec![("GIT_TERMINAL_PROMPT".into(), Some("0".into()))]))
            .time_limit(limit)
            .output(Output::Capture(GIT_OUTPUT_BYTES));
        match process::run(spec).await {
            Ok(done) => Git { ok: done.success() && !done.truncated, stdout: done.stdout.clone(), stderr: done.stderr.clone() },
            Err(error) => Git { ok: false, stdout: String::new(), stderr: error.to_string() },
        }
    };
    if !matches!(args.first(), Some(&"worktree") | Some(&"branch")) {
        return run().await;
    }
    // withWorktreeMetadata: one metadata change at a time per common git folder.
    let common = Box::pin(git_limited(cwd, &["rev-parse", "--path-format=absolute", "--git-common-dir"], limit)).await;
    let Some(key) = common.ok.then(|| common.stdout.trim_end_matches(['\r', '\n']).to_string()) else {
        return run().await;
    };
    let key = std::fs::canonicalize(&key).unwrap_or_else(|_| PathBuf::from(key));
    let lock = {
        static LOCKS: OnceLock<Mutex<HashMap<PathBuf, Arc<tokio::sync::Mutex<()>>>>> = OnceLock::new();
        let mut map = LOCKS.get_or_init(Mutex::default).lock().unwrap_or_else(|p| p.into_inner());
        map.entry(key).or_default().clone()
    };
    let _turn = lock.lock().await;
    run().await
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

/// Work trees under `<data>/worktrees`.
#[derive(Clone)]
pub struct Worktrees {
    base: PathBuf,
}

impl Worktrees {
    pub fn new(data_dir: &Path) -> Worktrees {
        Worktrees { base: data_dir.join("worktrees") }
    }

    pub fn base(&self) -> &Path {
        &self.base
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
        let dir = self.base.join(session_id).join(thread_id);
        let branch = format!("agentoffice/{thread_id}");
        let dir_text = dir.to_string_lossy().to_string();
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
                let _ = std::fs::create_dir_all(&dir);
                dir
            };
            return Ok(Context { workspace_path: workspace.into(), execution_path, ..Context::default() });
        }

        // A leftover from an earlier run is removed first.
        if dir.exists() {
            git(workspace, &["worktree", "remove", "--force", &dir_text]).await;
            if dir.exists() {
                let _ = std::fs::remove_dir_all(&dir);
            }
        }
        git(workspace, &["branch", "-D", &branch]).await;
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
                Err(_) => Value::Null,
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

    /// `cleanupWorktree`. A path outside the worktrees folder is never removed.
    pub async fn cleanup(&self, context: &Context) {
        if !context.is_git_worktree || !is_inside(&context.execution_path, &self.base) {
            return;
        }
        unlink_shared_dirs(context);
        let dir = context.execution_path.to_string_lossy().to_string();
        git(&context.workspace_path, &["worktree", "remove", "--force", &dir]).await;
        if context.execution_path.exists() {
            let _ = std::fs::remove_dir_all(&context.execution_path);
        }
        if let Some(branch) = &context.branch_name {
            git(&context.workspace_path, &["branch", "-D", branch]).await;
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

    /// `cleanupSessionWorktrees`.
    pub async fn cleanup_session(&self, session_id: &str) {
        if session_id.is_empty() || session_id.contains('/') || session_id.contains('\\') || session_id.contains("..") {
            return;
        }
        let dir = self.base.join(session_id);
        if !is_inside(&dir, &self.base) || !dir.is_dir() {
            return;
        }
        if let Ok(entries) = std::fs::read_dir(&dir) {
            for thread in entries.flatten().map(|e| e.path()).filter(|p| p.is_dir()) {
                if thread.join(".git").exists() {
                    let text = thread.to_string_lossy().to_string();
                    git(&thread, &["worktree", "remove", "--force", &text]).await;
                }
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `pruneStaleWorktrees`: removes stray files, empty session folders and the folders of
    /// sessions that no longer exist (or, without a list, untouched for a day).
    pub async fn prune_stale(&self, active: Option<&[String]>) -> usize {
        let Ok(entries) = std::fs::read_dir(&self.base) else { return 0 };
        let mut removed = 0;
        for entry in entries.flatten() {
            let target = entry.path();
            if !is_inside(&target, &self.base) {
                continue;
            }
            let name = entry.file_name().to_string_lossy().to_string();
            if !entry.file_type().is_ok_and(|t| t.is_dir()) {
                let _ = std::fs::remove_file(&target);
                removed += 1;
                continue;
            }
            if std::fs::read_dir(&target).map(|mut d| d.next().is_none()).unwrap_or(true) {
                let _ = std::fs::remove_dir_all(&target);
                removed += 1;
                continue;
            }
            let is_active = active.is_some_and(|ids| ids.contains(&name));
            if is_active {
                continue;
            }
            let old = entry
                .metadata()
                .and_then(|m| m.modified())
                .ok()
                .and_then(|t| SystemTime::now().duration_since(t).ok())
                .is_some_and(|age| age > STALE_AFTER);
            if active.is_some() || old {
                self.cleanup_session(&name).await;
                removed += 1;
            }
        }
        removed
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
async fn run_setup_commands(dir: &Path, commands: &[Command]) -> Vec<String> {
    let mut notes = Vec::new();
    for Command { command, .. } in commands {
        let argv = match setup_argv(command) {
            Ok(argv) => argv,
            Err(why) => {
                notes.push(format!("setup failed ({}): {why}", clip(command, 40)));
                continue;
            }
        };
        let spec = Spec::new(argv[0].clone(), argv[1..].iter().cloned())
            .cwd(dir)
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
mod tests {
    use super::*;
    use crate::util::test_dir;
    use serde_json::json;

    async fn repo(label: &str) -> crate::util::TestDir {
        let dir = test_dir(label);
        for args in [
            vec!["init", "-q", "-b", "main"],
            vec!["config", "user.email", "test@example.invalid"],
            vec!["config", "user.name", "Test"],
            vec!["config", "commit.gpgsign", "false"],
        ] {
            assert!(git(&dir, &args).await.ok);
        }
        std::fs::write(dir.join("a.txt"), "a\n").unwrap();
        assert!(git(&dir, &["add", "a.txt"]).await.ok);
        let c = git(&dir, &["commit", "-q", "-m", "first"]).await;
        assert!(c.ok, "{c:?}");
        dir
    }

    /// The database thread and the folder it lives in (removed when the test ends).
    fn db(label: &str) -> (crate::db::Db, crate::util::TestDir) {
        let dir = test_dir(label);
        (crate::db::Db::start(crate::db::open_database(&dir).unwrap().conn), dir)
    }

    #[test]
    fn ids_and_setup_commands_are_checked() {
        assert!(valid_id("t-1_A"));
        for bad in ["", "..", "a/b", "a\\b", "a b", "ü"] {
            assert!(!valid_id(bad), "{bad}");
        }
        assert_eq!(setup_argv("npm ci --prefer-offline").unwrap(), ["npm", "ci", "--prefer-offline"]);
        assert_eq!(setup_argv("node \"a b.js\"").unwrap(), ["node", "a b.js"]);
        for shell in ["a && b", "a | b", "a > f", "echo $HOME", "a; b", "`x`", "rm *"] {
            assert!(setup_argv(shell).is_err(), "{shell}");
        }
        let config = json!({ "worktree": { "setupCommands": [" a ", "", "b", "c"] } });
        assert_eq!(
            setup_commands(&config).iter().map(|c| (c.name.as_str(), c.command.as_str())).collect::<Vec<_>>(),
            [("setup 1", "a"), ("setup 3", "b")]
        );
    }

    #[test]
    fn shared_folders_never_leave_the_workspace() {
        let ws = test_dir("wt-shared");
        for d in ["node_modules", "packages/x/node_modules", ".git/hooks", "custom"] {
            std::fs::create_dir_all(ws.join(d)).unwrap();
        }
        let found = shared_dir_candidates(&ws, &json!(["custom", "../outside", "/abs", ".git", ".git/hooks", "missing"]));
        assert_eq!(found, ["node_modules", "packages/x/node_modules", "custom"]);
    }

    #[tokio::test]
    async fn a_thread_gets_its_own_branch_and_folder_and_cleanup_removes_both() {
        let ws = repo("wt-repo").await;
        let data_dir = test_dir("wt-data");
        let worktrees = Worktrees::new(&data_dir);
        let (db, _db_dir) = db("wt-db1");
        std::fs::create_dir_all(ws.join("node_modules")).unwrap();
        let context = worktrees.prepare(&db, &ws, "s1", "t1", None).await.unwrap();
        assert!(context.is_git_worktree);
        assert_eq!(context.execution_path, worktrees.base().join("s1").join("t1"));
        assert_eq!(context.branch_name.as_deref(), Some("agentoffice/t1"));
        assert!(context.execution_path.join("a.txt").exists());
        assert_eq!(context.shared_links, ["node_modules"]);
        assert_eq!(worktrees.list("s1"), std::slice::from_ref(&context.execution_path));
        // The shared link is excluded, so the work tree looks clean to git.
        assert_eq!(git(&context.execution_path, &["status", "--porcelain"]).await.stdout, "");

        // A leftover is replaced when the same thread prepares again.
        let again = worktrees.prepare(&db, &ws, "s1", "t1", None).await.unwrap();
        assert_eq!(again.execution_path, context.execution_path);

        worktrees.cleanup(&again).await;
        assert!(!again.execution_path.exists());
        assert!(ws.join("node_modules").is_dir(), "the shared source stays");
        assert!(!git(&ws, &["rev-parse", "--verify", "agentoffice/t1"]).await.ok, "branch removed");
        db.close();
    }

    #[tokio::test]
    async fn unsafe_ids_paths_and_bases_are_refused() {
        let ws = repo("wt-repo2").await;
        let data_dir = test_dir("wt-data2");
        let worktrees = Worktrees::new(&data_dir);
        let (db, _db_dir) = db("wt-db2");
        assert_eq!(worktrees.prepare(&db, &ws, "s1", "../x", None).await, Err(WorktreeError::InvalidId));
        assert!(matches!(worktrees.prepare(&db, &ws, "s1", "t1", Some("--output=/tmp/x")).await, Err(WorktreeError::BadBase(_))));
        let based = worktrees.prepare(&db, &ws, "s1", "t2", Some("HEAD")).await.unwrap();
        assert_eq!(based.base_commit.as_deref().map(str::len), Some(40));
        assert_eq!(worktrees.prepare(&db, &ws, "s1", "t2", Some("HEAD")).await, Err(WorktreeError::Exists));

        // A context pointing outside the worktrees folder is never removed.
        let outside = Context { is_git_worktree: true, workspace_path: ws.clone(), execution_path: ws.clone(), ..Context::default() };
        worktrees.cleanup(&outside).await;
        assert!(ws.join("a.txt").exists());
        worktrees.cleanup_session("..").await;
        assert!(worktrees.base().exists());
        worktrees.cleanup_session("s1").await;
        assert!(!worktrees.base().join("s1").exists());
        db.close();
    }

    #[tokio::test]
    async fn setup_commands_wait_for_approval_of_their_exact_text() {
        let ws = repo("wt-repo3").await;
        std::fs::write(ws.join(".agentoffice.json"), r#"{"worktree":{"setupCommands":["git config --local agentoffice.setup ran"]}}"#)
            .unwrap();
        let data_dir = test_dir("wt-data3");
        let worktrees = Worktrees::new(&data_dir);
        let (db, _db_dir) = db("wt-db3");
        let refused = worktrees.prepare(&db, &ws, "s1", "t1", None).await;
        let Err(WorktreeError::NotApproved { request, refused: false }) = refused else { panic!("{refused:?}") };
        assert!(!worktrees.base().join("s1").join("t1").exists(), "removed again");
        let (id, hash) = (request["id"].as_str().unwrap().to_string(), request["contentHash"].as_str().unwrap().to_string());
        db.call(move |conn| consent::decide(conn, &id, true, &hash)).await.unwrap();
        let context = worktrees.prepare(&db, &ws, "s1", "t1", None).await.unwrap();
        assert!(context.setup_notes[0].starts_with("setup OK"), "{:?}", context.setup_notes);
        assert_eq!(git(&context.execution_path, &["config", "--get", "agentoffice.setup"]).await.stdout.trim(), "ran");
        worktrees.cleanup(&context).await;
        db.close();
    }

    #[tokio::test]
    async fn prune_removes_folders_of_sessions_that_are_gone() {
        let data = test_dir("wt-prune");
        let worktrees = Worktrees::new(&data);
        std::fs::create_dir_all(worktrees.base().join("gone").join("t1")).unwrap();
        std::fs::create_dir_all(worktrees.base().join("kept").join("t1")).unwrap();
        std::fs::create_dir_all(worktrees.base().join("empty")).unwrap();
        std::fs::write(worktrees.base().join("stray.txt"), "x").unwrap();
        let removed = worktrees.prune_stale(Some(&["kept".to_string()])).await;
        assert_eq!(removed, 3);
        assert!(worktrees.base().join("kept").join("t1").exists());
        assert!(!worktrees.base().join("gone").exists());
    }
}
