//! Whether a verified result is in the user's project: the one judgement ([`holds`]) behind the merge by
//! itself, the user's click on it, the check of a delivery and the look after a restart. And the merge
//! itself, whose every end is told as what it left behind.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use tokio::sync::MutexGuard;

use super::{
    Answers, Base, GitError, NoAnswer, Place, R, RunIntegration, State, act_within, anew, assert_ancestor, assert_commits, fail, realpath,
    target_head,
};

/// Whether `tip`, the commit the original branch is at, has the candidate, which was made from `base`: exactly
/// whether it is in the history. What became of its files since then changes nothing about that.
pub async fn holds(answers: &Answers, cwd: &Path, base: &str, candidate: &str, tip: &str) -> R<bool> {
    if candidate == base || tip == base {
        return Ok(false);
    }
    Ok(tip == candidate || answers.contains(cwd, tip, candidate).await?)
}

/// What is at `tip` under the names the candidate changed, in one sentence; `None` when it changed none. Only what
/// was compared byte for byte, and nothing about why: a name that is gone may have been moved.
async fn paths_now(answers: &Answers, cwd: &Path, base: &str, candidate: &str, tip: &str) -> R<Option<String>> {
    let ours = answers.changed(cwd, base, candidate).await?;
    if ours.is_empty() {
        return Ok(None);
    }
    let of_ours = |found: Vec<String>| -> Vec<String> { ours.iter().filter(|f| found.contains(f)).cloned().collect() };
    let since = answers.changed(cwd, base, tip).await?;
    // Where the candidate made a file, "as before" is an empty place, and so is what a move leaves. That is only
    // known to be all when nothing else is different either.
    let back = since.is_empty() || of_ours(since).is_empty() && answers.gone(cwd, candidate, base).await?.is_empty();
    if back {
        return Ok(Some("这一轮动过的文件之后又改回去了，和这一轮之前完全一样。".into()));
    }
    let differs = of_ours(answers.changed(cwd, candidate, tip).await?);
    let gone = of_ours(answers.gone(cwd, candidate, tip).await?);
    let same: Vec<String> = ours.iter().filter(|f| !differs.contains(f)).cloned().collect();
    let other: Vec<String> = differs.into_iter().filter(|f| !gone.contains(f)).collect();
    let parts = [("和这一轮的结果一样", same), ("和这一轮的结果不一样", other), ("这个路径现在不在", gone)];
    let told: Vec<String> =
        parts.iter().filter(|(_, files)| !files.is_empty()).map(|(what, files)| format!("{what}：{}", named(files))).collect();
    Ok(Some(format!("这一轮动过的文件，现在在目标分支上：{}。", told.join("；"))))
}

/// What was found of a candidate that is in the project.
#[derive(Debug, Clone, PartialEq)]
pub struct Held {
    /// The branch has more commits by now.
    pub ahead: bool,
    /// What later commits left of its files; `None` also when nobody can say.
    pub paths: Option<String>,
    /// The folder has changes that are not committed; `None` when Git did not say.
    pub edited: Option<bool>,
}

impl Held {
    async fn look(answers: &Answers, ws: &Path, base: &str, candidate: &str, tip: &str) -> Held {
        let edited = match answers.status(ws).await {
            Ok(status) => Some(!status.is_clean()),
            Err(_) => None,
        };
        let ahead = tip != candidate;
        // Said only when it is certain.
        let paths = if ahead { paths_now(answers, ws, base, candidate, tip).await.unwrap_or(None) } else { None };
        Held { ahead, paths, edited }
    }

    pub fn told(&self) -> String {
        let mut told = String::new();
        if self.ahead {
            told.push_str("合入之后，项目里又有了新的提交。");
        }
        told.push_str(self.paths.as_deref().unwrap_or_default());
        match self.edited {
            Some(false) => {}
            Some(true) => told.push_str("项目文件夹里另有没提交的改动，请自己看一下。"),
            None => told.push_str("没能核对项目文件夹里有没有没提交的改动。"),
        }
        told
    }
}

/// `verifyLanding`: the original branch must have `expected`. [`GitError::Unclean`]: it has not, and the folder
/// has changes that are not committed.
pub async fn verify_landing(base: &Base, expected: &str) -> R<Held> {
    let ws = Path::new(&base.workspace);
    if !ws.is_dir() {
        return fail("项目文件夹不在原来的位置了，没法核对。请把它放回去再试。这次核对没有改动任何东西。");
    }
    let answers = anew();
    assert_commits(&answers, ws, &[&base.original_sha, expected]).await?;
    assert_ancestor(&answers, ws, &base.original_sha, expected).await?;
    let tip = target_head(base).await?;
    if holds(&answers, ws, &base.original_sha, expected, &tip).await? {
        return Ok(Held::look(&answers, ws, &base.original_sha, expected, &tip).await);
    }
    if !answers.status(ws).await?.is_clean() {
        return Err(GitError::Unclean { head: tip });
    }
    if tip == base.original_sha {
        return fail("目标仍在基线，请先手动快进到候选提交。");
    }
    fail("目标提交已变化，压缩合并或其他提交不能沿用验收，请重新验证。")
}

/// The locks an interrupted Git can leave of a merge into `branch` (a full ref): with one of them there, Git does
/// not carry out the next one.
fn locks(ws: &Path, branch: &str) -> Vec<PathBuf> {
    let dot = ws.join(".git");
    let own = if dot.is_dir() {
        dot
    } else {
        let Ok(text) = std::fs::read_to_string(&dot) else { return vec![] };
        let Some(dir) = text.lines().next().and_then(|l| l.strip_prefix("gitdir: ")) else { return vec![] };
        ws.join(dir)
    };
    // The branches of a linked work tree are with the repository it belongs to.
    let common = std::fs::read_to_string(own.join("commondir")).map_or(own.clone(), |to| own.join(to.trim()));
    let found = [own.join("index.lock"), own.join("HEAD.lock"), own.join("ORIG_HEAD.lock"), common.join(format!("{branch}.lock"))];
    found.into_iter().filter(|lock| lock.exists()).collect()
}

fn listed(locks: &[PathBuf]) -> String {
    locks.iter().map(|lock| lock.display().to_string()).collect::<Vec<_>>().join("、")
}

/// What to do about locks that are there, when nothing else is wrong.
fn locked(ws: &Path, branch: &str) -> String {
    let locks = locks(ws, branch);
    if locks.is_empty() {
        return String::new();
    }
    format!("项目里留下了 {}：先确认没有别的 git 程序在用这个项目，再删掉它，才能合入。", listed(&locks))
}

/// The files the candidate changes that are not as the commit has them which the folder is at.
async fn half_done(answers: &Answers, ws: &Path, base: &str, candidate: &str) -> R<Vec<String>> {
    let found = answers.status(ws).await?.files();
    let ours = answers.changed(ws, base, candidate).await?;
    Ok(ours.into_iter().filter(|f| found.contains(f)).collect())
}

/// What to do about a folder a merge may have left between two versions. Never done for the user: which of
/// the changes are their own cannot be known, and a reset would take those too.
fn way_out(ws: &Path, target: &str, branch: &str) -> String {
    let locks = locks(ws, target);
    let lock = if locks.is_empty() { String::new() } else { format!("删掉 {}，", listed(&locks)) };
    format!(
        "原来的内容都在 git 里，没有丢。请先确认没有别的 git 程序在用这个项目，{lock}再把这些文件恢复到上一次提交的样子（新多出来的删掉）；如果里面有你自己刚改的，先另存一份。不要直接提交现在的样子。验收过的成果完整保留在分支 {branch}，恢复以后可以从那里合入。"
    )
}

fn named(files: &[String]) -> String {
    let first = files.iter().take(5).cloned().collect::<Vec<_>>().join("、");
    if files.len() > 5 { format!("{first} 等 {} 个文件", files.len()) } else { first }
}

/// What is to be said of a run whose merge was begun earlier and did not come to an end, as long as the folder
/// is not as a commit has it; `None` when it is, or the branch went on.
pub async fn left_half(base: &Base, candidate: &str, branch: &str) -> R<Option<String>> {
    let (ws, answers) = (realpath(Path::new(&base.workspace))?, anew());
    if target_head(base).await? != base.original_sha || answers.status(&ws).await?.is_clean() {
        return Ok(None);
    }
    let files = half_done(&answers, &ws, &base.original_sha, candidate).await?;
    let what = if files.is_empty() {
        "上次合入没有做完，项目文件夹里现在有些文件和上一次提交不一样，不能确定是不是那时留下的。".to_string()
    } else {
        format!("上次合入没有做完，项目文件夹里 {} 和上一次提交不一样，可能是那时留下的半成品。", named(&files))
    };
    Ok(Some(format!("{what}{}", way_out(&ws, &base.original_branch, branch))))
}

/// How [`RunIntegration::merge`] ended. The text of all but the first says why.
#[derive(Debug, Clone, PartialEq)]
pub enum Merge {
    /// In the original branch. `cut`: what failed after that; `aside`: what else the user should know.
    Merged { cut: Option<String>, aside: String },
    /// Not in the branch, and this merge left the project's files alone. `looked`: they were looked at after it,
    /// and none of them is half done; otherwise it was not begun.
    Refused { why: String, looked: bool },
    /// Not in the branch, but some of the project's files may be the new ones, half written, or gone.
    Half(String),
    /// Git did not say whether the branch has it. `begun`: the merge was, so files may be half done.
    Unknown { why: String, begun: bool },
    /// Refused by the pre-merge position scope re-check after taking the merge lock; nothing in the user branch moved.
    ScopeRefused(String),
}

impl Merge {
    /// Whether something of the merge may be left in the project's folder; `None` when this one tells nothing new
    /// about that. Kept with the run, for no later silence may lose it.
    pub fn leaves(&self) -> Option<bool> {
        match self {
            Merge::Merged { .. } | Merge::Refused { looked: true, .. } => Some(false),
            Merge::Half(_) | Merge::Unknown { begun: true, .. } => Some(true),
            Merge::Refused { looked: false, .. } | Merge::Unknown { begun: false, .. } | Merge::ScopeRefused(_) => None,
        }
    }
}

/// The turn to change a candidate: `stage`, `close` and a merge of it wait while it is held.
pub struct Steps<'a> {
    state: MutexGuard<'a, State>,
    /// Somebody else had it first.
    pub waited: bool,
}

impl RunIntegration {
    pub async fn steps(&self) -> Steps<'_> {
        match self.state.try_lock() {
            Ok(state) => Steps { state, waited: false },
            Err(_) => Steps { state: self.state.lock().await, waited: true },
        }
    }

    /// The files the merge will add to the project's folder.
    async fn may_merge(&self, state: &State, expected: &str) -> R<Vec<PathBuf>> {
        self.assert_candidate(state).await?;
        let answers = anew();
        match answers.place(&self.workspace).await? {
            Place::Branch { branch, sha, .. } if branch == self.original_branch && sha == self.original_head => {}
            _ => return fail("开工以后，项目换了分支或者又有了新的提交"),
        }
        if !answers.status(&self.workspace).await?.is_clean() {
            return Err(GitError::Unclean { head: self.original_head.clone() });
        }
        if expected == self.original_head {
            return fail("这一轮没有可以合入的提交");
        }
        let ours = answers.changed(&self.workspace, &self.original_head, expected).await?;
        Ok(ours.into_iter().map(|f| self.workspace.join(f)).filter(|f| f.symlink_metadata().is_err()).collect())
    }

    /// Whether the original branch has `sha` by now, and the commit that branch is at; `None` when the branch is
    /// gone. The branch itself is asked: HEAD may be on another one, or on none.
    pub async fn stands(&self, sha: &str) -> R<(bool, Option<String>)> {
        let answers = anew();
        let Some(tip) = answers.tip(&self.workspace, &self.original_branch).await? else { return Ok((false, None)) };
        Ok((holds(&answers, &self.workspace, &self.original_head, sha, &tip).await?, Some(tip)))
    }

    /// Whether the original branch has `sha`; `None` when Git did not say.
    #[cfg(test)]
    pub async fn target_is_at(&self, sha: &str) -> Option<bool> {
        self.stands(sha).await.ok().map(|(stands, _)| stands)
    }

    /// Fast-forwards the original branch to the verified candidate and looks at what came of it.
    pub async fn merge(&self, expected: &str) -> Merge {
        self.merge_in(&self.steps().await, expected).await
    }

    /// [`RunIntegration::merge`] for whoever has something to ask between the wait for the turn and the merge.
    pub async fn merge_in(&self, steps: &Steps<'_>, expected: &str) -> Merge {
        self.merge_in_checked(steps, expected, |_, _| async { Ok(()) }).await
    }

    /// [`RunIntegration::merge`], running `check` after taking the merge lock and before touching the target branch.
    #[cfg(test)]
    pub async fn merge_checked<F, Fut>(&self, expected: &str, check: F) -> Merge
    where
        F: FnOnce(PathBuf, Answers) -> Fut,
        Fut: std::future::Future<Output = Result<(), String>>,
    {
        self.merge_in_checked(&self.steps().await, expected, check).await
    }

    /// [`RunIntegration::merge`] using a pre-acquired [`Steps`] guard, running `check` before touching the target branch.
    pub async fn merge_in_checked<F, Fut>(&self, steps: &Steps<'_>, expected: &str, check: F) -> Merge
    where
        F: FnOnce(PathBuf, Answers) -> Fut,
        Fut: std::future::Future<Output = Result<(), String>>,
    {
        let state = &steps.state;
        let why = |e: &GitError| format!("{e} ({})", self.candidate_branch);
        if expected != state.integrated {
            return Merge::Refused { why: why(&GitError::Failed("要合入的提交不是验收过的那一个".into())), looked: false };
        }
        let ws = &self.workspace;
        let held = async |tip: &str| Held::look(&anew(), ws, &self.original_head, expected, tip).await;
        let added = match self.may_merge(state, expected).await {
            Ok(added) => added,
            Err(e) => {
                return match self.stands(expected).await {
                    Ok((true, tip)) => {
                        let told = held(tip.as_deref().unwrap_or(expected)).await.told();
                        Merge::Merged { cut: None, aside: format!("这次合入开始之前，它就已经在项目里了。{told}") }
                    }
                    Ok((false, _)) => Merge::Refused { why: why(&e), looked: false },
                    Err(silent) => Merge::Unknown { why: format!("这次合入还没有开始：{}。{silent}", why(&e)), begun: false },
                };
            }
        };
        if let Err(reason) = check(self.execution_path.clone(), anew()).await {
            return Merge::ScopeRefused(reason);
        }
        let args = ["merge", "--ff-only", "--no-autostash", "--no-overwrite-ignore", expected];
        let ran = act_within(ws, &args, self.merge_limit).await;
        // Whatever Git said of the merge, the branch decides.
        let (stands, tip) = match self.stands(expected).await {
            Ok(found) => found,
            Err(e) => {
                let way = way_out(ws, &self.original_branch, &self.candidate_branch);
                let e = why(ran.as_ref().err().unwrap_or(&e));
                return Merge::Unknown {
                    why: format!("{e}。如果有些文件和上一次提交不一样，就照下面做。{way}"), begun: true
                };
            }
        };
        if stands {
            let mut aside = held(tip.as_deref().unwrap_or(expected)).await.told();
            let cut = match (&ran, anew().place(ws).await) {
                (Err(e), _) => Some(format!("{}。{}", why(e), locked(ws, &self.original_branch))),
                (Ok(()), Ok(Place::Branch { branch, .. })) if branch == self.original_branch => None,
                (Ok(()), Ok(_)) => Some(why(&GitError::Failed("项目现在在另一个分支上".into()))),
                (Ok(()), Err(NoAnswer { .. })) => {
                    aside.push_str("没能核对项目现在在哪个分支上。");
                    None
                }
            };
            return Merge::Merged { cut, aside };
        }
        let e = ran.err().unwrap_or(GitError::Failed("合入以后，目标分支里没有验收过的提交".into()));
        // Git says nothing of a file the project ignores. On another commit it may be that commit's own.
        let still = tip.as_deref() == Some(self.original_head.as_str());
        let unseen = added.iter().filter(|f| still && f.symlink_metadata().is_ok());
        let unseen = unseen.filter_map(|f| Some(f.strip_prefix(ws).ok()?.to_string_lossy().replace('\\', "/")));
        match half_done(&anew(), ws, &self.original_head, expected).await {
            Ok(files) => {
                let files: Vec<String> = files.into_iter().chain(unseen).collect::<BTreeSet<_>>().into_iter().collect();
                if files.is_empty() {
                    return Merge::Refused { why: format!("{}{}", why(&e), locked(ws, &self.original_branch)), looked: true };
                }
                Merge::Half(format!(
                    "合入做到一半停下了（{e}）。项目文件夹里 {} 和上一次提交不一样：可能已经是新内容，可能只写了一半，也可能暂时不见了。{}",
                    named(&files),
                    way_out(ws, &self.original_branch, &self.candidate_branch)
                ))
            }
            Err(silent) => Merge::Half(format!(
                "合入没有做完（{e}），也没能查清项目文件夹有没有停在一半（{silent}）。请先看一下项目里的文件：如果有些和上一次提交不一样，就照下面做。{}",
                way_out(ws, &self.original_branch, &self.candidate_branch)
            )),
        }
    }

    /// `publish`: whether the original branch has the candidate now, and if not, why.
    pub async fn publish(&self, expected: &str) -> (bool, Option<String>) {
        match self.merge(expected).await {
            Merge::Merged { .. } => (true, None),
            Merge::Refused { why, .. } | Merge::Half(why) | Merge::Unknown { why, .. } | Merge::ScopeRefused(why) => (false, Some(why)),
        }
    }
}
