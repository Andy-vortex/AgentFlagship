//! How the program itself clears away the work tree of a member. It never removes one with something in it that was paid
//! for and is nowhere else, nor one of which that cannot be told: every caller comes through here, and here it is looked at
//! first ([`leftovers::look`]).
//!
//! - After its result was collected ([`Worktrees::cleanup_collected`]) files that git ignores do not count. Git could not
//!   have delivered them, and every build leaves some: each round would leave a folder behind.
//! - Before that ([`Worktrees::cleanup_uncollected`]) they do.
//!
//! The branch of the member goes with the folder, so a commit that only this branch has counts too; for a look by itself it
//! does not. What stays, stays where it is with its branch, and on the quarantine list, from which the next start makes the
//! list of leftovers. Only a try that is done again needs the place: then the folder gets another name beside it, and the
//! branch the name that belongs to that ([`Worktrees::put_away`]).

use std::fs;
use std::path::{Path, PathBuf};

use serde_json::json;

use super::leftovers::{Item, Report, ask, look, look_past_ignored, name_of, same_place};
use super::{
    Answers, Context, GIT_TIME_LIMIT, Left, Place, Preserved, Still, Worktrees, answers, delete_branch, disk, git, turn, unlink_shared_dirs,
};
use crate::logging;
use crate::util;
use crate::worktree_quarantine::{Target, linked};

/// Whether what the member did has been taken over by then.
#[derive(Debug, Clone, Copy, PartialEq)]
enum When {
    Collected,
    Uncollected,
}

pub(super) fn target(context: &Context) -> Target {
    Target {
        path: context.execution_path.clone(),
        workspace_path: context.workspace_path.clone(),
        branch_name: context.branch_name.clone(),
        thread_id: None,
    }
}

fn why_it_stays(found: &str) -> String {
    format!("里面有别处没有的东西，或者没法确认有没有：{found}")
}

/// The commits that no other branch or tag has than the member's own, which goes with the folder. Neither the one it began
/// with nor what `pinned` keeps is among them.
async fn only_on_its_branch(context: &Context, pinned: Option<&str>) -> Result<Option<String>, String> {
    let Some(branch) = &context.branch_name else { return Ok(None) };
    let (answers, workspace) = (Answers::never_reused(), &context.workspace_path);
    let unsure = |why: String| format!("没能确认分支 {branch} 上有没有别处没有的提交：{why}");
    let Some(tip) = answers.tip(workspace, &format!("refs/heads/{branch}")).await.map_err(|e| unsure(e.to_string()))? else {
        return Ok(None);
    };
    let common = answers.common_dir(workspace).await.map_err(|e| unsure(e.to_string()))?;
    let common = common.ok_or_else(|| unsure("项目里没有 git 仓库".into()))?;
    let but_it = format!("--exclude={branch}");
    let mut args = vec!["rev-list", "--max-count=1", tip.as_str(), "--not"];
    args.extend(context.base_commit.as_deref());
    args.extend(pinned);
    args.extend([but_it.as_str(), "--branches", "--tags", "--remotes"]);
    let only = ask(workspace, Path::new(&common), &args).await.map_err(unsure)?;
    Ok((!only.trim().is_empty())
        .then(|| format!("有提交只在成员自己的分支 {branch} 上：{}", only.trim().chars().take(12).collect::<String>())))
}

/// `Ok`: nothing is lost with the work tree and its branch that counts `when`; `true`: files that git ignores are.
/// `Err`: what would be, or what cannot be told.
async fn only_here(context: &Context, when: When, pinned: Option<&str>) -> Result<bool, String> {
    let dir = &context.execution_path;
    let item = Item { path: dir.clone(), repository: Some(context.workspace_path.clone()), registration: linked(dir) };
    let commits = only_on_its_branch(context, pinned).await;
    // Last, so that little can come in between this look and the removal.
    let mut report: Report = match when {
        When::Collected => look_past_ignored(&item).await,
        When::Uncollected => look(&item).await,
    };
    match commits {
        Ok(found) => report.lost.extend(found),
        Err(why) => report.unclear.push(why),
    }
    match when {
        _ if report.nothing() => Ok(false),
        When::Collected if report.only_ignored() => Ok(true),
        _ => Err(report.lost.into_iter().chain(report.unclear).collect::<Vec<_>>().join("；")),
    }
}

/// The name of the folder that a work tree is moved to, and the branch that belongs to it (`leftovers` goes by that).
fn aside(dir: &Path) -> (PathBuf, String) {
    let name = format!("{}-aside-{}", name_of(dir), util::hex(&util::random_bytes::<4>()));
    (dir.with_file_name(&name), format!("agentoffice/{name}"))
}

/// Gives the branch `old` of the work tree `dir`, registered as `own`, the name `new`. Not `git branch -m`, for the
/// reason in [`delete_branch`]. `Err`: why it has its old name.
async fn rename_branch(workspace: &Path, dir: &Path, own: &Path, (old, new): (&str, &str), tip: &str) -> Result<(), String> {
    let (old_ref, new_ref) = (format!("refs/heads/{old}"), format!("refs/heads/{new}"));
    let place = Answers::never_reused().place(dir).await.map_err(|e| e.to_string())?;
    let on_it = matches!(&place, Place::Branch { branch, .. } if *branch == old_ref);
    let head = own.join("HEAD");
    // Git may keep it elsewhere (reftable): then this is not the place to change it.
    if on_it && !fs::read_to_string(&head).is_ok_and(|text| text.trim_end() == format!("ref: {old_ref}")) {
        return Err("它的登记里没有写着它在哪个分支上".into());
    }
    let put = |name: &str| if on_it { fs::write(&head, format!("ref: {name}\n")).map_err(|e| e.to_string()) } else { Ok(()) };
    // An empty old value: there must be none of that name.
    git(workspace, &["update-ref", "--end-of-options", &new_ref, tip, ""]).await.done().map_err(|e| e.to_string())?;
    let named = async {
        put(&new_ref)?;
        delete_branch(workspace, old, Some(tip), GIT_TIME_LIMIT).await.done().map_err(|e| e.to_string())
    };
    let Err(why) = named.await else { return Ok(()) };
    let undone = async {
        put(&old_ref)?;
        delete_branch(workspace, new, Some(tip), GIT_TIME_LIMIT).await.done().map_err(|e| e.to_string())
    };
    if let Err(also) = undone.await {
        let fields = json!({ "branch": new, "sha": tip, "error": also });
        logging::warn("WORKTREE", "成员的分支没能改名，多出来的那个分支也没能删掉，留着", fields);
    }
    Err(why)
}

/// Gives the work tree `dir` the name `to` in the same folder, and tells its registration `own`. Not `git worktree move`:
/// that refuses every project with submodules. `Err`: why it has its old name.
async fn rename_folder(workspace: &Path, dir: &Path, own: &Path, to: &Path) -> Result<(), String> {
    let file = own.join("gitdir");
    let text = fs::read_to_string(&file).map_err(|e| format!("读不了它的登记：{e}"))?;
    // Absolute or relative, it ends the same; the `.git` in the folder names the registration and stays right.
    let (old, new) = (format!("{}/.git", name_of(dir)), format!("{}/.git", name_of(to)));
    let front = text.trim_end_matches(['\r', '\n']).strip_suffix(&old).ok_or("它的登记写着别的位置")?;
    let _turn = turn(workspace, GIT_TIME_LIMIT).await.map_err(|silent| silent.done().err().map(|e| e.to_string()).unwrap_or_default())?;
    fs::rename(dir, to).map_err(|e| format!("文件夹改不了名，可能有程序正占着它：{e}"))?;
    let Err(why) = fs::write(&file, format!("{front}{new}\n")) else { return Ok(()) };
    if let Err(also) = fs::rename(to, dir) {
        // It has the new name for good, and nothing of it is lost: whoever asks must not be told that it is where it was.
        let fields = json!({ "path": to.to_string_lossy(), "why": why.to_string(), "error": also.to_string() });
        logging::warn("WORKTREE", "成员的工作目录挪到一边了，但它的登记没能跟着改", fields);
        return Ok(());
    }
    let back = fs::write(&file, &text).err().map(|e| format!("；登记也没能写回去（{e}）")).unwrap_or_default();
    Err(format!("它的登记改不了：{why}{back}"))
}

impl Worktrees {
    /// Clears the work tree of a member whose result has been collected.
    pub async fn cleanup_collected(&self, context: &Context) {
        self.clear(context, When::Collected).await;
    }

    /// Clears the work tree of a member whose result nobody has: it was stopped, failed or never began.
    pub async fn cleanup_uncollected(&self, context: &Context) {
        self.clear(context, When::Uncollected).await;
    }

    /// [`Worktrees::cleanup_uncollected`], but only of a folder its member did not touch: without an answer it stays.
    pub async fn cleanup_untouched(&self, context: &Context) {
        let why = match self.untouched(context).await {
            Ok(true) => return self.cleanup_uncollected(context).await,
            Ok(false) => "成员在里面改过东西".to_string(),
            Err(silent) => format!("没能核对成员有没有改过文件：{silent}"),
        };
        if self.is_own(context) {
            self.stays(&target(context), &why).await;
        }
    }

    async fn clear(&self, context: &Context, when: When) {
        let target = target(context);
        if !self.is_own(context) || self.guard_again(&target, "清理").await {
            return;
        }
        // Links of the kernel to folders of the project: nothing of the member's.
        unlink_shared_dirs(context);
        let path = context.execution_path.to_string_lossy();
        match only_here(context, when, None).await {
            Err(found) => self.stays(&target, &why_it_stays(&found)).await,
            Ok(ignored) => match self.remove_tree(context).await {
                Ok(()) if ignored => {
                    logging::info("WORKTREE", "成员的工作目录收掉了，里面被 .gitignore 忽略的文件一起删了", json!({ "path": path }));
                }
                Ok(()) => {}
                Err((why, _)) => logging::warn("WORKTREE", "成员的工作目录没有收干净", json!({ "path": path, "why": why })),
            },
        }
    }

    /// Puts a folder that stays on the quarantine list, and says so in the log.
    async fn stays(&self, target: &Target, why: &str) {
        let listed = !answers::absent(&target.path) && self.keep_unsaved(target, why).await;
        let fields = json!({ "path": target.path.to_string_lossy(), "branch": target.branch_name, "why": why, "listed": listed });
        logging::warn("WORKTREE", "成员的工作目录和分支留着没有收掉", fields);
    }

    /// Makes room for the next try in the place of `context`: what is in the work tree stays, under another name. `pinned`:
    /// the commit of its branch that a ref keeps. `Err`: why there is no room, and whether anything may have been deleted.
    pub(super) async fn put_away(&self, context: &Context, pinned: Option<&str>) -> Result<(), (String, bool)> {
        if self.guard_again(&target(context), "清理").await {
            return Err(("旧工作树仍在被占用或处于隔离状态，未清理".into(), false));
        }
        unlink_shared_dirs(context);
        match only_here(context, When::Uncollected, pinned).await {
            Ok(_) => self.remove_tree(context).await,
            Err(found) => {
                let moved = self.move_aside(context, &found).await;
                moved.map_err(|why| (format!("里面有别处没有的东西，或者没法确认有没有，要先挪到一边，但是没能挪：{why}"), false))
            }
        }
    }

    async fn move_aside(&self, context: &Context, found: &str) -> Result<(), String> {
        let (dir, workspace) = (&context.execution_path, &context.workspace_path);
        let own = linked(dir).ok_or("认不出它在项目仓库里的登记")?;
        if !disk::registered(&own)?.is_some_and(|at| same_place(&at, dir)) {
            return Err("它的 .git 指向的登记属于别的文件夹".into());
        }
        if !answers::absent(&own.join("locked")) {
            return Err("它被 git worktree lock 锁住了".into());
        }
        let (to, name) = aside(dir);
        if !answers::absent(&to) {
            return Err(format!("{} 已经有东西了", to.display()));
        }
        let old = context.branch_name.as_deref().unwrap_or_default();
        let tip = match old {
            "" => None,
            _ => Answers::never_reused().tip(workspace, &format!("refs/heads/{old}")).await.map_err(|e| e.to_string())?,
        };
        if let Some(tip) = &tip {
            rename_branch(workspace, dir, &own, (old, &name), tip).await?;
        }
        if let Err(why) = rename_folder(workspace, dir, &own, &to).await {
            if let Some(tip) = &tip
                && let Err(also) = rename_branch(workspace, dir, &own, (&name, old), tip).await
            {
                return Err(format!("{why}；它的分支现在叫 {name}（{also}）"));
            }
            return Err(why);
        }
        self.strike_unsaved(dir).await;
        let target = Target { path: to, branch_name: tip.map(|_| name), ..target(context) };
        self.stays(&target, &format!("重做以前从 {} 挪过来的。{}", name_of(dir), why_it_stays(found))).await;
        Ok(())
    }

    /// The answer of [`Worktrees::cleanup_preserving`] when there is no room, after what is there is on the quarantine list.
    pub(super) async fn kept(&self, context: &Context, why: String, pinned: Option<(String, String)>, begun: bool) -> Preserved {
        let left: Left = Self::left(context, begun).await;
        if left.folder != Still::Gone {
            self.stays(&target(context), &format!("没能重做：{why}")).await;
        }
        Preserved::KeptInPlace { why, pinned, left }
    }
}

#[cfg(test)]
#[path = "worktree_clearing_tests.rs"]
mod tests;
