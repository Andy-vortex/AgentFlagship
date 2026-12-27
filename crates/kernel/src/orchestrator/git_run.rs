//! The Git candidate of one managed run (`RunIntegration` of pty/run-integration.ts): a branch in a
//! fresh work tree under the OS temp folder that collects each task's commits. Only `publish`
//! touches the original work tree, and only as a fast-forward of a verified commit. Every
//! operation of one candidate runs alone (the TypeScript promise queue is a mutex here).

use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::Mutex;

use super::readback::Blobs;
use crate::util;
use crate::worktree::{self, Context};

const GIT_TIME_LIMIT: Duration = Duration::from_secs(30);
const PREVIEW_BYTES: usize = 8192;

/// Why an integration step was refused.
#[derive(Debug, Clone, PartialEq)]
pub enum GitError {
    Failed(String),
    /// `DeliveryChangedError`: a later integration changed files a task delivered.
    DeliveryChanged(Vec<String>),
}

impl std::fmt::Display for GitError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            GitError::Failed(m) => f.write_str(m),
            GitError::DeliveryChanged(_) => f.write_str("Delivered files changed in a subsequent Git integration"),
        }
    }
}

impl From<String> for GitError {
    fn from(m: String) -> Self {
        GitError::Failed(m)
    }
}

type R<T> = Result<T, GitError>;

fn fail<T>(m: impl Into<String>) -> R<T> {
    Err(GitError::Failed(m.into()))
}

async fn git(cwd: &Path, args: &[&str]) -> R<String> {
    let out = worktree::git_limited(cwd, args, GIT_TIME_LIMIT).await;
    if out.ok {
        Ok(out.stdout)
    } else {
        let detail = out.stderr.trim();
        fail(if detail.is_empty() { format!("git {} failed", args.first().unwrap_or(&"")) } else { detail.to_string() })
    }
}

fn paths(output: &str) -> Vec<String> {
    output.split('\0').filter(|p| !p.is_empty()).map(str::to_string).collect()
}

fn line(output: &str) -> &str {
    output.strip_suffix('\n').map(|s| s.strip_suffix('\r').unwrap_or(s)).unwrap_or(output)
}

/// `realpath`, without the `\\?\` prefix Windows adds to canonical paths.
pub fn realpath(path: &Path) -> R<PathBuf> {
    #[cfg(test)]
    if let Some(known) = REMEMBERED.with_borrow(|known| known.as_ref().and_then(|known| known.get(path).cloned())) {
        return Ok(known);
    }
    let real = real_path_now(path)?;
    #[cfg(test)]
    REMEMBERED.with_borrow_mut(|known| known.as_mut().map(|known| known.insert(path.to_path_buf(), real.clone())));
    Ok(real)
}

#[cfg(test)]
thread_local! {
    /// What `realpath` has said on this thread, if a test wants it to say the same again. Windows asks one
    /// service for all threads each time, and a test with very many folders does nothing but wait for it.
    /// Only for as long as no folder is moved or replaced.
    pub(crate) static REMEMBERED: std::cell::RefCell<Option<std::collections::HashMap<PathBuf, PathBuf>>> = const { std::cell::RefCell::new(None) };
}

fn real_path_now(path: &Path) -> R<PathBuf> {
    let real = std::fs::canonicalize(path).map_err(|e| GitError::Failed(format!("{}: {e}", path.display())))?;
    let text = real.to_string_lossy();
    if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
        return Ok(PathBuf::from(format!(r"\\{rest}")));
    }
    if let Some(rest) = text.strip_prefix(r"\\?\") {
        return Ok(PathBuf::from(rest));
    }
    Ok(real)
}

fn text(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

/// Whether a path Git printed names `path` (Git prints forward slashes on Windows).
fn same_path(printed: &str, path: &Path) -> bool {
    realpath(Path::new(printed)).is_ok_and(|p| p == path)
}

async fn head(cwd: &Path) -> R<String> {
    Ok(git(cwd, &["rev-parse", "--verify", "HEAD"]).await?.trim().to_string())
}

async fn checked_out_branch(cwd: &Path) -> R<String> {
    Ok(git(cwd, &["symbolic-ref", "--quiet", "HEAD"]).await?.trim().to_string())
}

async fn is_clean(cwd: &Path) -> R<bool> {
    Answers::never_reused().is_clean(cwd).await
}

async fn common_dir(cwd: &Path) -> R<String> {
    let out = git(cwd, &["rev-parse", "--path-format=absolute", "--git-common-dir"]).await?;
    Ok(text(&realpath(Path::new(line(&out)))?))
}

async fn assert_ancestor(cwd: &Path, base: &str, tip: &str) -> R<()> {
    Answers::never_reused().assert_ancestor(cwd, base, tip).await
}

/// A full 40- or 64-digit lower-case SHA.
pub fn is_full_sha(sha: &str) -> bool {
    (sha.len() == 40 || sha.len() == 64) && sha.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// `normalizeScope`.
pub fn normalize_scope(entries: Option<&[String]>) -> R<Option<Vec<String>>> {
    let Some(entries) = entries else { return Ok(None) };
    let mut out = Vec::new();
    for entry in entries {
        let mut n = entry.replace('\\', "/");
        if let Some(rest) = n.strip_prefix("./") {
            n = rest.to_string();
        }
        let n = n.trim_end_matches('/').to_string();
        let drive = n.len() >= 2 && n.as_bytes()[0].is_ascii_alphabetic() && n.as_bytes()[1] == b':';
        if n.is_empty()
            || n.contains('\0')
            || n.starts_with('/')
            || drive
            || n.split('/').any(|s| ["", ".", "..", ".git"].contains(&s.to_lowercase().as_str()))
        {
            return fail(format!("Invalid write scope: {}", serde_json::to_string(entry).unwrap_or_default()));
        }
        out.push(n);
    }
    Ok(Some(out))
}

/// `assertScope`.
pub fn assert_scope(changed: &[String], scope: Option<&[String]>) -> R<()> {
    let Some(scope) = scope else { return Ok(()) };
    match changed.iter().find(|f| !scope.iter().any(|e| *f == e || f.starts_with(&format!("{e}/")))) {
        Some(outside) => fail(format!("Path outside write scope: {}", serde_json::to_string(outside).unwrap_or_default())),
        None => Ok(()),
    }
}

async fn assert_history_scope(cwd: &Path, base: &str, tip: &str, scope: Option<&[String]>) -> R<()> {
    if scope.is_none() || base == tip {
        return Ok(());
    }
    let range = format!("{base}..{tip}");
    let changed = git(cwd, &["log", "--format=", "--name-only", "-z", "--no-renames", "-m", &range, "--"]).await?;
    assert_scope(&paths(&changed), scope)
}

/// The approval facts a recovery checks the Git state against (`RecoveryGitBase`).
#[derive(Debug, Clone, Default)]
pub struct Base {
    pub workspace: String,
    pub repository: String,
    pub original_branch: String,
    pub original_sha: String,
}

/// `rev-parse` for all [`Answers::standing`] needs; the branch is printed as `HEAD` when it is detached.
const STANDING: [&str; 6] = ["rev-parse", "--path-format=absolute", "--git-common-dir", "HEAD", "--symbolic-full-name", "HEAD"];
const STATUS: [&str; 6] = ["--no-optional-locks", "status", "--porcelain=v1", "-z", "--untracked-files=all", "--ignore-submodules=none"];

/// The common Git folder, branch and commit of a work tree.
struct Standing {
    repository: String,
    branch: String,
    sha: String,
}

/// What Git printed for a command, by the folder it ran in and its arguments.
type Given = HashMap<(PathBuf, Vec<String>), String>;

/// The questions one read-only check puts to Git, and what Git answered. A check of a run looks at the
/// same folder from several sides, and starting Git is nearly all of its time, so within one check the
/// same command in the same folder is started once; what is concluded from the answer is still checked
/// every time.
///
/// An answer is a fact only of that moment. `recovery::inspect` makes one of these and drops it before it
/// returns: it changes no repository meanwhile, and nothing that goes on from there (another run, another
/// request, `assert_ready` before a merge) sees it. A command that failed or ran out of time gave no answer.
pub struct Answers {
    /// `None`: every question is asked each time.
    given: Option<std::sync::Mutex<Given>>,
    /// The checks as they were before answers were reused, to compare with.
    #[cfg(test)]
    before: bool,
}

impl Answers {
    pub fn never_reused() -> Answers {
        Answers::kept_in(None)
    }

    pub fn of_one_check() -> Answers {
        Answers::kept_in(Some(Default::default()))
    }

    fn kept_in(given: Option<std::sync::Mutex<Given>>) -> Answers {
        Answers {
            given,
            #[cfg(test)]
            before: false,
        }
    }

    fn earlier(&self, cwd: &Path, args: &[&str]) -> Option<String> {
        let given = self.given.as_ref()?.lock().unwrap_or_else(|p| p.into_inner());
        given.get(&(cwd.to_path_buf(), args.iter().map(|a| a.to_string()).collect())).cloned()
    }

    fn keep(&self, cwd: &Path, args: &[&str], answer: &str) {
        if let Some(given) = &self.given {
            let question = (cwd.to_path_buf(), args.iter().map(|a| a.to_string()).collect());
            given.lock().unwrap_or_else(|p| p.into_inner()).insert(question, answer.to_string());
        }
    }

    async fn ask(&self, cwd: &Path, args: &[&str]) -> R<String> {
        if let Some(answer) = self.earlier(cwd, args) {
            return Ok(answer);
        }
        let answer = git(cwd, args).await?;
        self.keep(cwd, args, &answer);
        Ok(answer)
    }

    async fn is_clean(&self, cwd: &Path) -> R<bool> {
        Ok(self.ask(cwd, &STATUS).await?.is_empty())
    }

    async fn assert_ancestor(&self, cwd: &Path, base: &str, tip: &str) -> R<()> {
        self.ask(cwd, &["merge-base", "--is-ancestor", base, tip])
            .await
            .map(|_| ())
            .map_err(|e| GitError::Failed(format!("Git history does not descend from the expected base: {e}")))
    }

    /// Every one names a commit object by its full SHA. One command for all that were not confirmed yet.
    async fn assert_commits(&self, cwd: &Path, shas: &[&str]) -> R<()> {
        let refused = || fail("Expected an exact Git commit SHA");
        let unique: BTreeSet<&str> = shas.iter().copied().collect();
        // Also keeps anything `rev-parse` could take for an option away from it.
        if !unique.iter().all(|sha| is_full_sha(sha)) {
            return refused();
        }
        let mut open: Vec<(&str, String)> = unique.into_iter().map(|sha| (sha, format!("{sha}^{{commit}}"))).collect();
        open.retain(|(sha, spec)| self.earlier(cwd, &["rev-parse", spec]).as_deref() != Some(*sha));
        if open.is_empty() {
            return Ok(());
        }
        let args: Vec<&str> = std::iter::once("rev-parse").chain(open.iter().map(|(_, spec)| spec.as_str())).collect();
        // One line each, in order: a tag, a tree or a file of that name answers with something else.
        if !git(cwd, &args).await.is_ok_and(|out| out.lines().eq(open.iter().map(|(sha, _)| *sha))) {
            return refused();
        }
        for (sha, spec) in &open {
            self.keep(cwd, &["rev-parse", spec], sha);
        }
        Ok(())
    }

    async fn standing(&self, cwd: &Path) -> R<Standing> {
        match self.ask(cwd, &STANDING).await {
            Ok(out) => {
                // From the end: only the folder can hold a line break of its own.
                let mut from_end = line(&out).rsplitn(3, '\n').map(|l| l.strip_suffix('\r').unwrap_or(l));
                if let (Some(branch), Some(sha), Some(common)) = (from_end.next(), from_end.next(), from_end.next())
                    && branch.starts_with("refs/heads/")
                    && is_full_sha(sha)
                {
                    let repository = text(&realpath(Path::new(common))?);
                    return Ok(Standing { repository, branch: branch.into(), sha: sha.into() });
                }
            }
            Err(e) if unexplained(&e) => return Err(e),
            Err(_) => {}
        }
        // Detached, no commit yet, no repository: one at a time, for the exact refusal of the first that fails.
        let repository = common_dir(cwd).await?;
        let branch = checked_out_branch(cwd).await?;
        Ok(Standing { repository, branch, sha: head(cwd).await? })
    }

    /// `registeredHead`: only a work tree root the original repository registered counts.
    async fn registered_head(&self, base: &Base, cwd: &Path, reference: &str) -> R<String> {
        const LIST: [&str; 4] = ["worktree", "list", "--porcelain", "-z"];
        let at = self.standing(cwd).await?;
        let workspace = Path::new(&base.workspace);
        let names_it = |list: &str| {
            list.split("\0\0").any(|block| {
                let fields = paths(block);
                fields.first().and_then(|f| f.strip_prefix("worktree ")).is_some_and(|p| same_path(p, cwd))
                    && fields.iter().any(|f| *f == format!("branch {reference}"))
                    && fields.iter().any(|f| *f == format!("HEAD {}", at.sha))
            })
        };
        // The list tells of every work tree, and this one may have moved since it was printed for another:
        // an earlier list can confirm, only a new one can refuse.
        let registered = self.earlier(workspace, &LIST).is_some_and(|list| names_it(&list)) || {
            let list = git(workspace, &LIST).await?;
            self.keep(workspace, &LIST, &list);
            names_it(&list)
        };
        if at.repository != base.repository || !registered || at.branch != reference || !reference.starts_with("refs/heads/") {
            return fail("Git repository, worktree or branch does not match the recovery record");
        }
        Ok(at.sha)
    }

    /// `checkTarget`: the original branch's head, refused when its work tree is not clean.
    pub async fn check_target(&self, base: &Base) -> R<String> {
        #[cfg(test)]
        if self.before {
            return before::check_target(base).await;
        }
        let workspace = realpath(Path::new(&base.workspace))?;
        let current = self.registered_head(base, &workspace, &base.original_branch).await?;
        if !self.is_clean(&workspace).await? {
            return fail("Original Git worktree has uncommitted changes");
        }
        Ok(current)
    }
}

/// Git ended without a word why: stopped by the time limit, not a refusal. Asked again it would only be
/// waited for again.
fn unexplained(e: &GitError) -> bool {
    *e == GitError::Failed("git rev-parse failed".into())
}

async fn changed_paths(cwd: &Path, from: &str, to: &str) -> R<Vec<String>> {
    if from == to {
        return Ok(vec![]);
    }
    let args = ["diff", "--no-ext-diff", "--no-textconv", "--name-only", "-z", "--no-renames", "--ignore-submodules=none", from, to, "--"];
    Ok(paths(&git(cwd, &args).await?))
}

async fn history_paths(cwd: &Path, from: &str, to: &str) -> R<Vec<String>> {
    if from == to {
        return Ok(vec![]);
    }
    let range = format!("{from}..{to}");
    let args = ["log", "--format=", "--name-only", "-z", "--no-renames", "--diff-merges=first-parent", &range, "--"];
    Ok(paths(&git(cwd, &args).await?))
}

async fn attempt_preview(cwd: &Path, base: &str, untracked: &[String]) -> R<String> {
    let too_large = "差异超过 8 KiB，请在本地工作树查看。".to_string();
    let out = worktree::git_limited(
        cwd,
        &["--no-optional-locks", "diff", "--no-ext-diff", "--no-textconv", "--no-color", base, "--"],
        GIT_TIME_LIMIT,
    )
    .await;
    if !out.ok {
        return if out.stdout.len() > PREVIEW_BYTES { Ok(too_large) } else { fail(out.stderr.trim().to_string()) };
    }
    let mut preview = out.stdout;
    for file in untracked {
        preview.push_str(&format!("?? {}\n", serde_json::to_string(file).unwrap_or_default()));
    }
    Ok(if preview.len() > PREVIEW_BYTES { too_large } else { preview })
}

/// [`Answers::check_target`], asked anew.
pub async fn check_target(base: &Base) -> R<String> {
    Answers::never_reused().check_target(base).await
}

/// `targetHead`.
pub async fn target_head(base: &Base) -> R<String> {
    Answers::never_reused().registered_head(base, &realpath(Path::new(&base.workspace))?, &base.original_branch).await
}

/// `verifyLanding`: the target branch must sit exactly on `expected`.
pub async fn verify_landing(base: &Base, expected: &str) -> R<()> {
    let inner = async {
        let ws = Path::new(&base.workspace);
        Answers::never_reused().assert_commits(ws, &[&base.original_sha, expected]).await?;
        assert_ancestor(ws, &base.original_sha, expected).await?;
        let head = check_target(base).await?;
        if head == expected && head != base.original_sha {
            return Ok(());
        }
        if head == base.original_sha {
            return fail("目标仍在基线，请先手动快进到候选提交。");
        }
        fail("目标提交已变化，压缩合并或其他提交不能沿用验收，请重新验证。")
    };
    match inner.await {
        Err(GitError::Failed(m)) if m.starts_with("目标") => fail(m),
        Err(e) => {
            let m = e.to_string();
            fail(if m.contains("uncommitted") {
                "原目录有草稿，请先自行保存并清理。"
            } else {
                "仓库、分支或提交链不匹配，请重新核对。"
            })
        }
        Ok(()) => Ok(()),
    }
}

/// `inspectAttempt`: the files one attempt's work tree changed since `base`, committed or not.
pub async fn inspect_attempt(answers: &Answers, base: &Base, attempt_path: &Path, branch: &str, from: &str) -> R<(Vec<String>, String)> {
    #[cfg(test)]
    if answers.before {
        return before::inspect_attempt(base, attempt_path, branch, from).await;
    }
    let cwd = realpath(attempt_path)?;
    let workspace = realpath(Path::new(&base.workspace))?;
    if cwd == workspace || attempt_path.symlink_metadata().map(|m| m.file_type().is_symlink()).unwrap_or(true) {
        return fail("Invalid Git attempt worktree");
    }
    answers.registered_head(base, &workspace, &base.original_branch).await?;
    let tip = answers.registered_head(base, &cwd, &format!("refs/heads/{branch}")).await?;
    answers.assert_commits(&cwd, &[&base.original_sha, from]).await?;
    answers.assert_ancestor(&cwd, &base.original_sha, from).await?;
    answers.assert_ancestor(&cwd, from, &tip).await?;
    let diff =
        ["--no-optional-locks", "diff", "--no-ext-diff", "--no-textconv", "--name-only", "-z", "--no-renames", "--ignore-submodules=none"];
    let committed = history_paths(&cwd, from, &tip).await?;
    let indexed = git(&cwd, &[&diff[..], &["--cached", &tip, "--"]].concat()).await?;
    let unstaged = git(&cwd, &[&diff[..], &["--"]].concat()).await?;
    let untracked = paths(&git(&cwd, &["ls-files", "--others", "--exclude-standard", "-z", "--"]).await?);
    let preview = attempt_preview(&cwd, from, &untracked).await?;
    let all: BTreeSet<String> = committed.into_iter().chain(paths(&indexed)).chain(paths(&unstaged)).chain(untracked).collect();
    Ok((all.into_iter().collect(), preview))
}

struct State {
    integrated: String,
    removed: bool,
    closed: bool,
}

/// What `stage` merged into the candidate.
#[derive(Debug, Clone)]
pub struct Staged {
    pub sha: String,
    pub before: String,
    pub files: Vec<String>,
}

pub struct RunIntegration {
    pub workspace: PathBuf,
    pub repository: String,
    pub original_branch: String,
    pub original_head: String,
    pub candidate_branch: String,
    pub execution_path: PathBuf,
    scratch: PathBuf,
    state: Mutex<State>,
    /// The candidate this one was forked from.
    origin: Option<Arc<RunIntegration>>,
}

/// A new branch at `from`, in a work tree of its own in a fresh folder of the temp folder: branch, work tree, folder.
async fn new_candidate(workspace: &Path, run_id: &str, from: &str) -> R<(String, PathBuf, PathBuf)> {
    let name = format!("agentoffice-run-{}", util::hex(&util::random_bytes::<4>()));
    let made = std::env::temp_dir().join(&name);
    std::fs::create_dir(&made).map_err(|e| GitError::Failed(format!("Cannot create Git candidate worktree: {e}")))?;
    let scratch = realpath(&made)?;
    let execution_path = scratch.join("checkout");
    let mut safe: String =
        run_id.chars().map(|c| if c.is_ascii_alphanumeric() || c == '_' || c == '-' { c } else { '-' }).take(32).collect();
    if safe.is_empty() {
        safe = "run".into();
    }
    let branch = format!("agentoffice/run-{safe}-{}", &name[name.len() - 6..]);
    if let Err(e) = git(workspace, &["worktree", "add", "-b", &branch, &text(&execution_path), from]).await {
        let _ = std::fs::remove_dir(&scratch);
        return fail(format!("Cannot create Git candidate worktree: {e}"));
    }
    Ok((branch, execution_path, scratch))
}

impl RunIntegration {
    fn base(&self) -> Base {
        Base {
            workspace: text(&self.workspace),
            repository: self.repository.clone(),
            original_branch: self.original_branch.clone(),
            original_sha: self.original_head.clone(),
        }
    }

    /// `RunIntegration.open`.
    pub async fn open(workspace_path: &Path, run_id: &str) -> R<RunIntegration> {
        let workdir = realpath(workspace_path)?;
        let top = git(&workdir, &["rev-parse", "--show-toplevel"]).await?;
        let workspace = realpath(Path::new(line(&top)))?;
        let repository = common_dir(&workspace).await?;
        let original_branch =
            checked_out_branch(&workspace).await.map_err(|e| GitError::Failed(format!("Cannot start on a detached Git HEAD: {e}")))?;
        let original_head = head(&workspace).await?;
        let (candidate_branch, execution_path, scratch) = new_candidate(&workspace, run_id, &original_head).await?;
        Ok(RunIntegration {
            workspace,
            repository,
            original_branch,
            original_head: original_head.clone(),
            candidate_branch,
            execution_path,
            scratch,
            state: Mutex::new(State { integrated: original_head, removed: false, closed: false }),
            origin: None,
        })
    }

    /// A candidate of its own that goes on from this one as it is now. This one stays as it is, whatever comes of the other.
    pub async fn fork(self: &Arc<Self>, run_id: &str) -> R<RunIntegration> {
        let from = self.source_ref().await;
        let (candidate_branch, execution_path, scratch) = new_candidate(&self.workspace, run_id, &from).await?;
        Ok(RunIntegration {
            workspace: self.workspace.clone(),
            repository: self.repository.clone(),
            original_branch: self.original_branch.clone(),
            original_head: self.original_head.clone(),
            candidate_branch,
            execution_path,
            scratch,
            state: Mutex::new(State { integrated: from, removed: false, closed: false }),
            origin: Some(self.clone()),
        })
    }

    /// The candidate this one was forked from.
    pub fn origin(&self) -> Option<Arc<RunIntegration>> {
        self.origin.clone()
    }

    /// `RunIntegration.reconnect`: take over the candidate a run kept across a restart.
    pub async fn reconnect(base: &Base, candidate_path: &Path, candidate_branch: &str, candidate_sha: &str) -> R<RunIntegration> {
        RunIntegration::reconnect_in(&Answers::never_reused(), base, candidate_path, candidate_branch, candidate_sha).await
    }

    /// [`RunIntegration::reconnect`] as a part of a larger check. The candidate keeps none of its answers.
    pub async fn reconnect_in(
        answers: &Answers,
        base: &Base,
        candidate_path: &Path,
        candidate_branch: &str,
        candidate_sha: &str,
    ) -> R<RunIntegration> {
        #[cfg(test)]
        if answers.before {
            return before::reconnect(base, candidate_path, candidate_branch, candidate_sha).await;
        }
        let workspace = realpath(Path::new(&base.workspace))?;
        let scratch = candidate_path.parent().map(Path::to_path_buf).unwrap_or_default();
        let scratch_name = scratch.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let tail: String = scratch_name.chars().rev().take(6).collect::<Vec<_>>().into_iter().rev().collect();
        if candidate_path == workspace
            || candidate_path.file_name().is_none_or(|n| n != "checkout")
            || !scratch_name.starts_with("agentoffice-run-")
            || !candidate_branch.starts_with("agentoffice/run-")
            || !candidate_branch.ends_with(&format!("-{tail}"))
        {
            return fail("Unexpected Git candidate worktree path or branch");
        }
        let fixed = Base { workspace: text(&workspace), ..base.clone() };
        answers.check_target(&fixed).await?;
        let run = RunIntegration {
            workspace,
            repository: base.repository.clone(),
            original_branch: base.original_branch.clone(),
            original_head: base.original_sha.clone(),
            candidate_branch: candidate_branch.into(),
            execution_path: candidate_path.into(),
            scratch,
            state: Mutex::new(State { integrated: candidate_sha.into(), removed: false, closed: false }),
            origin: None,
        };
        {
            let state = run.state.lock().await;
            run.check_recovery_candidate(answers, &state).await?;
        }
        Ok(run)
    }

    async fn check_recovery_candidate(&self, answers: &Answers, state: &State) -> R<()> {
        if state.closed || state.removed {
            return fail("Git candidate worktree is closed");
        }
        if realpath(&self.execution_path)? != self.execution_path {
            return fail("Git candidate worktree path changed");
        }
        let reference = format!("refs/heads/{}", self.candidate_branch);
        let candidate = answers.registered_head(&self.base(), &self.execution_path, &reference).await?;
        if candidate != state.integrated || !answers.is_clean(&self.execution_path).await? {
            return fail("Git candidate HEAD or worktree changed since the last integration");
        }
        answers.assert_commits(&self.execution_path, &[&self.original_head]).await?;
        answers.assert_ancestor(&self.execution_path, &self.original_head, &candidate).await
    }

    /// `assertReady`: asked anew every time, whatever a check found a moment ago.
    pub async fn assert_ready(&self) -> R<()> {
        let state = self.state.lock().await;
        if check_target(&self.base()).await? != self.original_head {
            return fail("Original Git HEAD changed since the run started");
        }
        self.check_recovery_candidate(&Answers::never_reused(), &state).await
    }

    /// Whether the candidate is there as this run left it: work tree, branch and commit. `false` also when Git does not say.
    pub async fn stands(&self) -> bool {
        self.assert_candidate(&*self.state.lock().await).await.is_ok()
    }

    /// Whether the candidate's commit is on its branch, whatever became of the work tree.
    pub async fn on_its_branch(&self) -> bool {
        let state = self.state.lock().await;
        let reference = format!("refs/heads/{}", self.candidate_branch);
        assert_ancestor(&self.workspace, &state.integrated, &reference).await.is_ok()
    }

    /// `sourceRef`: the candidate's current commit.
    pub async fn source_ref(&self) -> String {
        self.state.lock().await.integrated.clone()
    }

    /// `verifyDelivery`: the files a task's commits changed, refused when outside its scope or
    /// changed again by a later integration.
    pub async fn verify_delivery(
        &self,
        answers: &Answers,
        base: &str,
        before: &str,
        after: &str,
        scope: Option<&[String]>,
    ) -> R<Vec<String>> {
        #[cfg(test)]
        if answers.before {
            return before::verify_delivery(self, base, before, after, scope).await;
        }
        let state = self.state.lock().await;
        let cwd = &self.execution_path;
        let allowed = normalize_scope(scope)?;
        self.check_recovery_candidate(answers, &state).await?;
        answers.assert_commits(cwd, &[base, before, after]).await?;
        answers.assert_ancestor(cwd, &self.original_head, base).await?;
        answers.assert_ancestor(cwd, base, before).await?;
        answers.assert_ancestor(cwd, before, after).await?;
        answers.assert_ancestor(cwd, after, &state.integrated).await?;
        if before == after {
            return Ok(vec![]);
        }
        let changed = changed_paths(cwd, before, after).await?;
        assert_scope(&changed, allowed.as_deref())?;
        if allowed.is_some() {
            assert_scope(&history_paths(cwd, before, after).await?, allowed.as_deref())?;
        }
        let mut subsequent: BTreeSet<String> = changed_paths(cwd, after, &state.integrated).await?.into_iter().collect();
        subsequent.extend(history_paths(cwd, after, &state.integrated).await?);
        let overwritten: Vec<String> = changed.iter().filter(|f| subsequent.contains(*f)).cloned().collect();
        if !overwritten.is_empty() {
            return Err(GitError::DeliveryChanged(overwritten));
        }
        Ok(changed)
    }

    async fn assert_candidate(&self, state: &State) -> R<()> {
        if state.closed || state.removed {
            return fail("Git candidate worktree is closed");
        }
        let branch = checked_out_branch(&self.execution_path).await?;
        let sha = head(&self.execution_path).await?;
        if branch != format!("refs/heads/{}", self.candidate_branch) || sha != state.integrated || !is_clean(&self.execution_path).await? {
            return fail("Git candidate worktree, branch, or HEAD changed outside this run");
        }
        Ok(())
    }

    async fn child_head(&self, ctx: &Context, cwd: &Path) -> R<String> {
        let branch = checked_out_branch(cwd).await?;
        let sha = head(cwd).await?;
        let list = git(&self.workspace, &["worktree", "list", "--porcelain", "-z"]).await?;
        let registered = list.split("\0\0").any(|block| {
            let fields = paths(block);
            fields.first().and_then(|f| f.strip_prefix("worktree ")).is_some_and(|p| same_path(p, cwd))
                && fields.iter().any(|f| *f == format!("branch {branch}"))
        });
        if !registered || Some(branch.as_str()) != ctx.branch_name.as_ref().map(|b| format!("refs/heads/{b}")).as_deref() {
            return fail("Git child worktree or branch does not match the assigned context");
        }
        Ok(sha)
    }

    /// `stage`: commit what the task's work tree holds and merge it into the candidate. With
    /// `blobs` (`readbackBlobs`), the commit must hold exactly the files that were read back.
    pub async fn stage(&self, ctx: &Context, expected_base: &str, write_scope: Option<&[String]>, blobs: Option<Blobs>) -> R<Staged> {
        let mut state = self.state.lock().await;
        let branch = ctx.branch_name.clone().unwrap_or_default();
        if !ctx.is_git_worktree || branch.is_empty() {
            return fail("A Git child worktree and branch are required");
        }
        if !is_full_sha(expected_base) || ctx.base_commit.as_deref() != Some(expected_base) {
            return fail("The Git child worktree does not match the expected base");
        }
        let scope = normalize_scope(write_scope)?;
        let scope = scope.as_deref();
        self.assert_candidate(&state).await?;
        let cwd = realpath(&ctx.execution_path)?;
        let source = realpath(Path::new(line(&git(&ctx.workspace_path, &["rev-parse", "--show-toplevel"]).await?)))?;
        let child_repository = common_dir(&cwd).await?;
        if cwd == self.workspace || cwd == self.execution_path || source != self.workspace || child_repository != self.repository {
            return fail("Git child worktree does not belong to this run workspace");
        }
        let child = self.child_head(ctx, &cwd).await?;
        assert_ancestor(&cwd, expected_base, &child).await?;
        assert_ancestor(&self.execution_path, expected_base, &state.integrated).await?;
        assert_history_scope(&cwd, expected_base, &child, scope).await?;
        let tracked = git(&cwd, &["diff", "--name-only", "-z", "--no-renames", "HEAD", "--"]).await?;
        let indexed = git(&cwd, &["diff", "--cached", "--name-only", "-z", "--no-renames", "HEAD", "--"]).await?;
        let other = git(&cwd, &["ls-files", "--others", "--exclude-standard", "-z", "--"]).await?;
        let untracked: Vec<String> = paths(&other)
            .into_iter()
            .filter(|f| !(ctx.shared_links.contains(f) && cwd.join(f).symlink_metadata().is_ok_and(|m| m.file_type().is_symlink())))
            .collect();
        let modified: Vec<String> = paths(&tracked).into_iter().chain(paths(&indexed)).collect();
        assert_scope(&[modified.clone(), untracked.clone()].concat(), scope)?;
        if !modified.is_empty() {
            git(&cwd, &["add", "-u", "--"]).await?;
        }
        for chunk in untracked.chunks(64) {
            let mut args = vec!["--literal-pathspecs", "add", "--"];
            args.extend(chunk.iter().map(String::as_str));
            git(&cwd, &args).await?;
        }
        let staged = paths(&git(&cwd, &["diff", "--cached", "--name-only", "-z", "--no-renames", "HEAD", "--"]).await?);
        assert_scope(&staged, scope)?;
        if !staged.is_empty() {
            git(&cwd, &["commit", "-m", &format!("chore(agentoffice): stage {branch}")]).await?;
        }
        let snapshot = self.child_head(ctx, &cwd).await?;
        assert_ancestor(&cwd, &child, &snapshot).await?;
        assert_history_scope(&cwd, &child, &snapshot, scope).await?;
        // Compare the immutable commit, not another read of a mutable working tree.
        if let Some(blobs) = &blobs {
            super::readback::verify_staged(&cwd, expected_base, &snapshot, blobs).await?;
        }
        let previous = state.integrated.clone();
        if git(&cwd, &["diff", "--name-only", "-z", expected_base, &snapshot, "--"]).await?.is_empty() {
            return Ok(Staged { sha: previous.clone(), before: previous, files: vec![] });
        }
        self.assert_candidate(&state).await?;
        let exec = &self.execution_path;
        let merge_base = git(exec, &["merge-base", &previous, &snapshot]).await?.trim().to_string();
        let merged: R<()> = async {
            if merge_base == previous {
                assert_scope(&paths(&git(exec, &["diff", "--name-only", "-z", "--no-renames", &previous, &snapshot, "--"]).await?), scope)?;
                git(exec, &["merge", "--ff-only", "--no-autostash", "--no-overwrite-ignore", &snapshot]).await?;
            } else if merge_base != snapshot {
                git(exec, &["merge", "--no-ff", "--no-commit", "--no-autostash", "--no-overwrite-ignore", &snapshot]).await?;
                let result = git(exec, &["diff", "--cached", "--name-only", "-z", "--no-renames", &previous, "--"]).await?;
                assert_scope(&paths(&result), scope)?;
                git(exec, &["commit", "--no-edit"]).await?;
            }
            Ok(())
        }
        .await;
        if let Err(e) = merged {
            if git(exec, &["rev-parse", "--verify", "MERGE_HEAD"]).await.is_ok_and(|o| !o.trim().is_empty()) {
                let _ = git(exec, &["merge", "--abort"]).await;
            }
            return fail(format!("Git candidate merge failed for {branch}: {e}"));
        }
        state.integrated = head(exec).await?;
        let files = paths(&git(exec, &["diff", "--name-only", "-z", "--no-renames", &previous, &state.integrated, "--"]).await?);
        Ok(Staged { sha: state.integrated.clone(), before: previous, files })
    }

    /// `publish`: fast-forward the original branch to the verified candidate. Never an error:
    /// a refusal comes back as the note.
    pub async fn publish(&self, expected: &str) -> (bool, Option<String>) {
        let state = self.state.lock().await;
        let result: R<bool> = async {
            if expected != state.integrated {
                return fail("Verified SHA does not match the Git candidate");
            }
            self.assert_candidate(&state).await?;
            let branch = checked_out_branch(&self.workspace).await?;
            let sha = head(&self.workspace).await?;
            if branch != self.original_branch || sha != self.original_head {
                return fail("Original Git branch or HEAD changed since the run started");
            }
            if !is_clean(&self.workspace).await? {
                return fail("Original Git worktree has uncommitted changes");
            }
            if sha == expected {
                return Ok(false);
            }
            git(&self.workspace, &["merge", "--ff-only", "--no-autostash", "--no-overwrite-ignore", expected]).await?;
            if checked_out_branch(&self.workspace).await? != self.original_branch || head(&self.workspace).await? != expected {
                return fail("Published Git branch or HEAD does not match the verified candidate");
            }
            Ok(true)
        }
        .await;
        match result {
            Ok(true) => (true, None),
            Ok(false) => (false, Some("Git candidate has no commits to publish".into())),
            Err(e) => (false, Some(format!("{e} ({})", self.candidate_branch))),
        }
    }

    /// Whether the original branch is at `sha` by now, whatever `publish` could confirm; `None` when Git
    /// does not say.
    pub async fn target_is_at(&self, sha: &str) -> Option<bool> {
        if sha == self.original_head {
            return Some(false);
        }
        // The branch itself: HEAD may be at `sha` on another one, or on none.
        let now = git(&self.workspace, &["rev-parse", "--verify", &self.original_branch]).await;
        now.ok().map(|now| now.trim() == sha)
    }

    /// Keeps `stage` and `publish` waiting while the answer is held.
    #[cfg(test)]
    pub(super) async fn hold_steps(&self) -> Box<dyn Send + '_> {
        Box::new(self.state.lock().await)
    }

    /// `close`: remove the candidate work tree and, unless kept, its branch. A candidate that is
    /// quarantined, or that processes still use (they are only reported), is quarantined and kept
    /// with its branch; the call then fails so the caller reports where it stays (TS
    /// `close(keepCandidate, guard)`).
    pub async fn close(&self, keep_candidate: bool) -> R<()> {
        let mut state = self.state.lock().await;
        if state.closed {
            return Ok(());
        }
        if !state.removed {
            if let Err(e) = self.assert_candidate(&state).await {
                return fail(format!("Git candidate worktree not removed ({}): {e}", self.execution_path.display()));
            }
            if crate::worktree_quarantine::guard_candidate(&self.execution_path, &self.workspace).await {
                state.closed = true;
                return fail(format!(
                    "Git candidate worktree quarantined, not removed: processes remain inside ({}); branch {} kept",
                    self.execution_path.display(),
                    self.candidate_branch
                ));
            }
            if let Err(e) = git(&self.workspace, &["worktree", "remove", &text(&self.execution_path)]).await {
                return fail(format!("Git candidate worktree not removed ({}): {e}", self.execution_path.display()));
            }
            state.removed = true;
            let _ = std::fs::remove_dir(&self.scratch);
        }
        if !keep_candidate {
            let reference = format!("refs/heads/{}", self.candidate_branch);
            let sha = git(&self.workspace, &["rev-parse", "--verify", &reference]).await?.trim().to_string();
            if sha != state.integrated {
                return fail(format!("Git candidate branch changed; not deleting {}", self.candidate_branch));
            }
            // git compares again, so a branch moved after the check above is not deleted either.
            let deleted = worktree::delete_branch(&self.workspace, &self.candidate_branch, Some(&sha), GIT_TIME_LIMIT).await;
            if !deleted.ok {
                return fail(format!("Git candidate branch not deleted ({}): {}", self.candidate_branch, deleted.stderr.trim()));
            }
        }
        state.closed = true;
        Ok(())
    }
}

#[cfg(test)]
#[path = "git_run_before.rs"]
mod before;

#[cfg(test)]
#[path = "git_run_tests.rs"]
mod tests;
