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

use serde_json::Value;

use crate::consent::{self, Command, CommandSet};
use crate::process::{self, Env, Output, Spec};
use crate::worktree_quarantine::{Quarantine, Target};

#[path = "worktree_answers.rs"]
pub mod answers;
#[path = "worktree_deleting.rs"]
pub(crate) mod deleting;
#[path = "worktree_disk.rs"]
mod disk;
#[path = "worktree_gate.rs"]
mod gate;
#[path = "worktree_leftovers.rs"]
pub(crate) mod leftovers;
#[path = "worktree_list.rs"]
pub(crate) mod list;
#[path = "worktree_removing.rs"]
pub(crate) mod removing;
#[path = "worktree_unused.rs"]
pub(crate) mod unused;

pub use answers::{Answers, NoAnswer, Place, WorkTree};
pub use gate::{Registered, before, registered_below};
use leftovers::Kept;

/// [`gate::registers`].
pub fn registers(root: &Path) -> bool {
    gate::registers(root)
}

pub(crate) const GIT_TIME_LIMIT: Duration = Duration::from_secs(15);
const GIT_OUTPUT_BYTES: usize = 10 * 1024 * 1024;
const SETUP_TIME_LIMIT: Duration = Duration::from_secs(30);
const SETUP_COMMANDS: usize = 3;
/// Folders tried per thread: `<thread>`, then `<thread>-r2` … (TS `MAX_SLOT_CANDIDATES`).
const MAX_SLOTS: usize = 50;
const DEFAULT_SHARED_PATTERNS: &[&str] =
    &["node_modules", "packages/*/node_modules", "apps/*/node_modules", ".venv", ".turbo", ".next/cache"];

/// How a git command ended. Only `Exited` says anything about the repository: after any other end
/// the question is still open, and no caller may take it for a "no".
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ended {
    /// It ran to its own end, well or not.
    Exited,
    TimedOut,
    /// The kernel stopped it, on its way out.
    Stopped,
    /// There is no git on this computer.
    Missing,
    /// None was found, and not every folder where one could be was readable.
    Unsure,
    /// It could not be started, or something else ended it.
    Broken,
    /// It ran to its end and did not find an object that was in the project before.
    Lost,
    /// It ran to its end, and the repository is not one where a "no" would mean anything (`worktree_gate.rs`).
    Unsound,
}

impl Ended {
    pub(crate) fn of(done: &process::Finished) -> Ended {
        match done {
            d if d.timed_out => Ended::TimedOut,
            d if d.stopped => Ended::Stopped,
            d if d.code.is_none() => Ended::Broken,
            _ => Ended::Exited,
        }
    }

    pub(crate) fn of_start(error: &process::SpawnError) -> Ended {
        match error {
            process::SpawnError::Resolve(process::resolve::ResolveError::NotFound(_)) => Ended::Missing,
            process::SpawnError::Resolve(process::resolve::ResolveError::Unreadable { .. }) => Ended::Unsure,
            _ => Ended::Broken,
        }
    }

    /// For the user, as part of a sentence.
    pub fn told(self) -> &'static str {
        match self {
            Ended::Exited => "git 报告了错误",
            Ended::TimedOut => "git 没有及时回应",
            Ended::Stopped => "程序正在退出，没有等到 git 的结果",
            Ended::Missing => "电脑上没有找到 git",
            Ended::Unsure => "没能确认 git 在不在",
            Ended::Broken => "git 没能正常运行",
            Ended::Lost => "以前在这个项目里的提交，现在 git 找不到了",
            Ended::Unsound => "项目的 git 数据不完整或者读不了",
        }
    }
}

/// A git command that has ended. Nobody outside can read more of it than whether the work it was started for was
/// done: what Git has to say about a repository is asked through [`Answers`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[must_use]
pub struct Git {
    #[cfg(not(test))]
    ok: bool,
    #[cfg(test)]
    pub ok: bool,
    #[cfg(not(test))]
    ended: Ended,
    #[cfg(test)]
    pub ended: Ended,
    /// Git's own exit code; `None` when it did not run to its end, whatever the system calls that.
    code: Option<i32>,
    #[cfg(not(test))]
    stdout: String,
    #[cfg(test)]
    pub stdout: String,
    #[cfg(not(test))]
    stderr: String,
    #[cfg(test)]
    pub stderr: String,
}

impl Git {
    fn of(done: &process::Finished) -> Git {
        let ok = done.success() && !done.truncated;
        let ended = Ended::of(done);
        Git { ok, ended, code: done.code.filter(|_| ended == Ended::Exited), stdout: done.stdout.clone(), stderr: done.stderr.clone() }
    }

    fn not_started(error: &process::SpawnError) -> Git {
        let stderr = match error {
            process::SpawnError::Resolve(process::resolve::ResolveError::Unreadable { folder, .. }) => {
                format!("读不了文件夹 {}", folder.display())
            }
            _ => error.to_string(),
        };
        Git { ok: false, ended: Ended::of_start(error), code: None, stdout: String::new(), stderr }
    }

    /// Whether the work was done; if not, why. A failure says nothing about the repository: some of the work
    /// may have been done.
    pub fn done(self) -> Result<(), NoAnswer> {
        // A merge says on its standard output what is in conflict; what is beside it may be a remark of every command.
        let said = self.stdout.lines().find(|l| l.starts_with("CONFLICT")).map(str::to_string);
        self.printed().map(drop).map_err(|why| match said {
            Some(words) if !why.words.lines().any(answers::is_error) => NoAnswer { words, ..why },
            _ => why,
        })
    }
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
        return run_git(cwd, args, limit, git_env(vars), None).await;
    }
    in_turn(cwd, args, limit, git_env(vars)).await
}

/// One command that reads or changes the metadata of work trees, in the queue of its common git folder.
async fn in_turn(cwd: &Path, args: &[&str], limit: Duration, env: Env) -> Git {
    let _turn = match turn(cwd, limit).await {
        Ok(turn) => turn,
        Err(silent) => return silent,
    };
    run_git(cwd, args, limit, env, None).await
}

/// The queue of the common git folder is the caller's until this is dropped; there is none outside a repository.
async fn turn(cwd: &Path, limit: Duration) -> Result<Option<tokio::sync::OwnedMutexGuard<()>>, Git> {
    Ok(match metadata_lock(cwd, limit).await? {
        Some(lock) => Some(lock.lock_owned().await),
        None => None,
    })
}

fn git_env(vars: &[(&str, &str)]) -> Env {
    let mut env = vec![("GIT_TERMINAL_PROMPT".to_string(), Some("0".to_string()))];
    env.extend(vars.iter().map(|(name, value)| (name.to_string(), Some(value.to_string()))));
    Env::Worker(env)
}

fn git_spec(cwd: &Path, args: &[&str], limit: Duration, env: Env) -> Spec {
    #[cfg(test)]
    started::note(cwd, args);
    // After a commit or a merge Git tidies up by itself. That takes away the registration of any work tree whose
    // `gitdir` cannot be read at that moment, and with it what another member has done there; and packs others read.
    let mut argv = vec!["-c", "core.fsmonitor=false", "-c", "gc.auto=0", "-c", "maintenance.auto=false"];
    argv.extend_from_slice(args);
    process::git::spec(argv, env).cwd(cwd).time_limit(limit).output(Output::Capture(GIT_OUTPUT_BYTES))
}

/// The git commands a test's own task starts, in order, and a word before each one the kernel starts.
#[cfg(test)]
pub(crate) mod started {
    use std::cell::RefCell;
    use std::path::{Path, PathBuf};
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicU64, Ordering};

    pub(crate) type Started = Vec<(PathBuf, Vec<String>)>;

    thread_local!(static LOG: RefCell<Option<Started>> = const { RefCell::new(None) });

    pub(super) fn note(cwd: &Path, args: &[&str]) {
        let args = args.strip_prefix(&super::answers::QUIET).unwrap_or(args);
        let command = || (cwd.to_path_buf(), args.iter().map(|a| a.to_string()).collect());
        LOG.with_borrow_mut(|log| log.iter_mut().for_each(|l| l.push(command())));
        ACTS.lock().unwrap_or_else(|p| p.into_inner()).iter().for_each(|(_, act)| act(cwd, args));
    }

    type Act = Box<dyn Fn(&Path, &[&str]) + Send + Sync>;

    static ACTS: Mutex<Vec<(u64, Act)>> = Mutex::new(Vec::new());

    /// In force until it is dropped.
    pub(crate) struct Before(u64);

    impl Drop for Before {
        fn drop(&mut self) {
            ACTS.lock().unwrap_or_else(|p| p.into_inner()).retain(|a| a.0 != self.0);
        }
    }

    /// `act` runs right before every command, on whatever thread it starts and for whatever test: it has to look
    /// at the folder. So the ground can change between two questions, without a clock.
    pub(crate) fn before_each(act: impl Fn(&Path, &[&str]) + Send + Sync + 'static) -> Before {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        ACTS.lock().unwrap_or_else(|p| p.into_inner()).push((id, Box::new(act)));
        Before(id)
    }

    /// What `work` answers and the commands it started, without the settings every question has in front. Awaited by the test itself, it stays on one thread.
    pub(crate) async fn during<T>(work: impl Future<Output = T>) -> (T, Started) {
        LOG.set(Some(vec![]));
        let answer = work.await;
        (answer, LOG.take().unwrap_or_default())
    }
}

/// How the last git command of a test's own thread ended, with what [`Git`] leaves out, so that a test
/// that fails on it can say why.
#[cfg(test)]
pub(crate) mod ended {
    use std::cell::RefCell;
    use std::time::{Duration, Instant};

    use crate::process::{Finished, SpawnError, Spec};

    pub(crate) struct Ended {
        pub(crate) spec: Spec,
        pub(crate) took: Duration,
        pub(crate) result: Result<Finished, String>,
    }

    thread_local!(static LAST: RefCell<Option<Ended>> = const { RefCell::new(None) });

    pub(super) fn note((spec, start): (Spec, Instant), result: &Result<std::sync::Arc<Finished>, SpawnError>) {
        let result = result.as_ref().map(|done| Finished::clone(done)).map_err(|error| error.to_string());
        LAST.set(Some(Ended { spec, took: start.elapsed(), result }));
    }

    pub(crate) fn last() -> Option<Ended> {
        LAST.take()
    }
}

/// Active git processes started by this kernel, keyed by normalized working directory.
fn active_git_table() -> &'static Mutex<HashMap<PathBuf, usize>> {
    static ACTIVE: OnceLock<Mutex<HashMap<PathBuf, usize>>> = OnceLock::new();
    ACTIVE.get_or_init(Mutex::default)
}

fn normalized_dir(path: &Path) -> PathBuf {
    crate::orchestrator::git_run::realpath(path).unwrap_or_else(|_| path.to_path_buf())
}

#[cfg(not(test))]
struct ActiveGitGuard(PathBuf);
#[cfg(test)]
pub(crate) struct ActiveGitGuard(PathBuf);

impl ActiveGitGuard {
    pub(crate) fn enter(cwd: &Path) -> Self {
        let key = normalized_dir(cwd);
        let mut table = active_git_table().lock().unwrap_or_else(|p| p.into_inner());
        *table.entry(key.clone()).or_insert(0) += 1;
        Self(key)
    }
}

impl Drop for ActiveGitGuard {
    fn drop(&mut self) {
        let mut table = active_git_table().lock().unwrap_or_else(|p| p.into_inner());
        if let Some(count) = table.get_mut(&self.0) {
            *count = count.saturating_sub(1);
            if *count == 0 {
                table.remove(&self.0);
            }
        }
    }
}

/// How many git processes this kernel is currently running in `repo` (or inside it, e.g. `.git`).
pub fn active_git_on(repo: &Path) -> usize {
    let target = normalized_dir(repo);
    let table = active_git_table().lock().unwrap_or_else(|p| p.into_inner());
    table.iter().filter(|(cwd, _)| *cwd == &target || cwd.starts_with(&target)).map(|(_, count)| *count).sum()
}

/// Test-only per-repo git time limit override so tests can trigger a real timeout kill without
/// waiting minutes or relaxing production limits.
#[cfg(test)]
pub(crate) mod test_git_limit {
    use std::collections::HashMap;
    use std::path::{Path, PathBuf};
    use std::sync::{LazyLock, Mutex};
    use std::time::Duration;

    static LIMITS: LazyLock<Mutex<HashMap<PathBuf, Duration>>> = LazyLock::new(Mutex::default);

    pub(crate) struct Guard(PathBuf);

    impl Drop for Guard {
        fn drop(&mut self) {
            LIMITS.lock().unwrap_or_else(|p| p.into_inner()).remove(&self.0);
        }
    }

    pub(crate) fn set(repo: &Path, limit: Duration) -> Guard {
        let key = super::normalized_dir(repo);
        LIMITS.lock().unwrap_or_else(|p| p.into_inner()).insert(key.clone(), limit);
        Guard(key)
    }

    pub(super) fn for_repo(repo: &Path) -> Option<Duration> {
        let key = super::normalized_dir(repo);
        LIMITS.lock().unwrap_or_else(|p| p.into_inner()).get(&key).copied()
    }
}

/// The single choke-point through which every git command in `worktree.rs` runs.
async fn exec_git(cwd: &Path, args: &[&str], limit: Duration, env: Env, input: Option<&[u8]>, output: Output) -> Git {
    #[cfg(test)]
    if let Some(end) = answers::staged::ending(cwd, args) {
        return end;
    }
    #[cfg(test)]
    let limit = test_git_limit::for_repo(cwd).unwrap_or(limit);
    let mut spec = git_spec(cwd, args, limit, env).output(output);
    if input.is_some() {
        spec = spec.with_stdin();
    }
    #[cfg(test)]
    if input.is_some()
        && let Some(end) = process::pretend::ending(&spec)
    {
        return end.map_or_else(|error| Git::not_started(&error), |done| Git::of(&done));
    }

    let active = ActiveGitGuard::enter(cwd);
    let pre_existing = crate::local::killed_locks::prepare_before_git(cwd);

    // Without its sink: kept in the note, that would hold back whoever waits for the end of the output.
    #[cfg(test)]
    let noted = (spec.clone().output(Output::Capture(GIT_OUTPUT_BYTES)), std::time::Instant::now());
    let (ended, fed) = match input {
        Some(input) => match process::spawn_async(spec).await {
            Ok(running) => {
                // The output is read meanwhile, so neither side waits for the other.
                let fed = running.write(input).await;
                running.close_input().await;
                (Ok(running.wait().await), fed)
            }
            Err(error) => (Err(error), false),
        },
        None => (process::run(spec).await, true),
    };
    #[cfg(test)]
    ended::note(noted, &ended);

    // Exclude this finished command itself before checking `active_git_on(cwd)` during recognition.
    drop(active);

    if let (Some(pre), Ok(finished)) = (pre_existing.as_ref(), ended.as_ref()) {
        crate::local::killed_locks::record_orphan_after_kill(
            cwd,
            finished.timed_out || finished.stopped,
            finished.tree_confirmed_empty,
            pre,
        );
    }

    let done = ended.map_or_else(|error| Git::not_started(&error), |done| Git::of(&done));
    let done = if input.is_some() { Git { ok: fed && done.ok, ..done } } else { done };
    #[cfg(test)]
    let done = answers::staged::complaining(cwd, args, done);
    done
}

/// One git command; with `input`, it reads that to its end.
async fn run_git(cwd: &Path, args: &[&str], limit: Duration, env: Env, input: Option<&[u8]>) -> Git {
    exec_git(cwd, args, limit, env, input, Output::Capture(GIT_OUTPUT_BYTES)).await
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
    exec_git(cwd, args, limit, git_env(vars), Some(input), output).await
}

/// withWorktreeMetadata: one metadata change at a time per common git folder. `None` outside a
/// repository; `Err` (git's own result) when git did not say which folder it is, and then the change
/// must not run: it would run beside another one.
async fn metadata_lock(cwd: &Path, limit: Duration) -> Result<Option<Arc<tokio::sync::Mutex<()>>>, Git> {
    let key = match Answers::within(limit).common_dir(cwd).await {
        Ok(Some(common)) => common,
        Ok(None) => return Ok(None),
        Err(NoAnswer { ended, words }) => return Err(Git { ok: false, ended, code: None, stdout: String::new(), stderr: words }),
    };
    let key = std::fs::canonicalize(&key).unwrap_or_else(|_| PathBuf::from(key));
    static LOCKS: OnceLock<Mutex<HashMap<PathBuf, Arc<tokio::sync::Mutex<()>>>>> = OnceLock::new();
    let mut map = LOCKS.get_or_init(Mutex::default).lock().unwrap_or_else(|p| p.into_inner());
    Ok(Some(map.entry(key).or_default().clone()))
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
    let _turn = match turn(cwd, limit).await {
        Ok(turn) => turn,
        Err(silent) => return silent,
    };
    let list = run_git(cwd, &["worktree", "list", "--porcelain", "-z"], limit, git_env(&[]), None).await;
    if !list.ok {
        return list;
    }
    let used = format!("branch {reference}");
    if list.stdout.split('\0').any(|entry| entry == used) {
        let stderr = format!("error: cannot delete branch '{branch}' used by a worktree");
        return Git { ok: false, ended: Ended::Exited, code: None, stdout: String::new(), stderr };
    }
    let mut args = vec!["update-ref", "-d", "--end-of-options", reference.as_str()];
    args.extend(expected_sha);
    run_git(cwd, &args, limit, git_env(&[]), None).await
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

/// Why a member's work cannot start from a folder. Only what is known for certain: a Git that gave no answer is
/// [`NoAnswer`], never one of these.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum NoStart {
    /// The folder is not there.
    Gone,
    /// It may not be looked into, so nothing is known of it.
    Unread,
    /// In no Git project.
    NotGit,
    /// No commit yet.
    NoCommit,
    /// No commit on the branch it is on, and some elsewhere: a commit made now would begin a second history.
    Adrift,
    /// In the storage of a repository, where there are no files of the project.
    Storage,
}

impl NoStart {
    /// Which case it is, without a way on: for a check that starts nothing.
    pub fn what(self) -> &'static str {
        match self {
            NoStart::Gone => "找不到这个文件夹",
            NoStart::Unread => "读不了这个文件夹",
            NoStart::NotGit => "这个文件夹不是 git 项目",
            NoStart::NoCommit => "这个项目还没有任何提交，没法给成员准备各自的工作目录",
            NoStart::Adrift => "当前分支指不到任何提交，但这个项目里有历史",
            NoStart::Storage => "这个文件夹是 git 存放历史的地方，里面没有项目文件",
        }
    }
}

/// Which case it is, what to do next, and that the folder is as it was.
impl std::fmt::Display for NoStart {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let next = match self {
            NoStart::Gone => "它可能被移动、改名或删除了，也可能所在的磁盘没有连上。请把它放回原处，或者打开它现在的位置，再派工",
            NoStart::Unread => "请检查它的权限，或者所在的磁盘是不是正常，再派工",
            NoStart::NotGit => "请把它当作本地文件夹项目打开，再派工",
            NoStart::NoCommit => "请先在这个文件夹里提交一次（哪怕只有一个文件），再派工",
            NoStart::Adrift => {
                "请先切回原来的分支，再派工。找不到原来的分支时，先不要在这里提交，否则会另起一条接不上的历史：以前的提交可以用 git reflog 找，或者请人看看"
            }
            NoStart::Storage => "请打开放着项目文件的那个文件夹，再派工",
        };
        write!(f, "{}。{next}。没有动你的文件夹。", self.what())
    }
}

/// Refused when the folder is known not to be there, and as something else when it cannot be looked into.
pub fn can_look(folder: &Path) -> Result<(), NoStart> {
    match folder.try_exists() {
        Ok(false) => Err(NoStart::Gone),
        Err(_) => Err(NoStart::Unread),
        // What a file there is, Git says.
        Ok(true) if folder.is_file() => Ok(()),
        Ok(true) if std::fs::canonicalize(folder).is_err() || std::fs::read_dir(folder).is_err() => Err(NoStart::Unread),
        Ok(true) => Ok(()),
    }
}

#[derive(Debug, PartialEq)]
pub enum WorktreeError {
    InvalidId,
    NoStart(NoStart),
    /// Git gave no answer about the workspace; it is not known to be anything else than a repository.
    NoAnswer(NoAnswer),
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
            WorktreeError::NoStart(why) => write!(f, "{why}"),
            WorktreeError::NoAnswer(silent) => write!(f, "{silent}，没能准备独立的工作目录"),
            WorktreeError::BadBase(e) => write!(f, "派工起点的提交不在这个项目里：{e}"),
            WorktreeError::Exists => write!(f, "The managed Git worktree already exists"),
            WorktreeError::Create(e) => write!(f, "没能建好成员独立的工作目录：{e}"),
            WorktreeError::NotApproved { refused: true, .. } => write!(f, "你之前选择了不执行这个工作区的初始化命令，本次没有执行"),
            WorktreeError::NotApproved { refused: false, .. } => write!(f, "这个工作区的初始化命令需要你确认后才会执行，本次没有执行"),
            WorktreeError::CommandCheck(reason) => write!(f, "{reason}"),
            WorktreeError::NoSlot => write!(f, "同一线程的工作树目录均处于隔离中"),
        }
    }
}

impl From<NoAnswer> for WorktreeError {
    fn from(silent: NoAnswer) -> WorktreeError {
        WorktreeError::NoAnswer(silent)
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

/// What is there still after the folders of a conversation were deleted ([`Worktrees::give_up`]), and why.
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
            if empty && Answers::never_reused().tip(workspace, &format!("refs/heads/{branch}")).await?.is_some() {
                continue;
            }
            return Ok((dir, branch));
        }
        Err(WorktreeError::NoSlot)
    }

    /// `isGitRepoWithHead`: `Ok` for a work tree with a commit.
    async fn can_start(path: &Path) -> Result<(), WorktreeError> {
        can_look(path).map_err(WorktreeError::NoStart)?;
        let answers = Answers::never_reused();
        let why = match answers.place(path).await? {
            Place::Nowhere => NoStart::NotGit,
            Place::Unborn => NoStart::NoCommit,
            Place::Adrift => NoStart::Adrift,
            Place::Detached { .. } | Place::Branch { .. } if answers.in_work_tree(path).await? => return Ok(()),
            Place::Detached { .. } | Place::Branch { .. } => NoStart::Storage,
        };
        Err(WorktreeError::NoStart(why))
    }

    /// `prepareWorktree`. With `base_ref` the work tree starts at that commit and gets neither
    /// shared folders nor setup commands (managed runs); without, it starts at the commit the project is at.
    /// Where there is no commit to start from there is no folder either: never the user's own instead.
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
        Self::can_start(workspace).await?;
        if let Some(base_ref) = base_ref {
            let Some(commit) = Answers::never_reused().commit_of(workspace, base_ref).await? else {
                return Err(WorktreeError::BadBase(base_ref.into()));
            };
            let (dir, branch) = self.pick_slot(workspace, session_id, thread_id, false).await?;
            let dir_text = dir.to_string_lossy().to_string();
            if dir.exists() {
                return Err(WorktreeError::Exists);
            }
            let _ = std::fs::create_dir_all(self.base.join(session_id));
            let before = before(workspace, &dir);
            let added = git(workspace, &["worktree", "add", "-b", &branch, &dir_text, &commit]).await;
            added.done().map_err(|why| WorktreeError::Create(why.told()))?;
            before.keep(&dir);
            return Ok(Context {
                is_git_worktree: true,
                workspace_path: workspace.into(),
                execution_path: dir,
                branch_name: Some(branch),
                base_commit: Some(commit),
                ..Context::default()
            });
        }

        let (dir, branch) = self.pick_slot(workspace, session_id, thread_id, true).await?;
        let dir_text = dir.to_string_lossy().to_string();
        let _ = std::fs::create_dir_all(self.base.join(session_id));
        let before = before(workspace, &dir);
        let added = git(workspace, &["worktree", "add", "-b", &branch, &dir_text, "HEAD"]).await;
        // Never the workspace itself instead: a member would work among the user's own files.
        match added.done() {
            Err(why) if why.ended != Ended::Exited => return Err(why.into()),
            Err(why) => return Err(WorktreeError::Create(why.told())),
            Ok(()) if !dir.exists() => return Err(WorktreeError::Create("目录没有出现".into())),
            Ok(()) => before.keep(&dir),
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
        let _ = git(&context.workspace_path, &["worktree", "remove", "--force", &dir]).await;
        if context.execution_path.exists() {
            let _ = std::fs::remove_dir_all(&context.execution_path);
        }
        if let Some(branch) = &context.branch_name {
            let _ = delete_branch(&context.workspace_path, branch, None, GIT_TIME_LIMIT).await;
        }
    }

    /// Whether nothing was written into this work tree since it was made. Whoever clears it for that must have a "yes".
    pub async fn untouched(&self, context: &Context) -> Result<bool, NoAnswer> {
        let answers = Answers::never_reused();
        let dir = &context.execution_path;
        let own = |file: &String| !context.shared_links.iter().any(|l| file.trim_end_matches('/') == l);
        let head = answers.head(dir).await?;
        Ok(context.base_commit.as_ref() == Some(&head) && !answers.status(dir).await?.files().iter().any(own))
    }

    /// [`Worktrees::cleanup`], but only of a folder that holds nothing of its member's: without an answer it stays.
    pub async fn cleanup_untouched(&self, context: &Context) {
        match self.untouched(context).await {
            Ok(true) => self.cleanup(context).await,
            Ok(false) => {}
            Err(silent) => {
                let path = context.execution_path.to_string_lossy();
                let detail = serde_json::json!({ "path": path, "error": silent.to_string() });
                crate::logging::warn("WORKTREE", "没能核对成员有没有改过文件，工作树留着", detail);
            }
        }
    }

    /// Removes a worktree and its branch, reporting any failure instead of silently ignoring it: why, and whether
    /// anything in the folder may have been deleted by then.
    async fn cleanup_checked(&self, context: &Context) -> Result<(), (String, bool)> {
        if !context.is_git_worktree || !is_inside(&context.execution_path, &self.base) {
            return Ok(());
        }
        let target = Target {
            path: context.execution_path.clone(),
            workspace_path: context.workspace_path.clone(),
            branch_name: context.branch_name.clone(),
            thread_id: None,
        };
        if self.guard(&target, "清理").await {
            return Err(("旧工作树仍在被占用或处于隔离状态，未清理".into(), false));
        }
        unlink_shared_dirs(context);
        let dir = context.execution_path.to_string_lossy().to_string();
        let _ = git(&context.workspace_path, &["worktree", "remove", "--force", &dir]).await;
        if context.execution_path.exists() {
            let _ = std::fs::remove_dir_all(&context.execution_path);
        }
        if context.execution_path.exists() {
            return Err((format!("没能清理旧工作树目录 `{}`", context.execution_path.display()), true));
        }
        if let Some(branch) = &context.branch_name
            && let Err(why) = delete_branch(&context.workspace_path, branch, None, GIT_TIME_LIMIT).await.done()
        {
            return Err((format!("没能删除旧分支 `{branch}`（{}）", why.told()), true));
        }
        Ok(())
    }

    /// What is there of a member's work tree and branch, looked at now. `begun`: something may have been deleted.
    async fn left(context: &Context, begun: bool) -> Left {
        let folder = match context.execution_path.symlink_metadata() {
            Ok(_) if begun => Still::Part,
            Ok(_) => Still::Whole,
            Err(_) if answers::absent(&context.execution_path) => Still::Gone,
            Err(_) => Still::Unknown,
        };
        let name = format!("refs/heads/{}", context.branch_name.as_deref().unwrap_or_default());
        let branch = match Answers::never_reused().tip(&context.workspace_path, &name).await {
            Ok(Some(_)) => Still::Whole,
            Ok(None) => Still::Gone,
            Err(silent) => {
                let detail = serde_json::json!({ "branch": name, "error": silent.to_string() });
                crate::logging::warn("WORKTREE", "没能核对成员的分支还在不在", detail);
                Still::Unknown
            }
        };
        Left { folder, branch }
    }

    /// Like [`Worktrees::cleanup`], but before deleting a member branch that has commits beyond `base_commit`,
    /// pins that commit under `refs/agentoffice/kept/<safe_run_id>/<safe_attempt_id>` inside the metadata queue
    /// lock (`in_turn`), so no member-made commit is ever left unreferenced.
    ///
    /// Returns [`Preserved::KeptInPlace`] whenever the commit cannot be read/pinned or the subsequent
    /// worktree/branch cleanup fails, so the caller stops without re-running `prepare` on the occupied slot.
    pub async fn cleanup_preserving(&self, context: &Context, run_id: &str, attempt_id: &str) -> Preserved {
        if context.is_git_worktree
            && is_inside(&context.execution_path, &self.base)
            && let Some(branch) = &context.branch_name
        {
            match Answers::never_reused().tip(&context.workspace_path, &format!("refs/heads/{branch}")).await {
                Ok(Some(tip)) if context.base_commit.as_deref() != Some(tip.as_str()) => {
                    let keep_ref = kept_ref_name(run_id, attempt_id);
                    let pinned = in_turn(
                        &context.workspace_path,
                        &["update-ref", "--end-of-options", &keep_ref, &tip],
                        GIT_TIME_LIMIT,
                        git_env(&[]),
                    )
                    .await;
                    if let Err(why) = pinned.done() {
                        let detail = serde_json::json!({ "ref": keep_ref, "tip": tip, "error": why.to_string() });
                        crate::logging::warn("WORKTREE", "没能为成员提交保留引用，工作树与分支留着", detail);
                        return Preserved::KeptInPlace {
                            why: format!("没能把上一次的提交另存为保留引用（{}）", why.told()),
                            pinned: None,
                            left: Self::left(context, false).await,
                        };
                    }
                    return match self.cleanup_checked(context).await {
                        Ok(()) => Preserved::Pinned { reference: keep_ref, tip },
                        Err((why, begun)) => {
                            let detail = serde_json::json!({ "ref": keep_ref, "tip": tip, "error": why });
                            crate::logging::warn("WORKTREE", "保留引用已写入，但没能清理旧工作树或旧分支", detail);
                            Preserved::KeptInPlace { why, pinned: Some((keep_ref, tip)), left: Self::left(context, begun).await }
                        }
                    };
                }
                Ok(_) => {}
                Err(silent) => {
                    let detail = serde_json::json!({ "branch": branch, "error": silent.to_string() });
                    crate::logging::warn("WORKTREE", "没能核对成员分支提交，工作树与分支留着", detail);
                    return Preserved::KeptInPlace {
                        why: format!("没能读取分支 `{branch}` 的最新提交（{}）", silent.told()),
                        pinned: None,
                        left: Self::left(context, false).await,
                    };
                }
            }
        }
        self.cleanup(context).await;
        Preserved::Clean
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
}

async fn append_to_exclude(worktree: &Path, rels: &[String]) {
    // Without it the shared folders are listed as new files; `Context::shared_links` leaves them out again.
    let Ok(exclude) = Answers::never_reused().exclude_file(worktree).await else { return };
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
            .output(Output::Capture(1024 * 1024))
            .contain_subtree();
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

/// Outcome of [`Worktrees::cleanup_preserving`] before a rework attempt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Preserved {
    /// No member-made commit beyond `base_commit`; cleaned up as usual.
    Clean,
    /// Member-made commit was pinned to `reference` (commit `tip`) and the old worktree/branch were removed.
    Pinned { reference: String, tip: String },
    /// Failed to pin the commit or clean up the old worktree/branch, so the caller must not rework in place.
    /// `pinned` is `Some((reference, tip))` when the ref succeeded before a subsequent cleanup failure; `left` is what
    /// is there after it, for what is told of it.
    KeptInPlace { why: String, pinned: Option<(String, String)>, left: Left },
}

impl Preserved {
    /// The ref that keeps what the member committed, and its commit.
    pub fn pinned(&self) -> Option<(String, String)> {
        match self {
            Preserved::Clean => None,
            Preserved::Pinned { reference, tip } => Some((reference.clone(), tip.clone())),
            Preserved::KeptInPlace { pinned, .. } => pinned.clone(),
        }
    }
}

/// Whether something is there.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Still {
    Whole,
    /// Deleting it was begun and did not come to its end.
    Part,
    Gone,
    /// It could not be looked at.
    Unknown,
}

/// What is there of the work tree and the branch of a member.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Left {
    pub folder: Still,
    pub branch: Still,
}

/// The refs of a run after [`drop_kept_refs`]: those that are gone, and those that are there still.
#[derive(Debug, Default)]
pub struct Dropped {
    pub gone: Vec<String>,
    pub stay: Vec<String>,
}

fn safe_ref_segment(raw: &str) -> String {
    use sha2::{Digest, Sha256};
    let clean: String = raw.chars().map(|c| if c.is_ascii_alphanumeric() || c == '_' || c == '-' { c } else { '-' }).take(48).collect();
    let prefix = if clean.is_empty() { "item" } else { clean.as_str() };
    let digest = Sha256::digest(raw.as_bytes());
    let short: String = digest.iter().take(4).map(|b| format!("{b:02x}")).collect();
    format!("{prefix}-{short}")
}

/// Product-private ref prefix for member commits pinned before a rework deletes the member branch.
pub fn kept_ref_prefix(run_id: &str) -> String {
    format!("refs/agentoffice/kept/{}/", safe_ref_segment(run_id))
}

/// Full ref name pinning one attempt's member commit outside `refs/heads/` so it never collides with user branches.
pub fn kept_ref_name(run_id: &str, attempt_id: &str) -> String {
    format!("{}{}", kept_ref_prefix(run_id), safe_ref_segment(attempt_id))
}

/// Removes all kept member-commit refs created for `run_id` inside the metadata queue lock. Only
/// `orchestrator::kept_refs::merged` does this, which also takes back what was told of them. `None`: Git did not say
/// which there are, and nothing was deleted.
pub async fn drop_kept_refs(workspace: &Path, run_id: &str) -> Option<Dropped> {
    let prefix = kept_ref_prefix(run_id);
    let answers = Answers::never_reused();
    let refs = match answers.refs_under(workspace, &prefix).await {
        Ok(refs) => refs,
        Err(silent) => {
            let detail = serde_json::json!({ "prefix": prefix, "error": silent.to_string() });
            crate::logging::warn("WORKTREE", "没能列出本轮保留的成员提交引用，暂留待清理", detail);
            return None;
        }
    };
    let mut dropped = Dropped::default();
    for reference in refs {
        let args = ["update-ref", "-d", "--end-of-options", &reference];
        let Err(why) = in_turn(workspace, &args, GIT_TIME_LIMIT, git_env(&[])).await.done() else {
            dropped.gone.push(reference);
            continue;
        };
        let detail = serde_json::json!({ "ref": reference, "error": why.to_string() });
        crate::logging::warn("WORKTREE", "没能删除一份保留的成员提交引用，留着", detail);
        dropped.stay.push(reference);
    }
    Some(dropped)
}

#[cfg(test)]
#[path = "worktree_tests.rs"]
mod tests;
