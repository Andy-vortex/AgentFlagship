//! Whether a verified result is in the user's project: the one judgement ([`holds`]) behind the merge by
//! itself, the user's click on it, the check of a delivery and the look after a restart. And the merge
//! itself, whose every end is told as what it left behind.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use super::{
    Answers, Base, GitError, R, RunIntegration, STATUS, State, changed_paths, checked_out_branch, fail, git, git_within, head, is_clean,
    line, paths, realpath, target_head,
};

/// Where a candidate stands on the original branch.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum In {
    /// The branch has it, whatever was committed on top of it since.
    Yes,
    No,
    /// The branch has the commit, but nothing it did to the files is left: reverted.
    Undone,
}

/// Whether `tip`, the commit the original branch is at, has the candidate, which was made from `base`.
/// Without an answer from Git there is no judgement: an error, never a "no".
pub async fn holds(answers: &Answers, cwd: &Path, base: &str, candidate: &str, tip: &str) -> R<In> {
    if candidate == base || tip == base {
        return Ok(In::No);
    }
    if tip == candidate {
        return Ok(In::Yes);
    }
    match answers.ask(cwd, &["merge-base", "--is-ancestor", candidate, tip]).await {
        Ok(_) => {}
        // Exit 1 without a word is Git's "no"; anything it complains about is not.
        Err(GitError::Failed(m)) if m == "git merge-base failed" => return Ok(In::No),
        Err(e) => return Err(e),
    }
    let ours = changed_paths(cwd, base, candidate).await?;
    let now: BTreeSet<String> = changed_paths(cwd, base, tip).await?.into_iter().collect();
    if ours.is_empty() || ours.iter().any(|f| now.contains(f)) {
        return Ok(In::Yes);
    }
    // Every file is what it was before. One that was only moved away since is still in the project.
    let args = ["diff", "--no-ext-diff", "--no-textconv", "--name-status", "-z", "-M", "--diff-filter=R", candidate, tip, "--"];
    let moved = paths(&git(cwd, &args).await?);
    Ok(if moved.chunks(3).any(|row| row.get(1).is_some_and(|from| ours.contains(from))) { In::Yes } else { In::Undone })
}

pub const UNDONE: &str = "目标分支里合入过这次的成果，但后来的提交又把它撤回了，现在的文件里没有这次的改动。";

/// What was found of a candidate that is in the project.
#[derive(Debug, Clone, PartialEq)]
pub struct Held {
    /// The branch has more commits by now.
    pub ahead: bool,
    /// The folder has changes that are not committed; `None` when Git did not say.
    pub edited: Option<bool>,
}

impl Held {
    pub fn told(&self) -> String {
        let mut told = String::new();
        if self.ahead {
            told.push_str("合入之后，项目里又有了新的提交。");
        }
        match self.edited {
            Some(false) => {}
            Some(true) => told.push_str("项目文件夹里另有没提交的改动，请自己看一下。"),
            None => told.push_str("没能核对项目文件夹里有没有没提交的改动。"),
        }
        told
    }
}

/// `verifyLanding`: the original branch must have `expected`.
pub async fn verify_landing(base: &Base, expected: &str) -> R<Held> {
    let ws = Path::new(&base.workspace);
    if !ws.is_dir() {
        return fail("项目文件夹不在原来的位置了，没法核对。请把它放回去再试。这次核对没有改动任何东西。");
    }
    let answers = Answers::never_reused();
    let inner = async {
        answers.assert_commits(ws, &[&base.original_sha, expected]).await?;
        answers.assert_ancestor(ws, &base.original_sha, expected).await?;
        let tip = target_head(base).await?;
        let clean = is_clean(ws).await;
        match holds(&answers, ws, &base.original_sha, expected, &tip).await? {
            In::Yes => Ok(Held { ahead: tip != expected, edited: clean.ok().map(|clean| !clean) }),
            In::Undone => fail(format!("{UNDONE}不能记成已合入，请重新验证。")),
            In::No if !clean? => fail("原目录有草稿，请先自行保存并清理。"),
            In::No if tip == base.original_sha => fail("目标仍在基线，请先手动快进到候选提交。"),
            In::No => fail("目标提交已变化，压缩合并或其他提交不能沿用验收，请重新验证。"),
        }
    };
    match inner.await {
        Err(GitError::NoAnswer(ended)) => fail(format!("{}，没能核对目标分支。这次核对没有改动任何东西，请再试一次。", ended.told())),
        Err(GitError::Failed(m)) if m.starts_with("目标") || m.starts_with("原目录") => fail(m),
        Err(_) => fail("仓库、分支或提交链不匹配，请重新核对。"),
        held => held,
    }
}

/// The lock an interrupted Git leaves in the work tree at `ws`: with it there, Git changes nothing any more.
fn index_lock(ws: &Path) -> Option<PathBuf> {
    let dot = ws.join(".git");
    let dir = if dot.is_dir() { dot } else { ws.join(std::fs::read_to_string(&dot).ok()?.lines().next()?.strip_prefix("gitdir: ")?) };
    Some(dir.join("index.lock")).filter(|lock| lock.exists())
}

/// The files the candidate changes that are not as the commit has them which the folder is at.
async fn half_done(ws: &Path, base: &str, candidate: &str) -> R<Vec<String>> {
    let status = git(ws, &STATUS).await?;
    let ours = changed_paths(ws, base, candidate).await?;
    let mut found = BTreeSet::new();
    let mut fields = status.split('\0');
    while let Some(field) = fields.next() {
        let (Some(kind), Some(path)) = (field.get(..2), field.get(3..)) else { continue };
        found.insert(path.to_string());
        if kind.contains(['R', 'C']) {
            found.extend(fields.next().map(str::to_string));
        }
    }
    Ok(ours.into_iter().filter(|f| found.contains(f)).collect())
}

/// What to do about a folder a merge may have left between two versions. Never done for the user: which of
/// the changes are their own cannot be known, and a reset would take those too.
fn way_out(ws: &Path, branch: &str) -> String {
    let lock = index_lock(ws).map_or(String::new(), |lock| format!("删掉 {}，", lock.display()));
    format!(
        "原来的内容都在 git 里，没有丢。请先确认没有别的 git 程序在用这个项目，{lock}再把这些文件恢复到上一次提交的样子（新多出来的删掉）；如果里面有你自己刚改的，先另存一份。不要直接提交现在的样子。验收过的成果完整保留在分支 {branch}，恢复以后可以从那里合入。"
    )
}

fn named(files: &[String]) -> String {
    let first = files.iter().take(5).cloned().collect::<Vec<_>>().join("、");
    if files.len() > 5 { format!("{first} 等 {} 个文件", files.len()) } else { first }
}

/// What is to be said of a run whose merge was begun earlier and did not come to an end, as long as its files
/// are still between the two versions; `None` when they are not.
pub async fn left_half(base: &Base, candidate: &str, branch: &str) -> R<Option<String>> {
    let ws = realpath(Path::new(&base.workspace))?;
    if target_head(base).await? != base.original_sha {
        return Ok(None);
    }
    let files = half_done(&ws, &base.original_sha, candidate).await?;
    Ok((!files.is_empty()).then(|| {
        format!("上次合入没有做完，项目文件夹里 {} 和上一次提交不一样，可能是那时留下的半成品。{}", named(&files), way_out(&ws, branch))
    }))
}

/// How [`RunIntegration::merge`] ended. The text of all but the first says why.
#[derive(Debug, Clone, PartialEq)]
pub enum Merge {
    /// In the original branch. `cut`: what failed after that; `aside`: what else the user should know.
    Merged { cut: Option<String>, aside: String },
    /// Not in the branch, and the project's files are as they were.
    Refused(String),
    /// Not in the branch, but some of the project's files may be the new ones, half written, or gone.
    Half(String),
    /// It was in the branch and has been reverted.
    Undone(String),
    /// Git did not say whether the branch has it.
    Unknown(String),
}

impl RunIntegration {
    /// The files the merge will add to the project's folder.
    async fn may_merge(&self, state: &State, expected: &str) -> R<Vec<PathBuf>> {
        self.assert_candidate(state).await?;
        let branch = checked_out_branch(&self.workspace).await?;
        if branch != self.original_branch || head(&self.workspace).await? != self.original_head {
            return fail("Original Git branch or HEAD changed since the run started");
        }
        if !is_clean(&self.workspace).await? {
            return fail("Original Git worktree has uncommitted changes");
        }
        if expected == self.original_head {
            return fail("Git candidate has no commits to publish");
        }
        let ours = changed_paths(&self.workspace, &self.original_head, expected).await?;
        Ok(ours.into_iter().map(|f| self.workspace.join(f)).filter(|f| f.symlink_metadata().is_err()).collect())
    }

    /// Whether the original branch has `sha` by now, and the commit that branch is at. The branch itself is
    /// asked: HEAD may be on another one, or on none.
    pub async fn stands(&self, sha: &str) -> R<(In, String)> {
        let ws = &self.workspace;
        let tip = line(&git(ws, &["rev-parse", "--verify", &self.original_branch]).await?).to_string();
        Ok((holds(&Answers::never_reused(), ws, &self.original_head, sha, &tip).await?, tip))
    }

    /// Whether the original branch has `sha`; `None` when Git did not say.
    #[cfg(test)]
    pub async fn target_is_at(&self, sha: &str) -> Option<bool> {
        self.stands(sha).await.ok().map(|(stands, _)| stands == In::Yes)
    }

    /// Fast-forwards the original branch to the verified candidate and looks at what came of it.
    pub async fn merge(&self, expected: &str) -> Merge {
        let state = self.state.lock().await;
        let why = |e: &GitError| format!("{e} ({})", self.candidate_branch);
        if expected != state.integrated {
            return Merge::Refused(why(&GitError::Failed("Verified SHA does not match the Git candidate".into())));
        }
        let added = match self.may_merge(&state, expected).await {
            Ok(added) => added,
            Err(e) => {
                return match self.stands(expected).await {
                    Ok((In::Yes, _)) => {
                        Merge::Merged { cut: None, aside: "这次合入开始之前，它就已经在项目里了。".into() }
                    }
                    Ok((In::Undone, _)) => Merge::Undone(UNDONE.into()),
                    Ok((In::No, _)) => Merge::Refused(why(&e)),
                    Err(_) => Merge::Unknown(format!("这次合入还没有开始：{}", why(&e))),
                };
            }
        };
        let ws = &self.workspace;
        let args = ["merge", "--ff-only", "--no-autostash", "--no-overwrite-ignore", expected];
        let ran = git_within(ws, &args, self.merge_limit).await;
        // Whatever Git said of the merge, the branch decides.
        let (stands, tip) = match self.stands(expected).await {
            Ok(found) => found,
            Err(e) => return Merge::Unknown(why(ran.as_ref().err().unwrap_or(&e))),
        };
        match stands {
            In::Yes => {
                let held = Held { ahead: tip != expected, edited: is_clean(ws).await.ok().map(|clean| !clean) };
                let mut aside = held.told();
                let cut = match (&ran, checked_out_branch(ws).await) {
                    (Err(e), _) => Some(why(e)),
                    (Ok(_), Ok(branch)) if branch == self.original_branch => None,
                    (Ok(_), Ok(_)) => Some(why(&GitError::Failed("The project is on another Git branch now".into()))),
                    (Ok(_), Err(GitError::NoAnswer(_))) => {
                        aside.push_str("没能核对项目现在在哪个分支上。");
                        None
                    }
                    (Ok(_), Err(e)) => Some(why(&e)),
                };
                Merge::Merged { cut, aside }
            }
            In::Undone => Merge::Undone(UNDONE.into()),
            In::No => {
                let e = ran.err().unwrap_or(GitError::Failed("Published Git branch does not have the verified candidate".into()));
                if tip != self.original_head {
                    return Merge::Refused(why(&e));
                }
                // Git says nothing of a file the project ignores.
                let unseen = added.iter().filter(|f| f.symlink_metadata().is_ok());
                let unseen = unseen.filter_map(|f| Some(f.strip_prefix(ws).ok()?.to_string_lossy().replace('\\', "/")));
                let half = half_done(ws, &self.original_head, expected).await;
                match half.map(|files| files.into_iter().chain(unseen).collect::<BTreeSet<_>>().into_iter().collect::<Vec<_>>()) {
                    Ok(files) if files.is_empty() => {
                        let lock = index_lock(ws).map_or(String::new(), |lock| {
                            format!("项目里留下了 {}：先确认没有别的 git 程序在用这个项目，再删掉它，才能合入。", lock.display())
                        });
                        Merge::Refused(format!("{}{lock}", why(&e)))
                    }
                    Ok(files) => Merge::Half(format!(
                        "合入做到一半停下了（{e}）。项目文件夹里 {} 和上一次提交不一样：可能已经是新内容，可能只写了一半，也可能暂时不见了。{}",
                        named(&files),
                        way_out(ws, &self.candidate_branch)
                    )),
                    Err(silent) => Merge::Half(format!(
                        "合入没有做完（{e}），也没能查清项目文件夹有没有停在一半（{silent}）。请先看一下项目里的文件：如果有些和上一次提交不一样，就照下面做。{}",
                        way_out(ws, &self.candidate_branch)
                    )),
                }
            }
        }
    }

    /// `publish`: whether the original branch has the candidate now, and if not, why.
    pub async fn publish(&self, expected: &str) -> (bool, Option<String>) {
        match self.merge(expected).await {
            Merge::Merged { .. } => (true, None),
            Merge::Refused(why) | Merge::Half(why) | Merge::Undone(why) | Merge::Unknown(why) => (false, Some(why)),
        }
    }
}
