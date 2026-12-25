//! The recovery checks as they were before one check reused what Git had already told it (9aadd4a0), word for
//! word: `recovery_questions_tests.rs` runs both over the same repositories and compares what they say. When a
//! check in `git_run.rs` changes on purpose, change it here too.

use super::{
    Answers, BTreeSet, Base, GitError, Mutex, Path, R, RunIntegration, State, assert_scope, attempt_preview, changed_paths,
    checked_out_branch, common_dir, fail, git, head, history_paths, is_full_sha, meaning, normalize_scope, paths, realpath, same_path,
    text,
};

impl Answers {
    /// The checks of this file instead.
    pub(crate) fn as_before() -> Answers {
        Answers { before: true, ..Answers::never_reused() }
    }
}

async fn is_clean(cwd: &Path) -> R<bool> {
    let args = ["--no-optional-locks", "status", "--porcelain=v1", "-z", "--untracked-files=all", "--ignore-submodules=none"];
    Ok(git(cwd, &args).await?.is_empty())
}

async fn assert_ancestor(cwd: &Path, base: &str, tip: &str) -> R<()> {
    git(cwd, &["merge-base", "--is-ancestor", base, tip])
        .await
        .map(|_| ())
        .map_err(|e| meaning(e, "Git history does not descend from the expected base"))
}

async fn assert_commits(cwd: &Path, shas: &[&str]) -> R<()> {
    let unique: BTreeSet<&str> = shas.iter().copied().collect();
    for sha in unique {
        let spec = format!("{sha}^{{commit}}");
        let found = match git(cwd, &["rev-parse", "--verify", "--end-of-options", &spec]).await {
            Err(e @ GitError::NoAnswer(_)) => return Err(e),
            found => found.is_ok_and(|o| o.trim() == sha),
        };
        if !is_full_sha(sha) || !found {
            return fail("Expected an exact Git commit SHA");
        }
    }
    Ok(())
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

/// `checkTarget`: the original branch's head, refused when its work tree is not clean.
pub async fn check_target(base: &Base) -> R<String> {
    let workspace = realpath(Path::new(&base.workspace))?;
    let current = registered_head(base, &workspace, &base.original_branch).await?;
    if !is_clean(&workspace).await? {
        return Err(GitError::Unclean { head: current });
    }
    Ok(current)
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
        merge_limit: super::GIT_TIME_LIMIT,
    };
    {
        let state = run.state.lock().await;
        check_recovery_candidate(&run, &state).await?;
    }
    Ok(run)
}

async fn check_recovery_candidate(run: &RunIntegration, state: &State) -> R<()> {
    if state.closed || state.removed {
        return fail("Git candidate worktree is closed");
    }
    if realpath(&run.execution_path)? != run.execution_path {
        return fail("Git candidate worktree path changed");
    }
    let candidate = registered_head(&run.base(), &run.execution_path, &format!("refs/heads/{}", run.candidate_branch)).await?;
    if candidate != state.integrated || !is_clean(&run.execution_path).await? {
        return fail("Git candidate HEAD or worktree changed since the last integration");
    }
    assert_commits(&run.execution_path, &[&run.original_head]).await?;
    assert_ancestor(&run.execution_path, &run.original_head, &candidate).await
}

pub async fn verify_delivery(run: &RunIntegration, base: &str, before: &str, after: &str, scope: Option<&[String]>) -> R<Vec<String>> {
    let state = run.state.lock().await;
    let cwd = &run.execution_path;
    let allowed = normalize_scope(scope)?;
    check_recovery_candidate(run, &state).await?;
    assert_commits(cwd, &[base, before, after]).await?;
    assert_ancestor(cwd, &run.original_head, base).await?;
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
