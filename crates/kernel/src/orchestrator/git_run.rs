//! The Git candidate of one managed run (`RunIntegration` of pty/run-integration.ts): a branch in a
//! fresh work tree under the OS temp folder that collects each task's commits. Only `publish`
//! touches the original work tree, and only as a fast-forward of a verified commit. Every
//! operation of one candidate runs alone (the TypeScript promise queue is a mutex here).

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::Mutex;

use super::readback::Blobs;
use crate::util;
pub use crate::worktree::Answers;
use crate::worktree::leftovers::{Item, look};
use crate::worktree::{self, Context, Ended, NoAnswer, NoStart, Place, WorkTree};

pub(super) const GIT_TIME_LIMIT: Duration = Duration::from_secs(30);
const PREVIEW_BYTES: usize = 8192;

/// Why an integration step was refused.
#[derive(Debug, Clone, PartialEq)]
pub enum GitError {
    Failed(String),
    /// Git gave no answer, so nothing is known about what was asked. Never to be told as a mismatch.
    NoAnswer(NoAnswer),
    /// The folder is not one work can start from. As a refusal of a check it only says which case it is; what to
    /// do next is for the caller that wanted to start (`NoStart` itself tells it).
    NoStart(NoStart),
    /// `DeliveryChangedError`: a later integration changed files a task delivered.
    DeliveryChanged(Vec<String>),
    /// All the files that lie outside of the write scope. `merging`: the member's branch, when that showed only as its
    /// work was merged.
    OutOfScope {
        files: Vec<String>,
        merging: Option<String>,
    },
    /// The original branch is at `head` and its work tree has uncommitted changes.
    Unclean {
        head: String,
    },
}

impl std::fmt::Display for GitError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            GitError::Failed(m) => f.write_str(m),
            GitError::NoAnswer(silent) => write!(f, "{silent}，没能核对"),
            GitError::NoStart(why) => f.write_str(why.what()),
            GitError::DeliveryChanged(_) => f.write_str("交付的文件后来又被改动了"),
            GitError::OutOfScope { files, merging } => {
                if let Some(branch) = merging {
                    write!(f, "{branch} 的成果没能收进来：")?;
                }
                write!(f, "改动超出了写入范围：{}", serde_json::to_string(files.first().map_or("", String::as_str)).unwrap_or_default())
            }
            GitError::Unclean { .. } => f.write_str("项目文件夹里有没提交的改动"),
        }
    }
}

impl From<String> for GitError {
    fn from(m: String) -> Self {
        GitError::Failed(m)
    }
}

impl From<NoAnswer> for GitError {
    fn from(silent: NoAnswer) -> Self {
        GitError::NoAnswer(silent)
    }
}

type R<T> = Result<T, GitError>;

fn fail<T>(m: impl Into<String>) -> R<T> {
    Err(GitError::Failed(m.into()))
}

/// Has Git do something. That it failed says nothing about the repository: some of it may have been done.
async fn act(cwd: &Path, args: &[&str]) -> R<()> {
    act_within(cwd, args, GIT_TIME_LIMIT).await
}

async fn act_within(cwd: &Path, args: &[&str], limit: Duration) -> R<()> {
    super::review::clear_manifest_cache_for(cwd);
    let res = worktree::git_limited(cwd, args, limit).await.done().map_err(|why| match why.ended {
        Ended::Exited => GitError::Failed(format!("git {} 没有做成：{why}", args.first().unwrap_or(&""))),
        _ => GitError::NoAnswer(why),
    });
    super::review::clear_manifest_cache_for(cwd);
    res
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

fn anew() -> Answers {
    Answers::within(GIT_TIME_LIMIT)
}

async fn assert_ancestor(answers: &Answers, cwd: &Path, base: &str, tip: &str) -> R<()> {
    if answers.contains(cwd, tip, base).await? { Ok(()) } else { fail(NOT_BELOW) }
}

/// Every one names a commit object by its full SHA.
async fn assert_commits(answers: &Answers, cwd: &Path, shas: &[&str]) -> R<()> {
    if answers.are_commits(cwd, shas).await? { Ok(()) } else { fail("提交记录对不上：仓库里没有这样一个提交") }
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
            return fail(format!("写入范围不对：{}", serde_json::to_string(entry).unwrap_or_default()));
        }
        out.push(n);
    }
    Ok(Some(out))
}

/// Those of `changed` that a scope as [`normalize_scope`] gives it does not have, each once.
pub fn outside(changed: &[String], scope: Option<&[String]>) -> Vec<String> {
    let Some(scope) = scope else { return vec![] };
    let mut files: Vec<String> = Vec::new();
    for file in changed.iter().filter(|f| !scope.iter().any(|e| *f == e || f.starts_with(&format!("{e}/")))) {
        if !files.contains(file) {
            files.push(file.clone());
        }
    }
    files
}

/// `assertScope`.
pub fn assert_scope(changed: &[String], scope: Option<&[String]>) -> R<()> {
    let files = outside(changed, scope);
    if files.is_empty() { Ok(()) } else { Err(GitError::OutOfScope { files, merging: None }) }
}

async fn assert_history_scope(answers: &Answers, cwd: &Path, base: &str, tip: &str, scope: Option<&[String]>) -> R<()> {
    if scope.is_none() {
        return Ok(());
    }
    assert_scope(&answers.touched(cwd, base, tip).await?, scope)
}

/// The approval facts a recovery checks the Git state against (`RecoveryGitBase`).
#[derive(Debug, Clone, Default)]
pub struct Base {
    pub workspace: String,
    pub repository: String,
    pub original_branch: String,
    pub original_sha: String,
}

const NOT_BELOW: &str = "提交历史对不上：原来的起点不在它的历史里";
const MISMATCH: &str = "仓库、工作树或分支和恢复记录对不上";

/// The common Git folder, branch and commit of a work tree.
struct Standing {
    repository: String,
    branch: String,
    sha: String,
}

/// Where the folder is, refused unless that is on a branch with a commit.
async fn standing(answers: &Answers, cwd: &Path) -> R<Standing> {
    match answers.place(cwd).await? {
        Place::Branch { common, branch, sha } => Ok(Standing { repository: text(&realpath(&common)?), branch, sha }),
        Place::Nowhere => Err(GitError::NoStart(NoStart::NotGit)),
        Place::Unborn => Err(GitError::NoStart(NoStart::NoCommit)),
        Place::Adrift => Err(GitError::NoStart(NoStart::Adrift)),
        Place::Detached { .. } => fail("项目没有停在分支上"),
    }
}

/// Whether `cwd` is a registered work tree root. Git gives no list at all while one registration of the many cannot be
/// read (its `commondir`); this one's own says the same then. The caller knows its repository, branch and commit from
/// Git, which came to them through that registration.
async fn has_its_entry(answers: &Answers, workspace: &Path, cwd: &Path, is_it: &(dyn Fn(&WorkTree) -> bool + Send + Sync)) -> R<bool> {
    match answers.work_tree(workspace, is_it).await {
        Ok(found) => Ok(found.is_some()),
        Err(silent) if silent.ended == Ended::Exited && worktree::registers(cwd) => Ok(true),
        Err(silent) => Err(silent.into()),
    }
}

/// `registeredHead`: only a work tree root the original repository registered counts.
async fn registered_head(answers: &Answers, base: &Base, cwd: &Path, reference: &str) -> R<String> {
    let at = standing(answers, cwd).await?;
    let workspace = Path::new(&base.workspace);
    let is_it = |t: &WorkTree| t.branch.as_deref() == Some(reference) && t.head == at.sha && same_path(&t.path, cwd);
    let registered = has_its_entry(answers, workspace, cwd, &is_it).await?;
    if at.repository != base.repository || !registered || at.branch != reference || !reference.starts_with("refs/heads/") {
        return fail(MISMATCH);
    }
    Ok(at.sha)
}

/// `checkTarget`: the original branch's head, refused when its work tree is not clean.
pub async fn check_target_in(answers: &Answers, base: &Base) -> R<String> {
    #[cfg(test)]
    if answers.before {
        return before::check_target(base).await;
    }
    let workspace = realpath(Path::new(&base.workspace))?;
    let current = registered_head(answers, base, &workspace, &base.original_branch).await?;
    if !answers.status(&workspace).await?.is_clean() {
        return Err(GitError::Unclean { head: current });
    }
    Ok(current)
}

async fn attempt_preview(cwd: &Path, base: &str, untracked: &[String]) -> R<String> {
    let too_large = "差异超过 8 KiB，请在本地工作树查看。".to_string();
    let Some(mut preview) = anew().patch(cwd, base, PREVIEW_BYTES).await? else { return Ok(too_large) };
    for file in untracked {
        preview.push_str(&format!("?? {}\n", serde_json::to_string(file).unwrap_or_default()));
    }
    Ok(if preview.len() > PREVIEW_BYTES { too_large } else { preview })
}

/// [`check_target_in`], asked anew.
pub async fn check_target(base: &Base) -> R<String> {
    check_target_in(&anew(), base).await
}

/// `targetHead`.
pub async fn target_head(base: &Base) -> R<String> {
    registered_head(&anew(), base, &realpath(Path::new(&base.workspace))?, &base.original_branch).await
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
        return fail("成员的工作目录不对");
    }
    registered_head(answers, base, &workspace, &base.original_branch).await?;
    let tip = registered_head(answers, base, &cwd, &format!("refs/heads/{branch}")).await?;
    assert_commits(answers, &cwd, &[&base.original_sha, from]).await?;
    assert_ancestor(answers, &cwd, &base.original_sha, from).await?;
    assert_ancestor(answers, &cwd, from, &tip).await?;
    let committed = answers.changed_on_the_way(&cwd, from, &tip).await?;
    let indexed = answers.indexed(&cwd, &tip).await?;
    let unstaged = answers.unstaged(&cwd).await?;
    let untracked = answers.untracked(&cwd).await?;
    let preview = attempt_preview(&cwd, from, &untracked).await?;
    let all: BTreeSet<String> = committed.into_iter().chain(indexed).chain(unstaged).chain(untracked).collect();
    Ok((all.into_iter().collect(), preview))
}

/// Checks whether `candidate` is the exact commit produced by staging `snapshot` onto `before`
/// (either fast-forward `candidate == snapshot` with `before` an ancestor, or a 2-parent merge
/// commit whose parents are `[before, snapshot]`).
async fn is_staged_from(answers: &Answers, exec: &Path, before: &str, snapshot: &str, candidate: &str) -> R<bool> {
    if candidate == before {
        return Ok(false);
    }
    if !answers.contains(exec, candidate, before).await? || !answers.contains(exec, candidate, snapshot).await? {
        return Ok(false);
    }
    if candidate == snapshot {
        return Ok(true);
    }
    let p1 = answers.commit_of(exec, &format!("{candidate}^1")).await?;
    let p2 = answers.commit_of(exec, &format!("{candidate}^2")).await?;
    let p3 = answers.commit_of(exec, &format!("{candidate}^3")).await?;
    Ok(p1.as_deref() == Some(before) && p2.as_deref() == Some(snapshot) && p3.is_none())
}

/// Checks whether `candidate_path` is at an unrecorded recollect commit of one of `pending`
/// `(attempt_path, attempt_branch, attempt_input, blobs)` onto `recorded_sha`.
/// Returns the candidate's actual HEAD SHA if and only if every integrity check passes.
pub async fn unrecorded_recollect_head(
    answers: &Answers,
    base: &Base,
    candidate_path: &Path,
    candidate_branch: &str,
    recorded_sha: &str,
    pending: &[(PathBuf, String, String, Option<Blobs>)],
) -> R<Option<String>> {
    if pending.is_empty() || !is_full_sha(recorded_sha) {
        return Ok(None);
    }
    let workspace = realpath(Path::new(&base.workspace))?;
    let fixed = Base { workspace: text(&workspace), ..base.clone() };
    let exec = realpath(candidate_path)?;
    let reference = format!("refs/heads/{candidate_branch}");
    let candidate = registered_head(answers, &fixed, &exec, &reference).await?;
    if candidate == recorded_sha || !answers.status(&exec).await?.is_clean() {
        return Ok(None);
    }
    assert_commits(answers, &exec, &[&fixed.original_sha, recorded_sha]).await?;
    if !answers.contains(&exec, &candidate, &fixed.original_sha).await? {
        return Ok(None);
    }
    for (attempt_path, attempt_branch, expected_base, blobs) in pending {
        if !attempt_path.is_dir() || attempt_branch.is_empty() || !is_full_sha(expected_base) {
            continue;
        }
        let Ok(cwd) = realpath(attempt_path) else { continue };
        if cwd == workspace || cwd == exec {
            continue;
        }
        let snapshot = match registered_head(answers, &fixed, &cwd, &format!("refs/heads/{attempt_branch}")).await {
            Ok(s) => s,
            Err(e @ GitError::NoAnswer(_)) => return Err(e),
            Err(GitError::Failed(_))
            | Err(GitError::NoStart(_))
            | Err(GitError::DeliveryChanged(_))
            | Err(GitError::OutOfScope { .. })
            | Err(GitError::Unclean { .. }) => continue,
        };
        if !answers.status(&cwd).await?.is_clean() {
            continue;
        }
        if !answers.contains(&cwd, &snapshot, expected_base).await? {
            continue;
        }
        if let Some(blobs) = blobs {
            match super::readback::verify_staged(&cwd, expected_base, &snapshot, blobs).await {
                Ok(()) => {}
                Err(e @ GitError::NoAnswer(_)) => return Err(e),
                Err(GitError::Failed(_))
                | Err(GitError::NoStart(_))
                | Err(GitError::DeliveryChanged(_))
                | Err(GitError::OutOfScope { .. })
                | Err(GitError::Unclean { .. }) => continue,
            }
        }
        if is_staged_from(answers, &exec, recorded_sha, &snapshot, &candidate).await? {
            return Ok(Some(candidate));
        }
    }
    Ok(None)
}

struct State {
    integrated: String,
    removed: bool,
    closed: bool,
}

/// What was found of something that a run left in Git.
#[derive(Debug, Clone, PartialEq)]
pub enum Found {
    There,
    /// It is gone, or something else was made of it.
    Changed,
    /// Nobody knows, and why: never to be told as one of the others.
    Unchecked(String),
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
    /// How long the merge into the project may take; other than [`GIT_TIME_LIMIT`] in tests only.
    merge_limit: Duration,
}

/// A new branch at `from`, in a work tree of its own in a fresh folder of the temp folder: branch, work tree, folder.
async fn new_candidate(workspace: &Path, run_id: &str, from: &str) -> R<(String, PathBuf, PathBuf)> {
    let name = format!("agentoffice-run-{}", util::hex(&util::random_bytes::<4>()));
    let made = std::env::temp_dir().join(&name);
    std::fs::create_dir(&made).map_err(|e| GitError::Failed(format!("没能建好存放成果的工作目录：{e}")))?;
    let scratch = realpath(&made)?;
    let execution_path = scratch.join("checkout");
    let mut safe: String =
        run_id.chars().map(|c| if c.is_ascii_alphanumeric() || c == '_' || c == '-' { c } else { '-' }).take(32).collect();
    if safe.is_empty() {
        safe = "run".into();
    }
    let branch = format!("agentoffice/run-{safe}-{}", &name[name.len() - 6..]);
    if let Err(e) = act(workspace, &["worktree", "add", "-b", &branch, &text(&execution_path), from]).await {
        let _ = std::fs::remove_dir(&scratch);
        return Err(e);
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

    /// The project a run can start on, or why it cannot; changes nothing.
    pub async fn target(workspace_path: &Path) -> R<Base> {
        worktree::can_look(workspace_path).map_err(GitError::NoStart)?;
        let answers = Answers::of_one_check(GIT_TIME_LIMIT);
        let real = realpath(workspace_path)?;
        if let Some((Place::Branch { common, branch, sha }, top)) = answers.target_place(&real).await? {
            let workspace = realpath(&top)?;
            return Ok(Base {
                workspace: text(&workspace),
                repository: text(&realpath(&common)?),
                original_branch: branch,
                original_sha: sha,
            });
        }
        let at = standing(&answers, &real).await?;
        // There is no top to ask for in the storage of a repository.
        if !answers.in_work_tree(workspace_path).await? {
            return Err(GitError::NoStart(NoStart::Storage));
        }
        let workspace = realpath(&answers.top(workspace_path).await?)?;
        Ok(Base { workspace: text(&workspace), repository: at.repository, original_branch: at.branch, original_sha: at.sha })
    }

    /// `RunIntegration.open`: [`RunIntegration::target`] and [`RunIntegration::open_at`].
    #[cfg(test)]
    pub async fn open(workspace_path: &Path, run_id: &str) -> R<RunIntegration> {
        Self::open_at(Self::target(workspace_path).await?, run_id).await
    }

    /// The second half of [`RunIntegration::open`]: only here something is made in the repository.
    pub async fn open_at(target: Base, run_id: &str) -> R<RunIntegration> {
        let Base { workspace, repository, original_branch, original_sha: original_head } = target;
        let workspace = PathBuf::from(workspace);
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
            merge_limit: GIT_TIME_LIMIT,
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
            merge_limit: self.merge_limit,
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
            return fail("存放成果的工作目录或分支不是程序建的那个");
        }
        let fixed = Base { workspace: text(&workspace), ..base.clone() };
        check_target_in(answers, &fixed).await?;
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
            merge_limit: GIT_TIME_LIMIT,
        };
        {
            let state = run.state.lock().await;
            run.check_recovery_candidate(answers, &state).await?;
        }
        Ok(run)
    }

    async fn check_recovery_candidate(&self, answers: &Answers, state: &State) -> R<()> {
        if state.closed || state.removed {
            return fail("存放成果的工作目录已经收掉了");
        }
        if realpath(&self.execution_path)? != self.execution_path {
            return fail("存放成果的工作目录换了位置");
        }
        let reference = format!("refs/heads/{}", self.candidate_branch);
        let candidate = registered_head(answers, &self.base(), &self.execution_path, &reference).await?;
        if candidate != state.integrated || !answers.status(&self.execution_path).await?.is_clean() {
            return fail("存放成果的工作目录在上次收进成果以后又变过了");
        }
        assert_commits(answers, &self.execution_path, &[&self.original_head]).await?;
        assert_ancestor(answers, &self.execution_path, &self.original_head, &candidate).await
    }

    /// `assertReady`: asked anew every time, whatever a check found a moment ago.
    pub async fn assert_ready(&self) -> R<()> {
        let state = self.state.lock().await;
        if check_target(&self.base()).await? != self.original_head {
            return fail("开工以后，项目分支又有了新的提交");
        }
        self.check_recovery_candidate(&anew(), &state).await
    }

    /// Whether the candidate is there as this run left it: work tree, branch and commit.
    pub async fn is_there(&self) -> Found {
        let state = self.state.lock().await;
        // Git cannot be asked in a folder that is not there, and says nothing then.
        if std::fs::symlink_metadata(&self.execution_path).is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound) {
            return Found::Changed;
        }
        match self.assert_candidate(&state).await {
            Ok(()) => Found::There,
            Err(e @ (GitError::NoAnswer(_) | GitError::NoStart(NoStart::Unread))) => Found::Unchecked(e.to_string()),
            Err(GitError::Failed(_) | GitError::NoStart(_) | GitError::DeliveryChanged(_) | GitError::Unclean { .. }) => Found::Changed,
            Err(GitError::OutOfScope { .. }) => Found::Changed,
        }
    }

    /// Whether the candidate's commit is on its branch, whatever became of the work tree.
    pub async fn on_its_branch(&self) -> Found {
        let state = self.state.lock().await;
        let answers = anew();
        let on_it = async {
            let Some(tip) = answers.tip(&self.workspace, &format!("refs/heads/{}", self.candidate_branch)).await? else {
                return Ok(false);
            };
            Ok(tip == state.integrated || answers.contains(&self.workspace, &tip, &state.integrated).await?)
        };
        match on_it.await {
            Ok(true) => Found::There,
            Ok(false) => Found::Changed,
            Err(silent) => Found::Unchecked(GitError::NoAnswer(silent).to_string()),
        }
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
        assert_commits(answers, cwd, &[base, before, after]).await?;
        assert_ancestor(answers, cwd, &self.original_head, base).await?;
        assert_ancestor(answers, cwd, base, before).await?;
        assert_ancestor(answers, cwd, before, after).await?;
        assert_ancestor(answers, cwd, after, &state.integrated).await?;
        if before == after {
            return Ok(vec![]);
        }
        let changed = answers.changed(cwd, before, after).await?;
        assert_scope(&changed, allowed.as_deref())?;
        if allowed.is_some() {
            assert_scope(&answers.changed_on_the_way(cwd, before, after).await?, allowed.as_deref())?;
        }
        let mut subsequent: BTreeSet<String> = answers.changed(cwd, after, &state.integrated).await?.into_iter().collect();
        subsequent.extend(answers.changed_on_the_way(cwd, after, &state.integrated).await?);
        let overwritten: Vec<String> = changed.iter().filter(|f| subsequent.contains(*f)).cloned().collect();
        if !overwritten.is_empty() {
            return Err(GitError::DeliveryChanged(overwritten));
        }
        Ok(changed)
    }

    async fn assert_candidate(&self, state: &State) -> R<()> {
        self.assert_candidate_in(&anew(), state).await
    }

    async fn assert_candidate_in(&self, answers: &Answers, state: &State) -> R<()> {
        if state.closed || state.removed {
            return fail("存放成果的工作目录已经收掉了");
        }
        let at = answers.place(&self.execution_path).await?;
        let ours = matches!(&at, Place::Branch { branch, sha, .. }
            if branch.strip_prefix("refs/heads/") == Some(self.candidate_branch.as_str()) && *sha == state.integrated);
        if !ours || !answers.status(&self.execution_path).await?.is_clean() {
            return fail("存放成果的工作目录、分支或提交被这一轮以外的操作改过");
        }
        Ok(())
    }

    async fn child_head_in(&self, answers: &Answers, ctx: &Context, cwd: &Path) -> R<String> {
        const OTHER: &str = "成员的工作目录或分支不是派给它的那个";
        let Place::Branch { branch, sha, .. } = answers.place(cwd).await? else { return fail(OTHER) };
        let is_it = |t: &WorkTree| t.branch.as_ref() == Some(&branch) && same_path(&t.path, cwd);
        let registered = has_its_entry(answers, &self.workspace, cwd, &is_it).await?;
        if !registered || Some(branch.as_str()) != ctx.branch_name.as_ref().map(|b| format!("refs/heads/{b}")).as_deref() {
            return fail(OTHER);
        }
        Ok(sha)
    }

    /// `stage`: commit what the task's work tree holds and merge it into the candidate. With
    /// `blobs` (`readbackBlobs`), the commit must hold exactly the files that were read back.
    pub async fn stage(&self, ctx: &Context, expected_base: &str, write_scope: Option<&[String]>, blobs: Option<Blobs>) -> R<Staged> {
        let mut state = self.state.lock().await;
        let branch = ctx.branch_name.clone().unwrap_or_default();
        if !ctx.is_git_worktree || branch.is_empty() {
            return fail("成员没有自己的 git 工作目录和分支");
        }
        if !is_full_sha(expected_base) || ctx.base_commit.as_deref() != Some(expected_base) {
            return fail("成员工作目录的起点和派工时不一样");
        }
        let scope = normalize_scope(write_scope)?;
        let scope = scope.as_deref();
        // Phase 1 (read-only before any git add/commit/merge): share one Answers instance.
        let pre = Answers::of_one_check(GIT_TIME_LIMIT);
        self.assert_candidate_in(&pre, &state).await?;
        let cwd = realpath(&ctx.execution_path)?;
        let source = realpath(&pre.top(&ctx.workspace_path).await?)?;
        let child_repository = match pre.place(&cwd).await? {
            Place::Branch { common, .. } => text(&realpath(&common)?),
            Place::Nowhere => String::new(),
            _ => match pre.common_dir(&cwd).await? {
                Some(common) => text(&realpath(Path::new(&common))?),
                None => String::new(),
            },
        };
        if cwd == self.workspace || cwd == self.execution_path || source != self.workspace || child_repository != self.repository {
            return fail("成员的工作目录不属于这个项目");
        }
        let child = self.child_head_in(&pre, ctx, &cwd).await?;
        assert_ancestor(&pre, &cwd, expected_base, &child).await?;
        assert_ancestor(&pre, &self.execution_path, expected_base, &state.integrated).await?;
        assert_history_scope(&pre, &cwd, expected_base, &child, scope).await?;
        let (modified, raw_untracked) = pre.status(&cwd).await?.partitioned();
        let untracked: Vec<String> = raw_untracked
            .into_iter()
            .filter(|f| !(ctx.shared_links.contains(f) && cwd.join(f).symlink_metadata().is_ok_and(|m| m.file_type().is_symlink())))
            .collect();
        let own = |files: &[String]| super::nested::none_in(&cwd, files.iter().map(String::as_str)).map_err(GitError::Failed);
        own(&untracked)?;
        own(&modified)?;
        assert_scope(&[modified.clone(), untracked.clone()].concat(), scope)?;
        // Git would tell it in its own English, or take the content of `a` for that of `a.`.
        if let Some(why) = untracked.iter().find_map(|file| crate::local::names::not_taken(file)) {
            return fail(why);
        }
        drop(pre);
        if !modified.is_empty() {
            act(&cwd, &["add", "-u", "--"]).await?;
        }
        for chunk in untracked.chunks(64) {
            let mut args = vec!["--literal-pathspecs", "add", "--"];
            args.extend(chunk.iter().map(String::as_str));
            act(&cwd, &args).await?;
        }
        // Phase 2 (after add, before commit): ask anew.
        let staged = anew().indexed(&cwd, "HEAD").await?;
        assert_scope(&staged, scope)?;
        if !staged.is_empty() {
            act(&cwd, &["commit", "-m", &format!("chore(agentoffice): stage {branch}")]).await?;
        }
        // Phase 3 (after commit, before merge): share one read-only Answers instance.
        let post_commit = Answers::of_one_check(GIT_TIME_LIMIT);
        let snapshot = self.child_head_in(&post_commit, ctx, &cwd).await?;
        assert_ancestor(&post_commit, &cwd, &child, &snapshot).await?;
        assert_history_scope(&post_commit, &cwd, &child, &snapshot, scope).await?;
        // Compare the immutable commit, not another read of a mutable working tree.
        let delivered = if let Some(blobs) = &blobs {
            super::readback::verify_staged_in(&post_commit, &cwd, expected_base, &snapshot, blobs).await?
        } else {
            post_commit.changed(&cwd, expected_base, &snapshot).await?
        };
        let previous = state.integrated.clone();
        // The member may have committed such files itself.
        own(&delivered)?;
        if delivered.is_empty() {
            return Ok(Staged { sha: previous.clone(), before: previous, files: vec![] });
        }
        self.assert_candidate_in(&post_commit, &state).await?;
        let exec = &self.execution_path;
        let merge_base = post_commit.common_ancestor(exec, &previous, &snapshot).await?;
        let merged: R<()> = async {
            if merge_base == previous {
                if previous == expected_base {
                    assert_scope(&delivered, scope)?;
                } else {
                    assert_scope(&post_commit.changed(exec, &previous, &snapshot).await?, scope)?;
                }
                act(exec, &["merge", "--ff-only", "--no-autostash", "--no-overwrite-ignore", &snapshot]).await?;
            } else if merge_base != snapshot {
                act(exec, &["merge", "--no-ff", "--no-commit", "--no-autostash", "--no-overwrite-ignore", &snapshot]).await?;
                assert_scope(&anew().indexed(exec, &previous).await?, scope)?;
                act(exec, &["commit", "--no-edit"]).await?;
            }
            Ok(())
        }
        .await;
        drop(post_commit);
        if let Err(e) = merged {
            // Git refuses this by itself when no merge was begun.
            let _ = act(exec, &["merge", "--abort"]).await;
            return Err(match e {
                e @ GitError::NoAnswer(_) => e,
                GitError::OutOfScope { files, .. } => GitError::OutOfScope { files, merging: Some(branch) },
                e => GitError::Failed(format!("{branch} 的成果没能收进来：{e}")),
            });
        }
        // Phase 4 (after merge): ask anew.
        let post_merge = Answers::of_one_check(GIT_TIME_LIMIT);
        state.integrated = post_merge.head(exec).await?;
        let files = if state.integrated == snapshot && previous == expected_base {
            delivered
        } else {
            post_merge.changed(exec, &previous, &state.integrated).await?
        };
        Ok(Staged { sha: state.integrated.clone(), before: previous, files })
    }

    /// Rewinds the candidate branch back to `recorded_sha` when its HEAD is at `expected_head`
    /// (an unrecorded recollect commit previously verified by [`unrecorded_recollect_head`]).
    /// Verifies under the mutex that the candidate worktree is clean, registered on
    /// `self.candidate_branch`, currently at `expected_head`, and that `original_head <= recorded_sha <= expected_head`.
    /// Leaves the candidate untouched if any check fails.
    pub async fn rewind_unrecorded(&self, expected_head: &str, recorded_sha: &str) -> R<()> {
        let mut state = self.state.lock().await;
        if state.closed || state.removed {
            return fail("存放成果的工作目录已经收掉了");
        }
        if !is_full_sha(expected_head) || !is_full_sha(recorded_sha) {
            return fail("提交记录对不上：仓库里没有这样一个提交");
        }
        if state.integrated != expected_head {
            return fail("存放成果的工作目录、分支或提交被这一轮以外的操作改过");
        }
        if expected_head == recorded_sha {
            return Ok(());
        }
        let answers = anew();
        self.check_recovery_candidate(&answers, &state).await?;
        assert_commits(&answers, &self.execution_path, &[&self.original_head, recorded_sha, expected_head]).await?;
        assert_ancestor(&answers, &self.execution_path, &self.original_head, recorded_sha).await?;
        assert_ancestor(&answers, &self.execution_path, recorded_sha, expected_head).await?;
        act(&self.execution_path, &["reset", "--hard", recorded_sha]).await?;
        let now = answers.head(&self.execution_path).await?;
        if now != recorded_sha {
            return fail("没能把候选分支退回库里记下的提交");
        }
        state.integrated = now;
        Ok(())
    }

    #[cfg(test)]
    pub(super) fn merge_within(&mut self, limit: Duration) {
        self.merge_limit = limit;
    }

    /// Keeps `stage` and `publish` waiting while the answer is held.
    #[cfg(test)]
    pub(super) async fn hold_steps(&self) -> Box<dyn Send + '_> {
        Box::new(self.state.lock().await)
    }

    /// Puts the candidate's folder, which stays, on the list that the next start makes the list of leftovers from.
    /// Returns what is to be said of that; nothing when there is no folder.
    async fn leave(&self, why: &str) -> &'static str {
        if std::fs::symlink_metadata(&self.execution_path).is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound) {
            return "";
        }
        match crate::worktree_quarantine::keep_candidate(&self.execution_path, &self.workspace, why).await {
            true => "；已经记下，下次启动后列在残留清单里",
            false => "；没能记进残留清单",
        }
    }

    /// `close`: remove the candidate work tree and, unless kept, its branch. A candidate that is
    /// quarantined, or that processes still use (they are only reported), is quarantined and kept
    /// with its branch; the call then fails so the caller reports where it stays (TS
    /// `close(keepCandidate, guard)`). So is one with something in it that nothing else has, also what git ignores,
    /// which `git worktree remove` deletes without a word; and one of which that cannot be told.
    pub async fn close(&self, keep_candidate: bool) -> R<()> {
        let mut state = self.state.lock().await;
        if state.closed {
            return Ok(());
        }
        if !state.removed {
            if let Err(e) = self.assert_candidate(&state).await {
                let listed = self.leave(&format!("收掉它之前没能确认它还是原样：{e}")).await;
                return fail(format!("存放成果的工作目录没有收掉（{}）：{e}{listed}", self.execution_path.display()));
            }
            if crate::worktree_quarantine::guard_candidate(&self.execution_path, &self.workspace).await {
                state.closed = true;
                return fail(format!(
                    "存放成果的工作目录里还有程序在运行，先留着没有收掉（{}），分支 {} 也保留",
                    self.execution_path.display(),
                    self.candidate_branch
                ));
            }
            // Last, so that little can come in between this look and the removal.
            let item = Item { path: self.execution_path.clone(), repository: Some(self.workspace.clone()), registration: None };
            let report = look(&item).await;
            if !report.nothing() {
                let found = report.lost.into_iter().chain(report.unclear).collect::<Vec<_>>().join("；");
                let listed = self.leave(&format!("里面有别处没有的东西，或者没法确认有没有：{found}")).await;
                return fail(format!(
                    "存放成果的工作目录先留着没有收掉（{}），分支 {} 也保留：{found}{listed}",
                    self.execution_path.display(),
                    self.candidate_branch
                ));
            }
            if let Err(e) = act(&self.workspace, &["worktree", "remove", &text(&self.execution_path)]).await {
                let listed = self.leave(&format!("git 没有收掉它：{e}")).await;
                return fail(format!("存放成果的工作目录没有收掉（{}）：{e}{listed}", self.execution_path.display()));
            }
            state.removed = true;
            crate::worktree_quarantine::candidate_removed(&self.execution_path).await;
            let _ = std::fs::remove_dir(&self.scratch);
        }
        if !keep_candidate {
            let reference = format!("refs/heads/{}", self.candidate_branch);
            let Some(sha) = anew().tip(&self.workspace, &reference).await? else {
                return fail(format!("存放成果的分支 {} 已经不在了", self.candidate_branch));
            };
            if sha != state.integrated {
                return fail(format!("存放成果的分支 {} 又变过了，没有删除", self.candidate_branch));
            }
            // git compares again, so a branch moved after the check above is not deleted either.
            let deleted = worktree::delete_branch(&self.workspace, &self.candidate_branch, Some(&sha), GIT_TIME_LIMIT).await;
            if let Err(why) = deleted.done() {
                return fail(format!("存放成果的分支 {} 没有删掉：{why}", self.candidate_branch));
            }
        }
        state.closed = true;
        Ok(())
    }
}

#[path = "git_landing.rs"]
mod landing;
pub use landing::{Held, Merge, holds, left_half, verify_landing};

#[cfg(test)]
#[path = "git_run_before.rs"]
mod before;

#[cfg(test)]
#[path = "git_run_tests.rs"]
mod tests;
