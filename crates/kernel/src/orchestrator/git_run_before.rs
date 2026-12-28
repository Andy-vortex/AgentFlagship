//! The recovery checks as they were before one check reused what Git had already told it (9aadd4a0), step for
//! step, with the questions as they are put now: `recovery_questions_tests.rs` runs both over the same repositories and compares what they say. When a
//! check in `git_run.rs` changes on purpose, change it here too.

use super::{
    Answers, BTreeSet, Base, GitError, MISMATCH, Mutex, Path, R, RunIntegration, State, anew, assert_ancestor, assert_scope,
    attempt_preview, fail, normalize_scope, realpath, same_path, standing, text,
};

impl Answers {
    /// The checks of this file instead.
    pub(crate) fn as_before() -> Answers {
        let mut answers = Answers::never_reused();
        answers.before = true;
        answers
    }
}

async fn is_clean(cwd: &Path) -> R<bool> {
    Ok(anew().status(cwd).await?.is_clean())
}

async fn assert_commits(cwd: &Path, shas: &[&str]) -> R<()> {
    let unique: BTreeSet<&str> = shas.iter().copied().collect();
    for sha in unique {
        super::assert_commits(&anew(), cwd, &[sha]).await?;
    }
    Ok(())
}

/// `registeredHead`: only a work tree root the original repository registered counts.
async fn registered_head(base: &Base, cwd: &Path, reference: &str) -> R<String> {
    let at = standing(&anew(), cwd).await?;
    let is_it = |t: &crate::worktree::WorkTree| same_path(&t.path, cwd) && t.branch.as_deref() == Some(reference) && t.head == at.sha;
    let registered = anew().work_tree(Path::new(&base.workspace), &is_it).await?.is_some();
    if at.repository != base.repository || !registered || at.branch != reference || !reference.starts_with("refs/heads/") {
        return fail(MISMATCH);
    }
    Ok(at.sha)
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
        return fail("成员的工作目录不对");
    }
    registered_head(base, &workspace, &base.original_branch).await?;
    let tip = registered_head(base, &cwd, &format!("refs/heads/{branch}")).await?;
    assert_commits(&cwd, &[&base.original_sha, from]).await?;
    assert_ancestor(&anew(), &cwd, &base.original_sha, from).await?;
    assert_ancestor(&anew(), &cwd, from, &tip).await?;
    let committed = anew().changed_on_the_way(&cwd, from, &tip).await?;
    let indexed = anew().indexed(&cwd, &tip).await?;
    let unstaged = anew().unstaged(&cwd).await?;
    let untracked = anew().untracked(&cwd).await?;
    let preview = attempt_preview(&cwd, from, &untracked).await?;
    let all: BTreeSet<String> = committed.into_iter().chain(indexed).chain(unstaged).chain(untracked).collect();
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
        return fail("存放成果的工作目录或分支不是程序建的那个");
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
        origin: None,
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
        return fail("存放成果的工作目录已经收掉了");
    }
    if realpath(&run.execution_path)? != run.execution_path {
        return fail("存放成果的工作目录换了位置");
    }
    let candidate = registered_head(&run.base(), &run.execution_path, &format!("refs/heads/{}", run.candidate_branch)).await?;
    if candidate != state.integrated || !is_clean(&run.execution_path).await? {
        return fail("存放成果的工作目录在上次收进成果以后又变过了");
    }
    assert_commits(&run.execution_path, &[&run.original_head]).await?;
    assert_ancestor(&anew(), &run.execution_path, &run.original_head, &candidate).await
}

pub async fn verify_delivery(run: &RunIntegration, base: &str, before: &str, after: &str, scope: Option<&[String]>) -> R<Vec<String>> {
    let state = run.state.lock().await;
    let cwd = &run.execution_path;
    let allowed = normalize_scope(scope)?;
    check_recovery_candidate(run, &state).await?;
    assert_commits(cwd, &[base, before, after]).await?;
    assert_ancestor(&anew(), cwd, &run.original_head, base).await?;
    assert_ancestor(&anew(), cwd, base, before).await?;
    assert_ancestor(&anew(), cwd, before, after).await?;
    assert_ancestor(&anew(), cwd, after, &state.integrated).await?;
    if before == after {
        return Ok(vec![]);
    }
    let changed = anew().changed(cwd, before, after).await?;
    assert_scope(&changed, allowed.as_deref())?;
    if allowed.is_some() {
        assert_scope(&anew().changed_on_the_way(cwd, before, after).await?, allowed.as_deref())?;
    }
    let mut subsequent: BTreeSet<String> = anew().changed(cwd, after, &state.integrated).await?.into_iter().collect();
    subsequent.extend(anew().changed_on_the_way(cwd, after, &state.integrated).await?);
    let overwritten: Vec<String> = changed.iter().filter(|f| subsequent.contains(*f)).cloned().collect();
    if !overwritten.is_empty() {
        return Err(GitError::DeliveryChanged(overwritten));
    }
    Ok(changed)
}
