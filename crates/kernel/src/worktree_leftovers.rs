//! What a start takes away of the folders of members (`<data>/worktrees/<session>/<thread>`), and what it leaves.
//!
//! A folder is asked itself, with its own git, and not the database: a session is unknown just as well because the
//! database was lost or replaced. The database may speak for a folder (its session is there), never against it. What
//! goes without the user having said so is only what has nothing in it that would be lost ([`look`]); whatever git
//! cannot tell, for whatever reason, counts as something. A warning too: git leaves out what it warns about and still
//! ends well.
//!
//! What a member committed is not lost while the branch the user's repository is on has it, or the candidate branch
//! of its run (`agentoffice/run-*`), where its accepted work goes and which nothing here deletes.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use super::{GIT_TIME_LIMIT, Worktrees, delete_branch, git, git_fed, git_with_env, is_inside};
use crate::worktree_quarantine::{Occupancy, Target, occupancy, owning_repository, path_key};

const LIMIT: Duration = Duration::from_secs(60);
const NAMED: usize = 5;
/// The name a folder has while it is deleted: `<thread>.deleting`. Not one a member can get, and no proof of anything:
/// what a stop in the middle leaves is looked through like any other folder.
const GOING: &str = ".deleting";
/// Of what lies where only the kernel's own folders should.
pub(super) const STRANGE: &str = "不是程序放在这里的文件";
const CANDIDATES: &str = "--glob=refs/heads/agentoffice/run-*";
/// Git answers in the user's language otherwise.
const PLAIN: &[(&str, &str)] = &[("LC_ALL", "C"), ("LANGUAGE", "C")];
/// What git keeps next to the index while something is only half done.
const HALF_DONE: [&str; 7] = ["MERGE_HEAD", "CHERRY_PICK_HEAD", "REVERT_HEAD", "BISECT_LOG", "rebase-merge", "rebase-apply", "sequencer"];

/// A folder that is still there, and why.
#[derive(Debug, Clone, PartialEq)]
pub struct Kept {
    pub path: PathBuf,
    pub why: String,
}

/// What [`Worktrees::prune`] did.
#[derive(Debug, Default)]
pub struct Pruned {
    /// Entries of the worktrees folder that are gone.
    pub removed: usize,
    pub kept: Vec<Kept>,
}

/// Something in a work tree that nothing else has.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum What {
    /// In the folder, or in git's own notes of it: goes with it.
    Here,
    /// Commits; `Seen::commits` has all of them.
    Commits,
    /// Of the whole repository: outlives the folder.
    Stash,
}

/// What [`look`] saw in a work tree.
pub(super) struct Seen {
    pub found: Vec<(What, String)>,
    /// Commits of this work tree that nothing else has.
    pub commits: Vec<String>,
    pub common: PathBuf,
}

impl Seen {
    fn nothing(&self) -> Result<(), String> {
        if self.found.is_empty() {
            return Ok(());
        }
        Err(self.found.iter().map(|(_, said)| said.as_str()).collect::<Vec<_>>().join("；"))
    }
}

fn unanswered(command: &str, said: &str) -> String {
    let said = said.lines().map(str::trim).find(|line| !line.is_empty()).unwrap_or("没有说明");
    format!("git 答不出里面有没有别处没有的成果（{command}：{}）", said.chars().take(200).collect::<String>())
}

/// Asks the repository `git_dir` something that changes nothing, not even the index. `dir` is where it runs.
async fn ask(dir: &Path, git_dir: &Path, args: &[&str]) -> Result<String, String> {
    let git_dir = format!("--git-dir={}", git_dir.to_string_lossy());
    let work_tree = format!("--work-tree={}", dir.to_string_lossy());
    let mut argv = vec!["--no-optional-locks", "--no-replace-objects", git_dir.as_str(), work_tree.as_str()];
    argv.extend_from_slice(args);
    let out = git_with_env(dir, &argv, LIMIT, PLAIN).await;
    if out.ok && out.stderr.trim().is_empty() { Ok(out.stdout) } else { Err(unanswered(args[0], &out.stderr)) }
}

fn some(names: &[&str]) -> String {
    let more = if names.len() > NAMED { format!(" 等 {} 个", names.len()) } else { String::new() };
    format!("{}{more}", names.iter().take(NAMED).copied().collect::<Vec<_>>().join("、"))
}

/// The branch the kernel made for the folder of this name.
fn own_branch(name: &str) -> String {
    format!("refs/heads/agentoffice/{}", name.strip_suffix(GOING).unwrap_or(name))
}

/// The branch the user's repository is on.
async fn target(dir: &Path, common: &Path) -> Result<String, String> {
    let on = ask(dir, common, &["symbolic-ref", "HEAD"]).await?.trim().to_string();
    if on.starts_with("refs/heads/") { Ok(on) } else { Err(format!("项目的 git 仓库现在停在 {on}，没法比较")) }
}

/// The commits `from` leads to that neither `target` nor a candidate branch has. `own` is no candidate branch,
/// whatever it is called.
async fn only_here(dir: &Path, git_dir: &Path, from: &str, target: &str, own: &str) -> Result<Vec<String>, String> {
    let git_dir = format!("--git-dir={}", git_dir.to_string_lossy());
    let own = format!("--exclude={own}");
    let args = ["--no-replace-objects", git_dir.as_str(), "rev-list", "--stdin", "--not", target, own.as_str(), CANDIDATES];
    let out = git_fed(dir, &args, LIMIT, PLAIN, from.as_bytes(), None).await;
    if !out.ok || !out.stderr.trim().is_empty() {
        return Err(unanswered("rev-list", &out.stderr));
    }
    Ok(out.stdout.lines().map(str::to_string).collect())
}

/// The first of `commits`, and how many there are.
fn first(commits: &[String]) -> Option<String> {
    let more = if commits.len() > 1 { format!(" 等 {} 个", commits.len()) } else { String::new() };
    commits.first().map(|commit| format!("{}{more}", commit.chars().take(12).collect::<String>()))
}

/// Everything in the work tree `dir` that nothing else has.
pub(super) async fn look(dir: &Path) -> Result<Seen, String> {
    let name = dir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let dot_git = dir.join(".git");
    let places = ask(dir, &dot_git, &["rev-parse", "--path-format=absolute", "--git-dir", "--git-common-dir"]).await?;
    let places: Vec<PathBuf> = places.lines().map(PathBuf::from).collect();
    let [own, common] = places.as_slice() else { return Err(unanswered("rev-parse", "")) };
    if own.parent() != Some(&common.join("worktrees")) {
        return Err("里面的 git 仓库不是程序建的那种工作树，没法确认有没有别处没有的成果".into());
    }
    let mut found = Vec::new();
    for (file, what) in
        HALF_DONE.iter().map(|file| (*file, "有做到一半的合并、变基或类似操作")).chain([("locked", "被 git worktree lock 锁住了")])
    {
        match fs::symlink_metadata(own.join(file)) {
            Ok(_) if found.iter().any(|(_, one)| one == what) => {}
            Ok(_) => found.push((What::Here, what.to_string())),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(format!("有的内容读不了：{e}")),
        }
    }

    let branch = own_branch(&name);
    let refs = ["for-each-ref", "--format=%(refname)", &branch, "refs/worktree", "refs/bisect", "refs/stash"];
    let refs = ask(dir, &dot_git, &refs).await?;
    let (stash, refs): (Vec<&str>, Vec<&str>) = refs.lines().partition(|name| *name == "refs/stash");
    // Where the work tree has been: also what a member reset away again.
    let been = ask(dir, &dot_git, &["rev-list", "--walk-reflogs", "HEAD"]).await?;
    if been.trim().is_empty() {
        return Err("git 没有留下这个工作树的历史记录，没法确认有没有别处没有的提交".into());
    }
    let from = format!("HEAD\n{}\n{been}", refs.join("\n")).replace("\n\n", "\n");
    let commits = only_here(dir, &dot_git, &from, &target(dir, common).await?, &branch).await?;
    if let Some(some) = first(&commits) {
        found.push((What::Commits, format!("有提交还没有合入：{some}")));
    }
    if !stash.is_empty() {
        // Every work tree of a repository has the same stash. It says which branch an entry was made on; what it
        // does not say so plainly counts.
        let entries = ask(dir, &dot_git, &["log", "--walk-reflogs", "--format=%gs", "refs/stash"]).await?;
        let own = format!("on {}: ", branch.trim_start_matches("refs/heads/"));
        let on = ask(dir, &dot_git, &["rev-parse", "--abbrev-ref", "HEAD"]).await?;
        let now = format!("on {}: ", on.trim());
        let others = |line: &str| {
            let line = line.strip_prefix("WIP ").map(str::to_string).unwrap_or_else(|| line.replacen("On ", "on ", 1));
            line.starts_with("on ") && !line.starts_with("on (no branch)") && !line.starts_with(&own) && !line.starts_with(&now)
        };
        if !entries.lines().all(others) {
            found.push((What::Stash, "有用 git stash 存起来的改动".into()));
        }
    }

    let status = ["status", "--porcelain=v1", "-z", "--no-renames", "--untracked-files=all", "--ignored", "--ignore-submodules=none"];
    let status = ask(dir, &dot_git, &status).await?;
    let changed: Vec<&str> = status.split('\0').filter_map(|entry| entry.get(3..)).collect();
    if !changed.is_empty() {
        found.push((What::Here, format!("有改过但没提交，或者没有记录过的文件：{}", some(&changed))));
    }
    // Files git was told not to look at: `status` says nothing about them.
    let files = ask(dir, &dot_git, &["ls-files", "-v", "-z"]).await?;
    let hidden: Vec<&str> =
        files.split('\0').filter(|f| f.starts_with(|c: char| c == 'S' || c.is_ascii_lowercase())).filter_map(|f| f.get(2..)).collect();
    if !hidden.is_empty() {
        found.push((What::Here, format!("有让 git 不要检查的文件：{}", some(&hidden))));
    }
    Ok(Seen { found, commits, common: common.clone() })
}

/// Something in `dir` that is not a folder; links are not followed.
pub(super) fn any_file(dir: &Path) -> io::Result<Option<String>> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if !entry.file_type()?.is_dir() {
            return Ok(Some(name));
        }
        if let Some(inner) = any_file(&entry.path())? {
            return Ok(Some(format!("{name}/{inner}")));
        }
    }
    Ok(None)
}

/// Removes empty folders only: what came in a moment ago stops it.
fn remove_empty(dir: &Path) -> io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        if !entry.file_type()?.is_dir() {
            return Err(io::Error::other(entry.file_name().to_string_lossy()));
        }
        remove_empty(&entry.path())?;
    }
    fs::remove_dir(dir)
}

/// The folder `dir`, which nobody uses and the user did not give up, goes if nothing is in it that would be lost. `Err`
/// says why it is still there.
pub(crate) async fn take_away(dir: &Path) -> Result<(), String> {
    match fs::symlink_metadata(dir) {
        Ok(meta) if meta.is_dir() && !meta.file_type().is_symlink() => {}
        Ok(_) => return Err("它不是普通的文件夹".into()),
        Err(e) => return Err(format!("有的内容读不了：{e}")),
    }
    match fs::symlink_metadata(dir.join(".git")) {
        Ok(_) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            return match any_file(dir) {
                Ok(None) => remove_empty(dir).map_err(|e| format!("没能删掉这个空文件夹：{e}")),
                Ok(Some(file)) => Err(format!("它不是 git 工作树，但里面有文件：{file}")),
                Err(e) => Err(format!("有的内容读不了：{e}")),
            };
        }
        Err(e) => return Err(format!("有的内容读不了：{e}")),
    }
    let seen = look(dir).await?;
    seen.nothing()?;
    go(dir, Some(&seen.common), Leave::Nothing).await
}

/// On what the folder may go once nobody finds it by its name any more.
pub(super) enum Leave<'a> {
    /// There is nothing in it that would be lost.
    Nothing,
    /// The user said yes to losing what [`super::deleting::print`] says is in it; `None`: to not knowing what is.
    Given(Option<&'a str>),
}

/// The folder `dir` goes, if what is in it is still what `leave` says. `common` is where git has its notes of it.
pub(super) async fn go(dir: &Path, common: Option<&Path>, leave: Leave<'_>) -> Result<(), String> {
    // Whoever still writes there does so by its name. So it gets another one, and is looked through again: from
    // here on only a program that has one of its files open could add something.
    let name = dir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let going = if name.ends_with(GOING) { dir.to_path_buf() } else { dir.with_file_name(format!("{name}{GOING}")) };
    if going != dir {
        if going.symlink_metadata().is_ok() {
            return Err(format!("旁边还有一份没删完的 {name}{GOING}，要先处理那一份"));
        }
        fs::rename(dir, &going).map_err(|e| format!("有程序正开着它里面的文件，或者没有权限：{e}"))?;
    }
    #[cfg(test)]
    meanwhile::happen(dir, &going);
    let still = match occupancy(&going).await {
        Occupancy::Idle => match leave {
            Leave::Nothing => look(&going).await.and_then(|seen| seen.nothing()),
            Leave::Given(None) => Ok(()),
            Leave::Given(Some(print)) if super::deleting::print(&going).await == print => Ok(()),
            Leave::Given(Some(_)) => Err("确认删除以后，里面的内容又变了".into()),
        },
        _ => Err("有程序正在用它".into()),
    };
    if let Err(why) = still {
        return match fs::rename(&going, dir) {
            Ok(()) => Err(why),
            Err(e) => Err(format!("{why}；它现在叫 {name}{GOING}，没能改回原名：{e}")),
        };
    }
    let known = matches!(leave, Leave::Nothing);
    fs::remove_dir_all(&going).map_err(|e| {
        let about = if known { "里面没有别处没有的成果，但是" } else { "" };
        format!("{about}没有删干净，剩下的在 {name}{GOING}：{e}")
    })?;
    let Some(common) = common else { return Ok(()) };
    if !known {
        // One that was locked too: git would keep its notes of it.
        git(common, &["worktree", "unlock", &dir.to_string_lossy()]).await;
    }
    // Without `--force`: only an entry whose folder is gone. Git may have noticed the other name.
    for gone in [dir, &going] {
        if git(common, &["worktree", "remove", &gone.to_string_lossy()]).await.ok {
            break;
        }
    }
    Ok(())
}

/// What a test lets happen between the first look at a folder and the second.
#[cfg(test)]
pub(super) mod meanwhile {
    use std::cell::RefCell;
    use std::path::Path;

    type Event = Box<dyn FnOnce(&Path, &Path)>;
    thread_local!(static EVENT: RefCell<Option<Event>> = const { RefCell::new(None) });

    pub fn set(event: impl FnOnce(&Path, &Path) + 'static) {
        EVENT.set(Some(Box::new(event)));
    }

    pub fn happen(dir: &Path, going: &Path) {
        if let Some(event) = EVENT.take() {
            event(dir, going);
        }
    }
}

async fn common_dir(workspace: &Path) -> Result<PathBuf, String> {
    let common = git_with_env(workspace, &["rev-parse", "--path-format=absolute", "--git-common-dir"], LIMIT, PLAIN).await;
    if !common.ok {
        return Err(unanswered("rev-parse", &common.stderr));
    }
    Ok(PathBuf::from(common.stdout.trim_end_matches(['\r', '\n'])))
}

/// Where the kernel's branch `agentoffice/<name>` of `workspace` is and the commits on it that nothing else has; `None`
/// when there is no such branch.
pub(super) async fn on_branch(workspace: &Path, name: &str) -> Result<Option<(String, Vec<String>)>, String> {
    let branch = own_branch(name);
    let common = common_dir(workspace).await?;
    let tip = ask(workspace, &common, &["for-each-ref", "--format=%(objectname)", &branch]).await?;
    let tip = tip.trim();
    if tip.is_empty() {
        return Ok(None);
    }
    let commits = only_here(workspace, &common, &format!("{tip}\n"), &target(workspace, &common).await?, &branch).await?;
    Ok(Some((tip.to_string(), commits)))
}

/// Whether the kernel's branch `agentoffice/<name>` of `workspace` leads to no commit that nothing else has, and where
/// it is then; `None` when there is none. `Err` says why it has to stay.
pub(crate) async fn may_drop(workspace: &Path, name: &str) -> Result<Option<String>, String> {
    let Some((tip, commits)) = on_branch(workspace, name).await? else { return Ok(None) };
    match first(&commits) {
        Some(some) => Err(format!("分支 agentoffice/{name} 上有提交还没有合入：{some}")),
        None => Ok(Some(tip)),
    }
}

/// Whether git's own notes of the work tree `path`, whose folder is gone, lead to no commit that nothing else has: a
/// detached one, or one that was reset away. `Err` says why they have to stay.
pub(crate) async fn may_forget(workspace: &Path, path: &Path) -> Result<(), String> {
    let common = common_dir(workspace).await?;
    let unread = |e: io::Error| format!("有的内容读不了：{e}");
    let entries = match fs::read_dir(common.join("worktrees")) {
        Ok(entries) => entries,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(unread(e)),
    };
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    for entry in entries {
        let own = entry.map_err(unread)?.path();
        let Ok(at) = fs::read_to_string(own.join("gitdir")) else { continue };
        if own.join(at.trim_end()).parent().is_none_or(|dir| path_key(dir) != path_key(path)) {
            continue;
        }
        let been = ask(workspace, &own, &["rev-list", "--walk-reflogs", "HEAD"]).await?;
        if been.trim().is_empty() {
            return Err("git 没有留下这个工作树的历史记录，没法确认有没有别处没有的提交".into());
        }
        let commits = only_here(workspace, &own, &format!("HEAD\n{been}"), &target(workspace, &common).await?, &own_branch(&name)).await?;
        if let Some(some) = first(&commits) {
            return Err(format!("git 对它的记录里有提交还没有合入：{some}"));
        }
    }
    Ok(())
}

/// Deletes the branch if it may go. Git compares again, so one that moved meanwhile stays.
pub(crate) async fn drop_branch(workspace: &Path, name: &str) -> Result<(), String> {
    let Some(tip) = may_drop(workspace, name).await? else { return Ok(()) };
    let gone = delete_branch(workspace, &format!("agentoffice/{name}"), Some(&tip), GIT_TIME_LIMIT).await;
    if gone.ok { Ok(()) } else { Err(unanswered("update-ref", &gone.stderr)) }
}

impl Worktrees {
    /// What is in the worktrees folder now. To be asked before the database is: a session is there before its folder.
    pub fn entries(&self) -> Vec<PathBuf> {
        let Ok(entries) = fs::read_dir(self.base()) else { return Vec::new() };
        let mut found: Vec<PathBuf> = entries.flatten().map(|e| e.path()).filter(|p| is_inside(p, self.base())).collect();
        found.sort();
        found
    }

    /// `pruneStaleWorktrees`: of `found`, removes empty session folders and, of the sessions that no longer
    /// exist, what [`take_away`] lets go. `active` are the sessions there are; without it, or when it knows none of the
    /// sessions with a work tree on the disk, it is not to be believed and no such folder goes.
    pub async fn prune(&self, found: Vec<PathBuf>, active: Option<&[String]>) -> Pruned {
        let mut done = Pruned::default();
        let known = |dir: &Path| {
            let name = dir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            active.is_some_and(|ids| ids.contains(&name))
        };
        let holding: Vec<&PathBuf> = found.iter().filter(|dir| holds_work_tree(dir)).collect();
        let doubt = match active {
            None => Some("读不到对话列表，没法确认它属于哪个对话，所以没有清理"),
            Some(_) if !holding.is_empty() && !holding.iter().any(|dir| known(dir)) => {
                Some("磁盘上的成员工作树，数据库连一个都不认识；数据库可能丢了或换过，所以没有清理")
            }
            Some(_) => None,
        };
        for dir in &found {
            if self.quarantine_list().is_shutting_down() {
                break;
            }
            let Ok(meta) = fs::symlink_metadata(dir) else { continue };
            let mut keep = |path: &Path, why: String| done.kept.push(Kept { path: path.to_path_buf(), why });
            if !meta.is_dir() {
                keep(dir, STRANGE.into());
                continue;
            }
            let inside: Vec<PathBuf> = match fs::read_dir(dir).and_then(|all| all.map(|e| e.map(|e| e.path())).collect()) {
                Ok(inside) => inside,
                Err(e) => {
                    keep(dir, format!("有的内容读不了：{e}"));
                    continue;
                }
            };
            if known(dir) && !inside.is_empty() {
                continue;
            }
            for thread in &inside {
                if let Some(doubt) = doubt {
                    keep(thread, doubt.into());
                } else if let Err(why) = self.let_go(thread).await {
                    keep(thread, why);
                }
            }
            // Only when it is empty.
            done.removed += usize::from(fs::remove_dir(dir).is_ok());
        }
        done
    }

    /// A folder of a session that is not there any more.
    async fn let_go(&self, thread: &Path) -> Result<(), String> {
        if !fs::symlink_metadata(thread).is_ok_and(|m| m.is_dir()) {
            return Err(STRANGE.into());
        }
        let name = thread.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let target = Target {
            path: thread.to_path_buf(),
            workspace_path: owning_repository(thread).unwrap_or_else(|| thread.to_path_buf()),
            branch_name: thread.join(".git").exists().then(|| format!("agentoffice/{name}")),
            thread_id: None,
        };
        if self.guard(&target, "清理").await {
            return Err("在隔离清单里，或者有程序正在用它".into());
        }
        take_away(thread).await
    }

    /// [`Worktrees::prune`] of everything there is now.
    #[cfg(test)]
    pub async fn prune_stale(&self, active: Option<&[String]>) -> usize {
        self.prune(self.entries(), active).await.removed
    }
}

/// Whether a member's work tree is in the session folder `dir`; one that cannot be read may have one.
fn holds_work_tree(dir: &Path) -> bool {
    match fs::read_dir(dir) {
        Ok(threads) => threads.flatten().any(|thread| thread.path().join(".git").symlink_metadata().is_ok()),
        Err(e) => !matches!(e.kind(), io::ErrorKind::NotFound | io::ErrorKind::NotADirectory),
    }
}

#[cfg(test)]
#[path = "worktree_leftovers_tests.rs"]
pub(super) mod tests;
