//! What a start takes away of the folders of members (`<data>/worktrees/<session>/<thread>`), and what it leaves.
//!
//! A folder is asked itself, with its own git, and not the database: a session is unknown just as well because the
//! database was lost or replaced. The database may speak for a folder (its session is there), never against it. What
//! goes without the user having said so is only what has nothing in it that would be lost ([`look`]); whatever cannot
//! be told, for whatever reason, counts as something. A warning of git too: git leaves out what it warns about and
//! still ends well. What is on the disk is not asked of git at all but walked (`worktree_disk.rs`).
//!
//! What a member committed is not lost while the branch the user's repository is on has it, or the candidate branch
//! of its run (`agentoffice/run-*`), where its accepted work goes. No start deletes such a branch; the end of a run
//! does (`git_run.rs`, `close`), once the user's branch has it or when it has nothing new.
//!
//! What goes and what stays is logged, each with the reason.

use std::collections::HashSet;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde_json::json;

use super::disk::{self, Entries};
use super::{GIT_TIME_LIMIT, Git, Worktrees, delete_branch, git, git_fed, git_with_env, is_inside};
use crate::logging;
use crate::worktree_quarantine::{Kind, Occupancy, Target, occupancy, owning_repository, path_key};

const LIMIT: Duration = Duration::from_secs(60);
const NAMED: usize = 5;
/// The name a folder has while it is deleted: `<thread>.deleting`. Not one a member can get, and no proof of anything:
/// what a stop in the middle leaves is looked through like any other folder.
pub(super) const GOING: &str = ".deleting";
/// Of what lies where only the kernel's own folders should.
pub(super) const STRANGE: &str = "不是程序放在这里的文件，没法确认是谁的、还要不要";
const CANDIDATES: &str = "--glob=refs/heads/agentoffice/run-*";
/// Git answers in the user's language otherwise.
const PLAIN: &[(&str, &str)] = &[("LC_ALL", "C"), ("LANGUAGE", "C")];
/// What git keeps next to the index while something is only half done.
const HALF_DONE: [&str; 7] = ["MERGE_HEAD", "CHERRY_PICK_HEAD", "REVERT_HEAD", "BISECT_LOG", "rebase-merge", "rebase-apply", "sequencer"];

/// A folder that is still there, or is not any more, and why.
#[derive(Debug, Clone, PartialEq)]
pub struct Kept {
    pub path: PathBuf,
    pub why: String,
}

/// What [`Worktrees::prune`] did. Every line of it is logged at once: a stop may come before the end.
#[derive(Debug, Default)]
pub struct Pruned {
    /// Entries of the worktrees folder that are gone.
    pub removed: usize,
    /// Work trees and empty folders that are gone, and why they could go.
    pub gone: Vec<Kept>,
    pub kept: Vec<Kept>,
}

impl Pruned {
    fn keep(&mut self, path: &Path, why: String) {
        logging::warn("WORKTREE", "成员的旧工作树留着没删", json!({ "path": path.to_string_lossy(), "why": why }));
        self.kept.push(Kept { path: path.to_path_buf(), why });
    }

    fn gone(&mut self, path: &Path, why: String) {
        logging::info("WORKTREE", "成员的旧工作树删掉了", json!({ "path": path.to_string_lossy(), "why": why }));
        self.gone.push(Kept { path: path.to_path_buf(), why });
    }
}

fn unanswered(command: &str, said: &str) -> String {
    let said = said.lines().map(str::trim).find(|line| !line.is_empty()).unwrap_or("没有说明");
    format!("git 答不出里面有没有别处没有的成果（{command}：{}）", said.chars().take(200).collect::<String>())
}

/// What git said, if it is a whole answer.
fn answer(command: &str, out: Git, began: Instant, limit: Duration) -> Result<String, String> {
    match out.ok && out.stderr.trim().is_empty() {
        true => Ok(out.stdout),
        false if began.elapsed() >= limit => Err(unanswered(command, &format!("超时，{} 秒里没有答完", limit.as_secs()))),
        false => Err(unanswered(command, &out.stderr)),
    }
}

/// Asks the repository `git_dir` something that changes nothing, not even the index. `dir` is where it runs.
pub(super) async fn ask(dir: &Path, git_dir: &Path, args: &[&str]) -> Result<String, String> {
    let git_dir = format!("--git-dir={}", git_dir.to_string_lossy());
    let work_tree = format!("--work-tree={}", dir.to_string_lossy());
    let mut argv = vec!["--no-optional-locks", "--no-replace-objects", git_dir.as_str(), work_tree.as_str()];
    argv.extend_from_slice(args);
    let began = Instant::now();
    answer(args[0], git_with_env(dir, &argv, LIMIT, PLAIN).await, began, LIMIT)
}

/// [`ask`] with something to read.
pub(super) async fn fed(dir: &Path, git_dir: &Path, args: &[&str], input: &str, limit: Duration) -> Result<String, String> {
    let git_dir = format!("--git-dir={}", git_dir.to_string_lossy());
    let work_tree = format!("--work-tree={}", dir.to_string_lossy());
    let mut argv = vec!["--no-optional-locks", "--no-replace-objects", git_dir.as_str(), work_tree.as_str()];
    argv.extend_from_slice(args);
    let began = Instant::now();
    answer(args[0], git_fed(dir, &argv, limit, PLAIN, input.as_bytes(), None).await, began, limit)
}

/// The name a folder has when nobody is deleting it.
pub(super) fn plain_name(name: &str) -> &str {
    name.strip_suffix(GOING).unwrap_or(name)
}

fn name_of(dir: &Path) -> String {
    dir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

/// Whether both are the folder of the same member, under whichever of its two names.
pub(super) fn same_place(a: &Path, b: &Path) -> bool {
    let key = |dir: &Path| path_key(&dir.with_file_name(plain_name(&name_of(dir))));
    key(a) == key(b)
}

/// Whether there is anything at `path`. What cannot be looked at is not taken for missing.
pub(super) fn is_there(path: &Path) -> Result<bool, String> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(format!("有的内容读不了：{e}")),
    }
}

fn some(names: &[&str]) -> String {
    let more = if names.len() > NAMED { format!(" 等 {} 个", names.len()) } else { String::new() };
    format!("{}{more}", names.iter().take(NAMED).copied().collect::<Vec<_>>().join("、"))
}

/// The branch the kernel made for the folder of this name.
fn own_branch(name: &str) -> String {
    format!("refs/heads/agentoffice/{}", plain_name(name))
}

/// The branch the user's repository is on.
async fn target(dir: &Path, common: &Path) -> Result<String, String> {
    let on = ask(dir, common, &["symbolic-ref", "HEAD"]).await?.trim().to_string();
    if on.starts_with("refs/heads/") { Ok(on) } else { Err(format!("项目的 git 仓库现在停在 {on}，没法比较")) }
}

/// The commits `from` leads to that neither `target` nor a candidate branch has. `own` is no candidate branch,
/// whatever it is called.
async fn only_here(dir: &Path, git_dir: &Path, from: &str, target: &str, own: &str) -> Result<Vec<String>, String> {
    let own = format!("--exclude={own}");
    let args = ["rev-list", "--stdin", "--not", target, own.as_str(), CANDIDATES];
    Ok(fed(dir, git_dir, &args, from, LIMIT).await?.lines().map(str::to_string).collect())
}

/// The first of `commits`, and how many there are.
fn first(commits: &[String]) -> Option<String> {
    let more = if commits.len() > 1 { format!(" 等 {} 个", commits.len()) } else { String::new() };
    commits.first().map(|commit| format!("{}{more}", commit.chars().take(12).collect::<String>()))
}

/// Something in a work tree that nothing else has.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum What {
    /// In the folder, or in git's own notes of it: goes with it.
    Here,
    /// Commits; `commits` has all of them.
    Commits,
    /// Of the whole repository: outlives the folder.
    Stash,
}

type Found = Vec<(What, String)>;

fn joined(found: &Found) -> String {
    found.iter().map(|(_, said)| said.as_str()).collect::<Vec<_>>().join("；")
}

/// What [`look`] saw.
pub(crate) struct Looked {
    /// What nothing else has; only when it is empty was everything looked at.
    pub found: Found,
    /// Commits of this work tree that nothing else has.
    pub commits: Vec<String>,
    /// The git folder of the repository it belongs to.
    pub common: PathBuf,
    /// Its own part of that folder.
    own: PathBuf,
    /// The commit it stands on.
    head: String,
    /// All that was on the disk, there and in `own`, before any of it was judged.
    entries: Entries,
    records: Entries,
    /// The files git named; a folder ends with `/`.
    named: HashSet<String>,
}

impl Looked {
    /// What git did not name, by going through the disk: [`asked`] is only half of a look. Takes long.
    pub(super) async fn walk(&mut self, dir: &Path) -> Result<(), String> {
        let dot_git = dir.join(".git");
        self.head = ask(dir, &dot_git, &["rev-parse", "HEAD"]).await?.trim().chars().take(12).collect();
        self.entries = disk::walked(dir).await?;
        let beyond = disk::beyond_head(dir, &dot_git, &self.entries, &self.named).await?;
        self.found.extend(beyond.map(|said| (What::Here, said)));
        Ok(())
    }

    /// Whether nothing changed since, there or, by now, in `dir`. Quick: nothing is read and git is not asked.
    async fn still(&self, dir: &Path) -> Result<(), String> {
        for (before, now) in [(&self.entries, disk::walked(dir).await?), (&self.records, disk::walked(&self.own).await?)] {
            if let Some(name) = disk::difference(before, &now) {
                return Err(format!("查看的时候里面还在变：{name}"));
            }
        }
        Ok(())
    }

    fn why(&self) -> String {
        let files = self.entries.len().saturating_sub(1);
        format!("里面的 {files} 项都和提交 {} 里的一样，它的提交在项目的当前分支或候选分支上都有", self.head)
    }
}

/// What the registration `own` of a work tree, whose git folder is `git_dir`, has that would be lost with it.
async fn recorded(dir: &Path, git_dir: &Path, own: &Path, common: &Path, branch: &str) -> Result<(Found, Vec<String>), String> {
    let mut found = Found::new();
    for (file, what) in
        HALF_DONE.iter().map(|file| (*file, "有做到一半的合并、变基或类似操作")).chain([("locked", "被 git worktree lock 锁住了")])
    {
        if is_there(&own.join(file))? && !found.iter().any(|(_, one)| one == what) {
            found.push((What::Here, what.to_string()));
        }
    }

    let refs = ["for-each-ref", "--format=%(refname)", branch, "refs/worktree", "refs/bisect", "refs/rewritten", "refs/stash"];
    let refs = ask(dir, git_dir, &refs).await?;
    let (stash, refs): (Vec<&str>, Vec<&str>) = refs.lines().partition(|name| *name == "refs/stash");
    // Whatever they lead to: it need not be a commit, and nobody else can see them.
    let (branches, private): (Vec<&str>, Vec<&str>) = refs.into_iter().partition(|name| *name == branch);
    if !private.is_empty() {
        found.push((What::Here, format!("有只属于这个工作树的 git 引用：{}", some(&private))));
    }
    // Where the work tree has been: also what a member reset away again.
    let been = ask(dir, git_dir, &["rev-list", "--walk-reflogs", "HEAD"]).await?;
    if been.trim().is_empty() {
        return Err("git 没有留下这个工作树的历史记录，没法确认有没有别处没有的提交".into());
    }
    let from = format!("HEAD\n{}\n{been}", branches.join("\n")).replace("\n\n", "\n");
    let commits = only_here(dir, git_dir, &from, &target(dir, common).await?, branch).await?;
    if let Some(some) = first(&commits) {
        found.push((What::Commits, format!("有提交还没有合入：{some}")));
    }
    if !stash.is_empty() {
        // Every work tree of a repository has the same stash. It says which branch an entry was made on; what it
        // does not say so plainly counts.
        let entries = ask(dir, git_dir, &["log", "--walk-reflogs", "--format=%gs", "refs/stash"]).await?;
        let own = format!("on {}: ", branch.trim_start_matches("refs/heads/"));
        let on = ask(dir, git_dir, &["rev-parse", "--abbrev-ref", "HEAD"]).await?;
        let now = format!("on {}: ", on.trim());
        let made: Vec<String> =
            entries.lines().map(|line| line.strip_prefix("WIP ").map_or_else(|| line.replacen("On ", "on ", 1), str::to_string)).collect();
        if made.iter().any(|line| line.starts_with(&own) || line.starts_with(&now)) {
            found.push((What::Stash, "有用 git stash 存起来的改动".into()));
        } else if made.iter().any(|line| !line.starts_with("on ") || line.starts_with("on (no branch)")) {
            found.push((What::Stash, "项目仓库里有一条 git stash 没写是在哪个分支上存的，可能是在这里存的".into()));
        }
    }
    Ok((found, commits))
}

/// Whether the work tree `dir` has anything that nothing else has, and what else has to be known to remove it.
pub(crate) async fn look(dir: &Path) -> Result<Looked, String> {
    let mut looked = asked(dir).await?;
    // Git's own answers say more plainly what it is. That there is nothing only the disk can say.
    if looked.found.is_empty() {
        looked.walk(dir).await?;
    }
    Ok(looked)
}

/// What git itself says of the work tree `dir`. It does not name everything: see [`Looked::walk`].
pub(super) async fn asked(dir: &Path) -> Result<Looked, String> {
    let dot_git = dir.join(".git");
    let places = ask(dir, &dot_git, &["rev-parse", "--path-format=absolute", "--git-dir", "--git-common-dir"]).await?;
    let places: Vec<PathBuf> = places.lines().map(PathBuf::from).collect();
    let [own, common] = places.as_slice() else { return Err(unanswered("rev-parse", "")) };
    if own.parent() != Some(&common.join("worktrees")) {
        return Err("里面的 git 仓库不是程序建的那种工作树，没法确认有没有别处没有的成果".into());
    }
    match disk::registered(own)? {
        Some(at) if same_place(&at, dir) => {}
        at => {
            let at = at.map_or("没有写".to_string(), |at| at.display().to_string());
            return Err(format!("它的 .git 指向的登记属于别的文件夹（{at}），没法确认有没有别处没有的成果"));
        }
    }
    let records = disk::walked(own).await?;
    let (mut found, commits) = recorded(dir, &dot_git, own, common, &own_branch(&name_of(dir))).await?;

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
    let named = changed.iter().chain(&hidden).map(|name| name.to_string()).collect();
    let (common, own) = (common.clone(), own.clone());
    Ok(Looked { found, commits, common, own, head: String::new(), entries: Entries::new(), records, named })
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

/// The folder `dir`, which nobody uses and the user did not give up, goes if nothing is in it that would be lost, and
/// `Ok` says why it could. `Err` says why it is still there.
pub(crate) async fn clear_away(dir: &Path) -> Result<String, String> {
    match fs::symlink_metadata(dir) {
        Ok(meta) if meta.is_dir() && !meta.file_type().is_symlink() => {}
        Ok(_) => return Err("它不是普通的文件夹".into()),
        Err(e) => return Err(format!("有的内容读不了：{e}")),
    }
    if !is_there(&dir.join(".git"))? {
        return match any_file(dir) {
            Ok(None) => remove_empty(dir).map(|()| "它是空的文件夹".into()).map_err(|e| format!("没能删掉这个空文件夹：{e}")),
            Ok(Some(file)) => Err(format!("它不是 git 工作树，但里面有文件：{file}")),
            Err(e) => Err(format!("有的内容读不了：{e}")),
        };
    }
    let looked = look(dir).await?;
    if !looked.found.is_empty() {
        return Err(joined(&looked.found));
    }
    go(dir, Some(&looked.common), Leave::Nothing(&looked)).await?;
    Ok(looked.why())
}

/// On what the folder may go in the last moment.
pub(super) enum Leave<'a> {
    /// There is nothing in it that would be lost, and nothing changed since that was seen.
    Nothing(&'a Looked),
    /// The user said yes to losing what [`super::deleting::print`] says is in it; `None`: to not knowing what is.
    Given(Option<&'a str>),
}

/// The folder `dir` goes, if what is in it is still what `leave` says. `common` is the git folder it is registered in.
pub(super) async fn go(dir: &Path, common: Option<&Path>, leave: Leave<'_>) -> Result<(), String> {
    // All that takes time is done. It gets another name for the last moment, because whoever still writes there does so
    // by its name, and because Windows refuses that while a program has something in it open: from here on only a
    // program that had one of its files open before (POSIX) could add something. So once more, but only quickly, and
    // it is gone or has its name back.
    let name = name_of(dir);
    let going = if name.ends_with(GOING) { dir.to_path_buf() } else { dir.with_file_name(format!("{name}{GOING}")) };
    if going != dir {
        if is_there(&going)? {
            return Err(format!("旁边还有一份没删完的 {name}{GOING}，要先处理那一份"));
        }
        fs::rename(dir, &going).map_err(|e| format!("有程序正开着它里面的文件，或者没有权限：{e}"))?;
    }
    #[cfg(test)]
    meanwhile::happen(dir, &going);
    let still = match occupancy(&going).await {
        Occupancy::Idle => match leave {
            Leave::Nothing(looked) => looked.still(&going).await,
            Leave::Given(None) => Ok(()),
            Leave::Given(Some(print)) if super::deleting::print(&going).await == print => Ok(()),
            Leave::Given(Some(_)) => Err("确认删除以后，里面的内容又变了".into()),
        },
        _ => Err("有程序正在用它".into()),
    };
    if let Err(why) = still {
        // Not over a folder that somebody made there meanwhile.
        let back = if dir != going && is_there(dir)? {
            Err("原来的名字又被用了".to_string())
        } else {
            fs::rename(&going, dir).map_err(|e| e.to_string())
        };
        return match back {
            Ok(()) => Err(why),
            Err(e) => Err(format!("{why}；它现在叫 {name}{GOING}，没能改回原名：{e}")),
        };
    }
    let given = matches!(leave, Leave::Given(_));
    fs::remove_dir_all(&going).map_err(|e| {
        let about = if given { "" } else { "里面没有别处没有的成果，但是" };
        format!("{about}没有删干净，剩下的在 {}：{e}", name_of(&going))
    })?;
    let Some(common) = common else { return Ok(()) };
    if given {
        // One that was locked too: git would keep its notes of it.
        for name in [dir, &going] {
            git(common, &["worktree", "unlock", &name.to_string_lossy()]).await;
        }
    }
    unregister(common, dir).await;
    Ok(())
}

/// [`clear_away`] without the reason why it could go.
#[cfg(test)]
pub(crate) async fn take_away(dir: &Path) -> Result<(), String> {
    clear_away(dir).await.map(drop)
}

/// Drops the registration of a folder that is gone. Git deletes a folder that is there, so there must be none, under
/// neither name.
async fn unregister(common: &Path, dir: &Path) {
    let plain = dir.with_file_name(plain_name(&name_of(dir)));
    let going = dir.with_file_name(format!("{}{GOING}", name_of(&plain)));
    let mut dropped = false;
    if is_there(&plain) == Ok(false) && is_there(&going) == Ok(false) {
        for gone in [&plain, &going] {
            // Without `--force`. Git may have noticed the other name.
            dropped = dropped || git(common, &["worktree", "remove", &gone.to_string_lossy()]).await.ok;
        }
    }
    if !dropped {
        let why = "文件夹删掉了，它在项目仓库里的登记还留着";
        logging::warn("WORKTREE", why, json!({ "path": dir.to_string_lossy(), "why": "同名的文件夹还在，或者 git 没有答应" }));
    }
}

/// Gives `dir` its name back when a stop in the middle of [`clear_away`] left it as `<name>.deleting`: whoever lists it
/// lists it by its name, and would take it for gone. When that fails, the folder stays under the other name.
pub(crate) fn put_back(dir: &Path) -> Result<(), String> {
    let name = name_of(dir);
    let going = dir.with_file_name(format!("{name}{GOING}"));
    if is_there(dir)? || !is_there(&going)? {
        return Ok(());
    }
    fs::rename(&going, dir).map_err(|e| format!("它现在叫 {name}{GOING}，没能改回原名：{e}"))
}

/// The folder `dir` of a member is not there any more. Whether what `workspace` still has registered for it can go
/// too; `Err` says why not. `true`: there is something registered.
pub(crate) async fn may_forget(workspace: &Path, dir: &Path) -> Result<bool, String> {
    let common = common_of(workspace).await?;
    let branch = own_branch(&name_of(dir));
    let all = disk::registrations(&common, dir)?;
    for own in &all {
        let (mut found, _) = recorded(workspace, own, own, &common, &branch).await?;
        // What was added and not committed is only in the index of the work tree.
        let added = ask(workspace, own, &["diff-index", "--cached", "--name-only", "-z", "HEAD"]).await?;
        let added: Vec<&str> = added.split_terminator('\0').collect();
        if !added.is_empty() {
            found.push((What::Here, format!("有 git add 过但没提交的文件：{}", some(&added))));
        }
        if !found.is_empty() {
            return Err(format!("文件夹已经不在了，但项目仓库里它的登记还有别处没有的成果：{}", joined(&found)));
        }
    }
    Ok(!all.is_empty())
}

async fn common_of(workspace: &Path) -> Result<PathBuf, String> {
    let args = ["rev-parse", "--path-format=absolute", "--git-common-dir"];
    let began = Instant::now();
    let common = git_with_env(workspace, &args, LIMIT, PLAIN).await;
    // A warning is no reason to doubt this one.
    let common = Git { stderr: if common.ok { String::new() } else { common.stderr }, ..common };
    answer("rev-parse", common, began, LIMIT).map(|common| PathBuf::from(common.trim_end_matches(['\r', '\n'])))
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

/// Where the kernel's branch `agentoffice/<name>` of `workspace` is and the commits on it that nothing else has; `None`
/// when there is no such branch.
pub(super) async fn on_branch(workspace: &Path, name: &str) -> Result<Option<(String, Vec<String>)>, String> {
    let branch = own_branch(name);
    let common = common_of(workspace).await?;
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

/// Deletes the branch if it may go. Git compares again, so one that moved meanwhile stays.
pub(crate) async fn drop_branch(workspace: &Path, name: &str) -> Result<(), String> {
    let Some(tip) = may_drop(workspace, name).await? else { return Ok(()) };
    #[cfg(test)]
    meanwhile::happen(workspace, workspace);
    let gone = delete_branch(workspace, &format!("agentoffice/{name}"), Some(&tip), GIT_TIME_LIMIT).await;
    if gone.ok { Ok(()) } else { Err(unanswered("update-ref", &gone.stderr)) }
}

impl Worktrees {
    /// What is in the worktrees folder now. To be asked before the database is: a session is there before its folder.
    pub fn entries(&self) -> Vec<PathBuf> {
        let all = fs::read_dir(self.base()).and_then(|all| all.map(|e| e.map(|e| e.path())).collect::<io::Result<Vec<_>>>());
        let mut found = all.unwrap_or_else(|e| {
            if e.kind() != io::ErrorKind::NotFound {
                let why = format!("有的内容读不了：{e}");
                logging::warn("WORKTREE", "没有清理成员的旧工作树", json!({ "path": self.base().to_string_lossy(), "why": why }));
            }
            Vec::new()
        });
        found.retain(|p| is_inside(p, self.base()));
        found.sort();
        found
    }

    /// `pruneStaleWorktrees`: of `found`, removes empty session folders and, of the sessions that no longer exist, what
    /// [`clear_away`] lets go. `active` are the sessions there are; without it, or when it knows none of the sessions
    /// with a work tree on the disk, it is not to be believed and no such folder goes. Of a session that exists only
    /// what a stop left half deleted is looked at. A file that is no member's stays: nothing says whose it is.
    pub async fn prune(&self, found: Vec<PathBuf>, active: Option<&[String]>) -> Pruned {
        let mut done = Pruned::default();
        let known = |dir: &Path| active.is_some_and(|ids| ids.contains(&name_of(dir)));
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
            match fs::symlink_metadata(dir) {
                Ok(meta) if meta.is_dir() => {}
                Ok(_) => {
                    done.keep(dir, STRANGE.into());
                    continue;
                }
                Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                Err(e) => {
                    done.keep(dir, format!("有的内容读不了：{e}"));
                    continue;
                }
            }
            let inside: Vec<PathBuf> = match fs::read_dir(dir).and_then(|all| all.map(|e| e.map(|e| e.path())).collect()) {
                Ok(inside) => inside,
                Err(e) => {
                    done.keep(dir, format!("有的内容读不了：{e}"));
                    continue;
                }
            };
            for thread in &inside {
                if self.quarantine_list().is_shutting_down() {
                    return done;
                }
                let half = name_of(thread).ends_with(GOING);
                if known(dir) && !half {
                    continue;
                }
                if let Some(doubt) = doubt {
                    done.keep(thread, doubt.into());
                } else if !fs::symlink_metadata(thread).is_ok_and(|m| m.is_dir()) {
                    done.keep(thread, STRANGE.into());
                } else {
                    let (at, ended) = self.let_go(thread, known(dir)).await;
                    match ended {
                        Ok(why) => done.gone(&at, why),
                        Err(why) => done.keep(&at, why),
                    }
                }
            }
            // Only when it is empty.
            if !(known(dir) && !inside.is_empty()) && fs::remove_dir(dir).is_ok() {
                done.removed += 1;
                if inside.is_empty() {
                    done.gone(dir, "它是空的文件夹".into());
                }
            }
        }
        done
    }

    /// A folder of a session that is not there any more, or one half deleted: where it is or was in the end, and what
    /// came of it.
    async fn let_go(&self, thread: &Path, known: bool) -> (PathBuf, Result<String, String>) {
        let plain = thread.with_file_name(plain_name(&name_of(thread)));
        if let Err(why) = put_back(&plain) {
            return (thread.to_path_buf(), Err(why));
        }
        // Still under the other name when its own is taken.
        let at = if is_there(thread) == Ok(true) { thread.to_path_buf() } else { plain };
        let target = Target {
            path: at.clone(),
            workspace_path: owning_repository(&at).unwrap_or_else(|| at.clone()),
            branch_name: at.join(".git").exists().then(|| format!("agentoffice/{}", plain_name(&name_of(&at)))),
            thread_id: None,
        };
        if self.guard(&target, "清理").await {
            return (at, Err("在隔离清单里，或者有程序正在用它".into()));
        }
        let ended = clear_away(&at).await;
        if known && at != thread && ended.is_err() {
            // Nothing else would look at it again, or say that it is there.
            self.quarantine(&target, Kind::Shutdown, "上次清理停在半路，里面可能有别处没有的成果", &[]).await;
        }
        (at, ended)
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
