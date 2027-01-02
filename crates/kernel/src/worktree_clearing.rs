//! How the program itself clears away the work tree of a member. It never removes one with something in it that was paid
//! for and is nowhere else, nor one of which that cannot be told: every caller comes through here, and here it is looked at
//! first ([`leftovers::look`]).
//!
//! - After its result was collected ([`Worktrees::cleanup_collected`]) files that git ignores do not count. Git could not
//!   have delivered them, and every build leaves some: each round would leave a folder behind.
//! - Before that ([`Worktrees::cleanup_uncollected`]) they do.
//!
//! The branch of the member goes with the folder, so a commit that only this branch has counts too; for a look by itself it
//! does not. Right before it goes the folder is held against what was seen of it, as in every deletion
//! ([`super::removing`]), and the branch goes only from the commit it was at.
//!
//! What stays, stays where it is with its branch, and on the quarantine list, from which the next start makes the list of
//! leftovers. Only a try that is done again needs the place: then the folder gets another name beside it, and the
//! branch the name that belongs to that ([`Worktrees::put_away`]).

use std::fs;
use std::path::{Path, PathBuf};

use serde_json::json;

use super::leftovers::{Item, Report, ask, look, look_past_ignored, name_of, same_place};
use super::leftovers::{Whereabouts, whereabouts};
use super::removing::{Nothing, take_away};
use super::{
    Answers, Context, GIT_TIME_LIMIT, Left, Place, Preserved, Still, Worktrees, answers, delete_branch, delete_branch_in, disk, git, turn,
    unlink_shared_dirs,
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

/// When the folder was gone before anything was done.
fn only_its_branch(found: &str) -> String {
    format!("成员的工作目录已经不在了，它的分支没有动：{found}")
}

/// The commit that the branch of the member is at, the common git folder, and of those commits that no other branch or
/// tag has than this one, which goes with the folder, the last, in words. Neither the one it began with nor what
/// `pinned` keeps is among them.
async fn only_on_its_branch(context: &Context, pinned: Option<&str>) -> Result<(Option<String>, Option<String>, Option<String>), String> {
    let Some(branch) = &context.branch_name else { return Ok((None, None, None)) };
    let (answers, workspace) = (Answers::never_reused(), &context.workspace_path);
    let unsure = |why: String| format!("没能确认分支 {branch} 上有没有别处没有的提交：{why}");
    let Some(tip) = answers.tip(workspace, &format!("refs/heads/{branch}")).await.map_err(|e| unsure(e.to_string()))? else {
        return Ok((None, None, None));
    };
    let common = answers.common_dir(workspace).await.map_err(|e| unsure(e.to_string()))?;
    let common = common.ok_or_else(|| unsure("项目里没有 git 仓库".into()))?;
    let but_it = format!("--exclude={branch}");
    let mut args = vec!["rev-list", "--max-count=1", tip.as_str(), "--not"];
    args.extend(context.base_commit.as_deref());
    args.extend(pinned);
    args.extend([but_it.as_str(), "--branches", "--tags", "--remotes"]);
    let only = ask(workspace, Path::new(&common), &args).await.map_err(unsure)?;
    let only = only.trim();
    let told = || format!("有提交只在成员自己的分支 {branch} 上：{}", only.chars().take(12).collect::<String>());
    let told = (!only.is_empty()).then(told);
    Ok((Some(tip), Some(common), told))
}

fn item(context: &Context) -> Item {
    let dir = &context.execution_path;
    Item { path: dir.clone(), repository: Some(context.workspace_path.clone()), registration: linked(dir) }
}

/// What was there when a look found nothing that would be lost.
struct Seen {
    /// There are files that git ignores.
    ignored: bool,
    /// [`Report::seen`].
    all: String,
    /// The commit of the member's branch.
    tip: Option<String>,
    /// The common git folder resolved during the check, reused when deleting the branch.
    common: Option<String>,
}

/// `Ok`: nothing is lost with the work tree and its branch that counts `when`. `Err`: what would be, or what cannot be told.
async fn only_here(context: &Context, when: When, pinned: Option<&str>) -> Result<Seen, String> {
    let commits = only_on_its_branch(context, pinned).await;
    let mut report: Report = match when {
        When::Collected => look_past_ignored(&item(context)).await,
        When::Uncollected => look(&item(context)).await,
    };
    let mut tip = None;
    let mut common = None;
    match commits {
        Ok((at, dir, found)) => {
            tip = at;
            common = dir;
            report.lost.extend(found);
        }
        Err(why) => report.unclear.push(why),
    }
    let ignored = !report.nothing();
    if ignored && !(when == When::Collected && report.only_ignored()) {
        return Err(report.lost.into_iter().chain(report.unclear).collect::<Vec<_>>().join("；"));
    }
    let all = report.seen.ok_or("没能把里面看全")?;
    Ok(Seen { ignored, all, tip, common })
}

/// What is there of a member's work tree and its branch, under the names they have.
pub(super) struct Now {
    pub context: Context,
    pub folder: Folder,
}

/// How far the deletion of the folder came.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Folder {
    Untouched,
    /// Something of it may have been deleted.
    Begun,
    /// It is gone. What is in its place now is something else.
    Gone,
}

impl From<Context> for Now {
    fn from(context: Context) -> Now {
        Now { context, folder: Folder::Untouched }
    }
}

/// Why it did not go.
pub(super) struct NoRoom {
    pub why: String,
    pub now: Now,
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
            Err(found) if whereabouts(&target.path) == Whereabouts::Gone => self.stays(&target, &only_its_branch(&found)).await,
            Err(found) => self.stays(&target, &why_it_stays(&found)).await,
            Ok(seen) => match self.remove_as_seen(context, &seen).await {
                Ok(()) if seen.ignored => {
                    logging::info("WORKTREE", "成员的工作目录收掉了，里面被 .gitignore 忽略的文件一起删了", json!({ "path": path }));
                }
                Ok(()) => {}
                Err(stuck) if stuck.now.folder == Folder::Gone => self.stays(&target, &stuck.why).await,
                Err(stuck) if whereabouts(&target.path) == Whereabouts::Gone => {
                    self.stays(&target, &only_its_branch(&stuck.why)).await;
                }
                Err(stuck) => self.stays(&target, &format!("没有收掉：{}", stuck.why)).await,
            },
        }
    }

    /// Removes the work tree and then its branch, if both are still what was `seen`.
    async fn remove_as_seen(&self, context: &Context, seen: &Seen) -> Result<(), NoRoom> {
        let (dir, workspace) = (&context.execution_path, context.workspace_path.as_path());
        let branch = context.branch_name.as_deref().map(|name| (name, seen.tip.as_deref()));
        let gone = take_away(&item(context), &Nothing { seen: &seen.all, workspace, branch }).await;
        let rest = gone.map_err(|stuck| {
            let context = Context { execution_path: stuck.at, ..context.clone() };
            let folder = if stuck.begun { Folder::Begun } else { Folder::Untouched };
            NoRoom { why: stuck.why, now: Now { context, folder } }
        })?;
        if !answers::absent(dir) {
            let why = "成员的工作目录收掉了，但是原来的位置上又有了别的东西，那些没有动，分支也没有动".to_string();
            return Err(NoRoom { why, now: Now { context: context.clone(), folder: Folder::Gone } });
        }
        if let Some((branch, Some(tip))) = branch
            && let Err(why) = delete_branch_in(workspace, seen.common.as_deref(), branch, Some(tip), GIT_TIME_LIMIT).await.done()
        {
            let rest = rest.map(|rest| format!("；{rest}")).unwrap_or_default();
            let why = format!("成员的工作目录收掉了，但是没能删除旧分支 `{branch}`（{}）{rest}", why.told());
            return Err(NoRoom { why, now: Now { context: context.clone(), folder: Folder::Gone } });
        }
        if let Some(rest) = rest {
            logging::warn("WORKTREE", "成员的工作目录收掉了，它的登记可能还在", json!({ "path": dir.to_string_lossy(), "why": rest }));
        }
        self.strike_unsaved(dir).await;
        Ok(())
    }

    /// Puts what stays on the quarantine list, and says so in the log: the folder, under whichever name, or only its branch.
    async fn stays(&self, target: &Target, why: &str) {
        let branch = match &target.branch_name {
            Some(name) => {
                let tip = Answers::never_reused().tip(&target.workspace_path, &format!("refs/heads/{name}")).await;
                !matches!(tip, Ok(None))
            }
            None => false,
        };
        let there = branch || whereabouts(&target.path) != Whereabouts::Gone;
        let listed = there && self.keep_unsaved(target, why).await;
        let fields = json!({ "path": target.path.to_string_lossy(), "branch": target.branch_name, "why": why, "listed": listed });
        logging::warn("WORKTREE", "成员留下的东西没有全部收掉", fields);
    }

    /// Makes room for the next try in the place of `context`: what is in the work tree stays, under another name. `pinned`:
    /// the commit of its branch that a ref keeps.
    pub(super) async fn put_away(&self, context: &Context, pinned: Option<&str>) -> Result<(), NoRoom> {
        if self.guard_again(&target(context), "清理").await {
            return Err(NoRoom { why: "旧工作树仍在被占用或处于隔离状态，未清理".into(), now: context.clone().into() });
        }
        unlink_shared_dirs(context);
        match only_here(context, When::Uncollected, pinned).await {
            Ok(seen) => self.remove_as_seen(context, &seen).await,
            Err(found) => self.move_aside(context, &found).await.map_err(|(why, branch_name)| {
                let why = format!("里面有别处没有的东西，或者没法确认有没有，要先挪到一边，但是没能挪：{why}");
                NoRoom { why, now: Context { branch_name, ..context.clone() }.into() }
            }),
        }
    }

    /// `Err`: why it is where it was, and the name its branch has.
    async fn move_aside(&self, context: &Context, found: &str) -> Result<(), (String, Option<String>)> {
        let mut branch = context.branch_name.clone();
        let moved = self.move_to_the_side(context, found, &mut branch).await;
        moved.map_err(|why| (why, branch))
    }

    async fn move_to_the_side(&self, context: &Context, found: &str, branch: &mut Option<String>) -> Result<(), String> {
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
                let why = format!("{why}；它的分支现在叫 {name}（{also}）");
                *branch = Some(name);
                return Err(why);
            }
            return Err(why);
        }
        self.strike_unsaved(dir).await;
        let target = Target { path: to, branch_name: tip.map(|_| name), ..target(context) };
        self.stays(&target, &format!("重做以前从 {} 挪过来的。{}", name_of(dir), why_it_stays(found))).await;
        Ok(())
    }

    /// The answer of [`Worktrees::cleanup_preserving`] when there is no room, after what is there is on the quarantine list.
    /// The list has the folder by its own name, by which it is looked for under every other.
    pub(super) async fn kept(&self, context: &Context, why: String, pinned: Option<(String, String)>, now: Now) -> Preserved {
        let mut left: Left = Self::left(&now.context, now.folder == Folder::Begun).await;
        if now.folder == Folder::Gone {
            left.folder = Still::Gone;
        }
        let target = Target { branch_name: now.context.branch_name.clone(), ..target(context) };
        self.stays(&target, &format!("没能重做：{why}")).await;
        Preserved::KeptInPlace { why, pinned, left, now: Box::new(now.context) }
    }
}

#[cfg(test)]
#[path = "worktree_clearing_tests.rs"]
mod tests;
