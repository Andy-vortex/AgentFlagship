//! The Git candidate of one managed run (`RunIntegration` of pty/run-integration.ts): a branch in a
//! fresh work tree under the OS temp folder that collects each task's commits. Only `publish`
//! touches the original work tree, and only as a fast-forward of a verified commit. Every
//! operation of one candidate runs alone (the TypeScript promise queue is a mutex here).

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::time::Duration;

use tokio::sync::Mutex;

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
    let args = ["--no-optional-locks", "status", "--porcelain=v1", "-z", "--untracked-files=all", "--ignore-submodules=none"];
    Ok(git(cwd, &args).await?.is_empty())
}

async fn common_dir(cwd: &Path) -> R<String> {
    let out = git(cwd, &["rev-parse", "--path-format=absolute", "--git-common-dir"]).await?;
    Ok(text(&realpath(Path::new(line(&out)))?))
}

async fn assert_ancestor(cwd: &Path, base: &str, tip: &str) -> R<()> {
    git(cwd, &["merge-base", "--is-ancestor", base, tip])
        .await
        .map(|_| ())
        .map_err(|e| GitError::Failed(format!("Git history does not descend from the expected base: {e}")))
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

async fn assert_commits(cwd: &Path, shas: &[&str]) -> R<()> {
    let unique: BTreeSet<&str> = shas.iter().copied().collect();
    for sha in unique {
        let spec = format!("{sha}^{{commit}}");
        if !is_full_sha(sha)
            || git(cwd, &["rev-parse", "--verify", "--end-of-options", &spec]).await.map(|o| o.trim().to_string()).ok().as_deref()
                != Some(sha)
        {
            return fail("Expected an exact Git commit SHA");
        }
    }
    Ok(())
}

/// The approval facts a recovery checks the Git state against (`RecoveryGitBase`).
#[derive(Debug, Clone, Default)]
pub struct Base {
    pub workspace: String,
    pub repository: String,
    pub original_branch: String,
    pub original_sha: String,
}

/// `registeredHead`: only a work tree root the original repository registered counts.
async fn registered_head(base: &Base, cwd: &Path, reference: &str) -> R<String> {
    let repository = common_dir(cwd).await?;
    let branch = checked_out_branch(cwd).await?;
    let sha = head(cwd).await?;
    let list = git(Path::new(&base.workspace), &["worktree", "list", "--porcelain", "-z"]).await?;
    let registered = list.split("\0\0").any(|block| {
        let fields = paths(block);
        fields.first().and_then(|f| f.strip_prefix("worktree ")).is_some_and(|p| same_path(p, cwd))
            && fields.iter().any(|f| *f == format!("branch {reference}"))
            && fields.iter().any(|f| *f == format!("HEAD {sha}"))
    });
    if repository != base.repository || !registered || branch != reference || !reference.starts_with("refs/heads/") {
        return fail("Git repository, worktree or branch does not match the recovery record");
    }
    Ok(sha)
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

/// `checkTarget`: the original branch's head, refused when its work tree is not clean.
pub async fn check_target(base: &Base) -> R<String> {
    let workspace = realpath(Path::new(&base.workspace))?;
    let current = registered_head(base, &workspace, &base.original_branch).await?;
    if !is_clean(&workspace).await? {
        return fail("Original Git worktree has uncommitted changes");
    }
    Ok(current)
}

/// `targetHead`.
pub async fn target_head(base: &Base) -> R<String> {
    registered_head(base, &realpath(Path::new(&base.workspace))?, &base.original_branch).await
}

/// `verifyLanding`: the target branch must sit exactly on `expected`.
pub async fn verify_landing(base: &Base, expected: &str) -> R<()> {
    let inner = async {
        let ws = Path::new(&base.workspace);
        assert_commits(ws, &[&base.original_sha, expected]).await?;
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
pub async fn inspect_attempt(base: &Base, attempt_path: &Path, branch: &str, from: &str) -> R<(Vec<String>, String)> {
    let cwd = realpath(attempt_path)?;
    let workspace = realpath(Path::new(&base.workspace))?;
    if cwd == workspace || attempt_path.symlink_metadata().map(|m| m.file_type().is_symlink()).unwrap_or(true) {
        return fail("Invalid Git attempt worktree");
    }
    registered_head(base, &workspace, &base.original_branch).await?;
    let tip = registered_head(base, &cwd, &format!("refs/heads/{branch}")).await?;
    assert_commits(&cwd, &[&base.original_sha, from]).await?;
    assert_ancestor(&cwd, &base.original_sha, from).await?;
    assert_ancestor(&cwd, from, &tip).await?;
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
        let candidate_branch = format!("agentoffice/run-{safe}-{}", &name[name.len() - 6..]);
        if let Err(e) = git(&workspace, &["worktree", "add", "-b", &candidate_branch, &text(&execution_path), &original_head]).await {
            let _ = std::fs::remove_dir(&scratch);
            return fail(format!("Cannot create Git candidate worktree: {e}"));
        }
        Ok(RunIntegration {
            workspace,
            repository,
            original_branch,
            original_head: original_head.clone(),
            candidate_branch,
            execution_path,
            scratch,
            state: Mutex::new(State { integrated: original_head, removed: false, closed: false }),
        })
    }

    /// `RunIntegration.reconnect`: take over the candidate a run kept across a restart.
    pub async fn reconnect(base: &Base, candidate_path: &Path, candidate_branch: &str, candidate_sha: &str) -> R<RunIntegration> {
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
        check_target(&fixed).await?;
        let run = RunIntegration {
            workspace,
            repository: base.repository.clone(),
            original_branch: base.original_branch.clone(),
            original_head: base.original_sha.clone(),
            candidate_branch: candidate_branch.into(),
            execution_path: candidate_path.into(),
            scratch,
            state: Mutex::new(State { integrated: candidate_sha.into(), removed: false, closed: false }),
        };
        {
            let state = run.state.lock().await;
            run.check_recovery_candidate(&state).await?;
        }
        Ok(run)
    }

    async fn check_recovery_candidate(&self, state: &State) -> R<()> {
        if state.closed || state.removed {
            return fail("Git candidate worktree is closed");
        }
        if realpath(&self.execution_path)? != self.execution_path {
            return fail("Git candidate worktree path changed");
        }
        let candidate = registered_head(&self.base(), &self.execution_path, &format!("refs/heads/{}", self.candidate_branch)).await?;
        if candidate != state.integrated || !is_clean(&self.execution_path).await? {
            return fail("Git candidate HEAD or worktree changed since the last integration");
        }
        assert_commits(&self.execution_path, &[&self.original_head]).await?;
        assert_ancestor(&self.execution_path, &self.original_head, &candidate).await
    }

    /// `assertReady`.
    pub async fn assert_ready(&self) -> R<()> {
        let state = self.state.lock().await;
        if check_target(&self.base()).await? != self.original_head {
            return fail("Original Git HEAD changed since the run started");
        }
        self.check_recovery_candidate(&state).await
    }

    /// `sourceRef`: the candidate's current commit.
    pub async fn source_ref(&self) -> String {
        self.state.lock().await.integrated.clone()
    }

    /// `verifyDelivery`: the files a task's commits changed, refused when outside its scope or
    /// changed again by a later integration.
    pub async fn verify_delivery(&self, base: &str, before: &str, after: &str, scope: Option<&[String]>) -> R<Vec<String>> {
        let state = self.state.lock().await;
        let cwd = &self.execution_path;
        let allowed = normalize_scope(scope)?;
        self.check_recovery_candidate(&state).await?;
        assert_commits(cwd, &[base, before, after]).await?;
        assert_ancestor(cwd, &self.original_head, base).await?;
        assert_ancestor(cwd, base, before).await?;
        assert_ancestor(cwd, before, after).await?;
        assert_ancestor(cwd, after, &state.integrated).await?;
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

    /// `stage`: commit what the task's work tree holds and merge it into the candidate. The
    /// read-back blob comparison of the TypeScript kernel is not ported.
    pub async fn stage(&self, ctx: &Context, expected_base: &str, write_scope: Option<&[String]>) -> R<Staged> {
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

    /// `close`: remove the candidate work tree and, unless kept, its branch.
    pub async fn close(&self, keep_candidate: bool) -> R<()> {
        let mut state = self.state.lock().await;
        if state.closed {
            return Ok(());
        }
        if !state.removed {
            let removed: R<()> = async {
                self.assert_candidate(&state).await?;
                git(&self.workspace, &["worktree", "remove", &text(&self.execution_path)]).await.map(|_| ())
            }
            .await;
            if let Err(e) = removed {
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
            git(&self.workspace, &["branch", "-D", "--", &self.candidate_branch]).await?;
        }
        state.closed = true;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn repo() -> PathBuf {
        let dir = realpath(&util::test_dir("git-run")).unwrap();
        for args in [
            vec!["init", "-q", "-b", "main"],
            vec!["config", "user.email", "test@example.invalid"],
            vec!["config", "user.name", "test"],
            vec!["config", "commit.gpgsign", "false"],
        ] {
            git(&dir, &args).await.unwrap();
        }
        std::fs::write(dir.join("a.txt"), "a\n").unwrap();
        git(&dir, &["add", "."]).await.unwrap();
        git(&dir, &["commit", "-qm", "init"]).await.unwrap();
        dir
    }

    #[test]
    fn scopes_are_normalised_and_enforced() {
        let scope = normalize_scope(Some(&["./src/".into(), "docs\\x".into()])).unwrap().unwrap();
        assert_eq!(scope, ["src", "docs/x"]);
        assert!(assert_scope(&["src/a.rs".into(), "docs/x".into()], Some(&scope)).is_ok());
        assert!(assert_scope(&["srcx/a.rs".into()], Some(&scope)).is_err());
        for bad in ["../x", "/abs", "C:/x", "a/.git/b", ""] {
            assert!(normalize_scope(Some(&[bad.into()])).is_err(), "{bad}");
        }
    }

    #[tokio::test]
    async fn a_task_is_staged_into_the_candidate_and_published() {
        let ws = repo().await;
        let run = RunIntegration::open(&ws, "run_x").await.unwrap();
        assert!(run.candidate_branch.starts_with("agentoffice/run-run_x-"));
        let base = run.source_ref().await;
        let data = util::test_dir("git-run-data");
        let db = crate::db::Db::start(crate::db::open_database(&data).unwrap().conn);
        let child = worktree::Worktrees::new(&data).prepare(&db, &ws, "s1", "t1", Some(&base)).await.unwrap();
        std::fs::write(child.execution_path.join("b.txt"), "b\n").unwrap();
        // Outside the scope: refused, nothing merged.
        let err = run.stage(&child, &base, Some(&["src".into()])).await.unwrap_err();
        assert!(err.to_string().contains("Path outside write scope"), "{err}");
        let staged = run.stage(&child, &base, None).await.unwrap();
        assert!(!staged.files.is_empty());
        assert_eq!(staged.files, ["b.txt"]);
        assert_eq!(run.verify_delivery(&base, &base, &staged.sha, None).await.unwrap(), ["b.txt"]);
        // A dirty target is refused.
        std::fs::write(ws.join("dirty.txt"), "x").unwrap();
        let (merged, note) = run.publish(&staged.sha).await;
        assert!(!merged && note.unwrap().contains("uncommitted"));
        std::fs::remove_file(ws.join("dirty.txt")).unwrap();
        assert_eq!(run.publish(&staged.sha).await, (true, None));
        assert_eq!(head(&ws).await.unwrap(), staged.sha);
        run.close(false).await.unwrap();
        assert!(!run.execution_path.exists());
        assert!(git(&ws, &["rev-parse", "--verify", &format!("refs/heads/{}", run.candidate_branch)]).await.is_err());
        db.close();
        let _ = std::fs::remove_dir_all(&ws);
        let _ = std::fs::remove_dir_all(&data);
    }

    #[tokio::test]
    async fn a_moved_base_is_refused_and_a_kept_candidate_reconnects() {
        let ws = repo().await;
        let run = RunIntegration::open(&ws, "run_y").await.unwrap();
        let base = Base {
            workspace: text(&ws),
            repository: run.repository.clone(),
            original_branch: run.original_branch.clone(),
            original_sha: run.original_head.clone(),
        };
        let path = run.execution_path.clone();
        let again = RunIntegration::reconnect(&base, &path, &run.candidate_branch, &run.original_head).await.unwrap();
        assert!(again.assert_ready().await.is_ok());
        std::fs::write(ws.join("c.txt"), "c\n").unwrap();
        git(&ws, &["add", "."]).await.unwrap();
        git(&ws, &["commit", "-qm", "moved"]).await.unwrap();
        assert!(again.assert_ready().await.unwrap_err().to_string().contains("HEAD changed"));
        let (merged, note) = again.publish(&run.original_head).await;
        assert!(!merged && note.unwrap().contains("changed since the run started"));
        assert!(RunIntegration::reconnect(&base, &ws, &run.candidate_branch, &run.original_head).await.is_err());
        run.close(false).await.unwrap();
        let _ = std::fs::remove_dir_all(&ws);
    }
}
