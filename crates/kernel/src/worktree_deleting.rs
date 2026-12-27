//! What goes with a conversation that the user deletes: the work trees of its members (`<data>/worktrees/<session>/…`).
//!
//! They are looked through first ([`Worktrees::left_by`]). What nothing else has is told to the user, and goes only with
//! a yes to exactly that: [`seen`] is the digest of what was told, made again when the yes comes. Whatever changes
//! after the kernel took the yes, in the moment before a folder goes, keeps the folder ([`Worktrees::give_up`]).
//!
//! What there is, the same look says that a start goes by (`worktree_leftovers.rs`, `worktree_disk.rs`), with one
//! difference: a start stops at the first thing that keeps a folder, and here the disk is walked even if git named
//! something. The user would say yes to that, and lose what git does not see with it.
//!
//! What cannot be told counts as something. The branches of the members are never deleted here.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::sync::Semaphore;
use tokio::task::JoinSet;
use tokio::time::Instant;

use super::leftovers::{self, GOING, Kept, Leave, STRANGE, What};
use super::{Worktrees, disk, valid_id};
use crate::logging;
use crate::util;
use crate::worktree_quarantine::{Target, linked, owning_repository};

/// The user waits for the answer, and the window gives up after 15 s (`DELETE_REQUEST_TIMEOUT_MS`). A folder that takes
/// longer is one nothing is known of: the user can still say yes to that.
const PATIENCE: Duration = Duration::from_secs(10);
const AT_ONCE: usize = 4;

/// What is in one entry of a conversation's folder.
#[derive(Debug, Clone, PartialEq)]
pub struct Left {
    pub path: PathBuf,
    /// Gone for good with the folder, in words.
    pub goes: Vec<String>,
    /// Still there afterwards, in words that say where.
    pub stays: Vec<String>,
    /// Not deleted anyway: its member did not end cleanly.
    pub quarantined: bool,
    /// [`print`] of the folder; `None` when there was no time to look.
    print: Option<String>,
}

impl Left {
    /// That of its thread, also when a stop left it half deleted.
    pub fn name(&self) -> String {
        name_of(&self.path)
    }

    /// Whether the user has to know of it before it goes.
    pub fn asks(&self) -> bool {
        !self.quarantined && !(self.goes.is_empty() && self.stays.is_empty())
    }
}

fn name_of(path: &Path) -> String {
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    leftovers::plain_name(&name).to_string()
}

/// What the user was told, as a digest; the window sends it back with the yes.
pub fn seen(left: &[Left]) -> String {
    let told: Vec<Value> = left.iter().filter(|l| l.asks()).map(|l| json!([l.path.to_string_lossy(), l.goes, l.stays, l.print])).collect();
    util::hex(&Sha256::digest(Value::Array(told).to_string().as_bytes()))
}

/// Every file below `dir` with its [`disk::Stamp`]; links are not followed. What cannot be read is said to be so.
fn files(dir: &Path, at: &str, into: &mut Vec<String>) {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) => return into.push(format!("{at}\0unread {:?}", e.kind())),
    };
    for entry in entries {
        let Ok(entry) = entry else {
            into.push(format!("{at}\0unread"));
            continue;
        };
        let name = format!("{at}/{}", entry.file_name().to_string_lossy());
        match entry.metadata() {
            Ok(meta) if meta.is_dir() => {
                into.push(format!("{name}\0folder"));
                files(&entry.path(), &name, into);
            }
            Ok(meta) => into.push(format!("{name}\0{}", stamp(&entry.path(), &meta))),
            Err(e) => into.push(format!("{name}\0unread {:?}", e.kind())),
        }
    }
}

fn stamp(path: &Path, meta: &fs::Metadata) -> String {
    let leads = fs::read_link(path).map(|to| to.to_string_lossy().into_owned()).unwrap_or_default();
    format!("{:?} {leads}", disk::stamp(meta))
}

/// What is in the entry `path` now, as a digest: its files and git's own notes of it, whatever its name is. Not what they
/// say: their stamps tell that a file was written to. It judges nothing, so what cannot be read is part of it too.
pub(super) async fn print(path: &Path) -> String {
    let path = path.to_path_buf();
    let read = move || {
        let mut all = Vec::new();
        match fs::symlink_metadata(&path) {
            Ok(meta) if meta.is_dir() => files(&path, "", &mut all),
            Ok(meta) => all.push(stamp(&path, &meta)),
            Err(e) => all.push(format!("unread {:?}", e.kind())),
        }
        if let Some(own) = linked(&path) {
            files(&own, "git", &mut all);
            // Git writes this one anew now and then, whoever asks it something.
            all.retain(|line| !line.starts_with("git/gitdir\0"));
        }
        all.sort();
        util::hex(&Sha256::digest(all.join("\n").as_bytes()))
    };
    tokio::task::spawn_blocking(read).await.unwrap_or_default()
}

/// The commits only the kernel's branch of the folder has, in words that say where they are.
async fn on_branch(dir: &Path, name: &str) -> (Vec<String>, Option<String>) {
    let Some(repository) = owning_repository(dir) else { return (vec![], None) };
    match leftovers::on_branch(&repository, name).await {
        Ok(Some((_, commits))) if !commits.is_empty() => {
            let place = repository.to_string_lossy();
            let told = format!("分支 agentoffice/{name} 上还没有合入的提交 {} 个（仓库：{place}）", commits.len());
            (commits, Some(told))
        }
        _ => (vec![], None),
    }
}

const SLOW: &str = "看不出里面有没有没保存的成果：东西太多，没能及时看完";

/// Fills in `goes` and `stays` of an entry. What it found stays there when it is stopped in the middle.
async fn look(left: &mut Left) {
    let unknown = |why: String| format!("看不出里面有没有没保存的成果：{why}");
    let path = left.path.clone();
    match fs::symlink_metadata(&path) {
        Ok(meta) if meta.is_dir() => {}
        Ok(_) => return left.goes.push(STRANGE.into()),
        Err(e) => return left.goes.push(unknown(e.to_string())),
    }
    if leftovers::is_there(&path.join(".git")) == Ok(false) {
        return match leftovers::any_file(&path) {
            Ok(None) => {}
            Ok(Some(file)) => left.goes.push(format!("它不是 git 工作树，但里面有文件：{file}")),
            Err(e) => left.goes.push(unknown(e.to_string())),
        };
    }
    let name = left.name();
    let asked = leftovers::asked(&path).await;
    let (branch, told) = on_branch(&path, &name).await;
    left.stays.extend(told);
    let mut looked = match asked {
        Ok(looked) => looked,
        Err(why) => return left.goes.push(unknown(why)),
    };
    for (what, said) in std::mem::take(&mut looked.found) {
        match what {
            What::Here => left.goes.push(said),
            What::Stash => left.stays.push(format!("{said}，在项目仓库的 git stash 列表里")),
            What::Commits => {
                let loose = looked.commits.iter().filter(|commit| !branch.contains(commit)).count();
                if loose > 0 {
                    left.goes.push(format!("有 {loose} 个没有合入的提交不在分支 agentoffice/{name} 上"));
                }
            }
        }
    }
    match looked.walk(&path).await {
        Ok(()) => left.goes.extend(looked.found.into_iter().map(|(_, said)| format!("{said}（逐个核对时遇到的第一处，可能不止这些）"))),
        Err(why) => left.goes.push(unknown(why)),
    }
}

impl Worktrees {
    /// What is in the folder of a conversation, entry by entry. Changes nothing.
    pub async fn left_by(&self, session_id: &str) -> Vec<Left> {
        self.left_by_within(session_id, PATIENCE).await
    }

    async fn left_by_within(&self, session_id: &str, patience: Duration) -> Vec<Left> {
        let (until, places) = (Instant::now() + patience, Arc::new(Semaphore::new(AT_ONCE)));
        let mut looking = JoinSet::new();
        for path in self.entries_of(session_id) {
            let quarantined = self.is_quarantined(&path).await;
            let places = places.clone();
            looking.spawn(async move {
                let mut left = Left { path, goes: vec![], stays: vec![], quarantined, print: None };
                if quarantined {
                    left.stays.push(format!("成员的文件夹 {}：它没有停干净，会留着不删", left.path.display()));
                    return left;
                }
                let work = async {
                    let _place = places.acquire_owned().await;
                    // First: what comes in while it is looked through is no part of it.
                    left.print = Some(print(&left.path).await);
                    look(&mut left).await;
                };
                if tokio::time::timeout_at(until, work).await.is_err() {
                    left.goes.push(SLOW.into());
                }
                left
            });
        }
        let mut all = looking.join_all().await;
        all.sort_by(|a, b| a.path.cmp(&b.path));
        all
    }

    /// What a stop left half deleted comes first: its folder cannot go before it.
    fn entries_of(&self, session_id: &str) -> Vec<PathBuf> {
        let dir = self.base.join(session_id);
        // A link in its place is not looked behind.
        if !valid_id(session_id) || !fs::symlink_metadata(&dir).is_ok_and(|m| m.is_dir()) {
            return Vec::new();
        }
        let mut all: Vec<PathBuf> = fs::read_dir(&dir).map(|all| all.flatten().map(|e| e.path()).collect()).unwrap_or_default();
        all.sort_by_key(|path| !path.to_string_lossy().ends_with(GOING));
        all
    }

    /// `cleanupSessionWorktrees`: the user deleted the conversation and said yes to losing what `left` tells. What is
    /// not as it was told, or in use, stays; the answer says why.
    pub async fn give_up(&self, session_id: &str, left: &[Left]) -> Vec<Kept> {
        let mut kept = Vec::new();
        for path in self.entries_of(session_id) {
            let told = left.iter().find(|l| l.path == path && l.asks());
            if let Err(why) = self.give_up_one(&path, told).await {
                kept.push(Kept { path, why });
            }
        }
        if valid_id(session_id) {
            // Only when it is empty.
            let _ = fs::remove_dir(self.base.join(session_id));
        }
        kept
    }

    async fn give_up_one(&self, path: &Path, told: Option<&Left>) -> Result<(), String> {
        let folder = fs::symlink_metadata(path).is_ok_and(|m| m.is_dir());
        if !folder {
            let as_told = match told {
                Some(Left { print: Some(was), .. }) => print(path).await == *was,
                told => told.is_some(),
            };
            if !as_told {
                return Err(STRANGE.into());
            }
            // A link to a folder is one on Windows.
            return fs::remove_file(path).or_else(|_| fs::remove_dir(path)).map_err(|e| format!("没能删掉：{e}"));
        }
        let target = Target {
            path: path.to_path_buf(),
            workspace_path: owning_repository(path).unwrap_or_else(|| path.to_path_buf()),
            branch_name: path.join(".git").exists().then(|| format!("agentoffice/{}", name_of(path))),
            thread_id: None,
        };
        if self.guard(&target, "清理").await {
            return Err("在隔离清单里，或者有程序正在用它".into());
        }
        let Some(told) = told else {
            let why = leftovers::clear_away(path).await?;
            logging::info("WORKTREE", "对话已删除，成员的工作树也删掉了", json!({ "path": path.to_string_lossy(), "why": why }));
            return Ok(());
        };
        let common = linked(path).and_then(|own| own.ancestors().nth(2).map(Path::to_path_buf)).filter(|dir| dir.is_dir());
        leftovers::go(path, common.as_deref(), Leave::Given(told.print.as_deref())).await
    }

    /// The user said yes to whatever is there.
    #[cfg(test)]
    pub async fn cleanup_session(&self, session_id: &str) {
        let left = self.left_by(session_id).await;
        self.give_up(session_id, &left).await;
    }
}

#[cfg(test)]
#[path = "worktree_deleting_tests.rs"]
mod tests;
