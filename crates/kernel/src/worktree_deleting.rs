//! What goes with a conversation that the user deletes: the work trees of its members (`<data>/worktrees/<session>/…`).
//!
//! They are looked through first ([`Worktrees::left_by`], with [`leftovers::look`]). What nothing else has is told to
//! the user, and goes only with a yes to exactly that: [`seen`] is the digest of what was told, made again when the yes
//! comes. The route makes a [`Confirmed`] for each folder of what was seen in it; a folder that changed after that
//! stays ([`super::removing`]).
//!
//! A folder that was not seen as a whole has no such digest. Nobody could tell whether it changed after the yes, so it
//! stays, and the user is told so. What stays is put on the list of leftovers (`worktree_list.rs`). The branches of the
//! members are never deleted.
//!
//! The folders go before the conversation, so the answer of the route says what became of each. Who did not get that
//! answer asks for the conversation again, and is told what the list has of it ([`Worktrees::left_of`]).

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::sync::Semaphore;
use tokio::task::JoinSet;
use tokio::time::Instant;

use super::leftovers::{self, GOING, Item, Kept, Report, Whereabouts, name_of, own_key, plain_name};
use super::list::{Leftover, Listed, State};
use super::{Answers, Cleaned, Worktrees, valid_id};
use crate::logging;
use crate::routes::confirmed::Confirmed;
use crate::util;
use crate::worktree_quarantine::{Target, linked, owning_repository};

/// The user waits for the answer, and the window gives up after 2 min (`DELETE_REQUEST_TIMEOUT_MS`). A folder that takes
/// longer was not seen as a whole. Measured on Windows with all processors busy: 20 members took up to 14.3 s, 40 took
/// 27.6 s; hardly busy, 40 took 3.3 s.
/// The tests are about what is seen, not about how fast; for them it is only against hanging.
const PATIENCE: Duration = Duration::from_secs(if cfg!(test) { 600 } else { 30 });
const AT_ONCE: usize = 4;
const SLOW: &str = "没能及时看完，东西太多或者电脑正忙";

/// Whether a folder can go with a yes.
#[derive(Debug, Clone, PartialEq)]
pub enum Fate {
    /// Its [`Report::seen`].
    Seen(String),
    /// It stays: why not all of it was seen.
    Unseen(String),
    /// It stays: its member did not end cleanly.
    Quarantined,
}

/// What is in one entry of a conversation's folder.
#[derive(Debug, Clone, PartialEq)]
pub struct Left {
    pub path: PathBuf,
    /// Gone for good with the folder, in words.
    pub goes: Vec<String>,
    /// What could not be told, which goes with the folder too.
    pub unclear: Vec<String>,
    /// Still there afterwards, in words that say where.
    pub stays: Vec<String>,
    /// The member's own branch and the project it is in.
    pub branch: Option<(String, PathBuf)>,
    pub fate: Fate,
}

impl Left {
    fn new(path: PathBuf, report: Report, branch: Option<(String, PathBuf)>) -> Left {
        let Report { lost, stays, unclear, seen } = report;
        match seen {
            Some(seen) => Left { path, goes: lost, unclear, stays, branch, fate: Fate::Seen(seen) },
            None => Left::that_stays(path, Fate::Unseen(unclear.join("；")), branch),
        }
    }

    /// Nothing in it is lost, whatever it is.
    fn that_stays(path: PathBuf, fate: Fate, branch: Option<(String, PathBuf)>) -> Left {
        let why = match &fate {
            Fate::Unseen(why) => format!("里面没能看全（{why}）"),
            _ => "它没有停干净".into(),
        };
        let stays = vec![format!("成员的文件夹 {}：{why}，会留着不删", path.display())];
        Left { path, goes: vec![], unclear: vec![], stays, branch, fate }
    }

    /// That of its thread, also when a stop left it half deleted.
    pub fn name(&self) -> String {
        plain_name(&name_of(&self.path)).to_string()
    }

    /// Whether the user has to know of it before it goes. That a branch stays is no reason to ask.
    pub fn asks(&self) -> bool {
        self.fate != Fate::Quarantined && !(self.goes.is_empty() && self.unclear.is_empty() && self.stays.is_empty())
    }

    /// `stays`, and that the branch does.
    pub fn staying(&self) -> Vec<String> {
        let branch = self.branch.as_ref().map(|(name, repository)| branches_stay(&[name], repository));
        self.stays.iter().cloned().chain(branch).collect()
    }
}

/// What came of the folders of a conversation, one by one.
#[derive(Debug, Default, PartialEq)]
pub struct Given {
    pub gone: Vec<PathBuf>,
    pub cleaned: Cleaned,
    /// Of `cleaned.stay`, those the user was told of before: they are no failure.
    pub told: Vec<PathBuf>,
    /// The list of leftovers has not all of `cleaned.stay`: why.
    pub unlisted: Option<String>,
}

impl Given {
    /// These should have gone, or nobody was told of them. The conversation is not deleted then.
    pub fn failed(&self) -> Vec<&Kept> {
        self.cleaned.stay.iter().filter(|one| !self.told.contains(&one.path)).collect()
    }

    /// Why the conversation is not deleted, and what is gone all the same.
    pub fn refusal(&self) -> Option<String> {
        let failed = self.failed();
        if failed.is_empty() {
            return None;
        }
        let why: Vec<String> = failed.iter().map(|one| format!("{}（{}）", plain_name(&name_of(&one.path)), one.why)).collect();
        let gone = match self.gone.len() {
            0 => "别的文件夹也都没有删".to_string(),
            many => format!("另外 {many} 个文件夹已经删掉了，它们的分支留着"),
        };
        let rest = self.still_registered().into_iter().chain(self.not_listed()).map(|line| format!("。{line}")).collect::<String>();
        Some(format!("对话没有删：有成员的工作文件夹没能删掉：{}。{gone}{rest}", why.join("、")))
    }

    /// Of which one the registration did not go with the folder, a line each.
    pub fn still_registered(&self) -> Vec<String> {
        let line = |one: &Kept| format!("{}：文件夹删掉了；{}", plain_name(&name_of(&one.path)), one.why);
        self.cleaned.still_registered.iter().map(line).collect()
    }

    fn not_listed(&self) -> Option<String> {
        self.unlisted.as_ref().map(|why| format!("留下的这些没能都记进残留清单（{why}），请记下上面写的位置"))
    }

    /// What the user is told besides `still_there`: what else stays, and where it can be found again. With `list`, the
    /// file of the list of leftovers.
    pub fn stays(&self, list: &Path) -> Vec<String> {
        let mut said = self.still_registered();
        if self.cleaned != Cleaned::default() {
            said.push(self.not_listed().unwrap_or_else(|| where_to(list)));
        }
        said
    }
}

fn where_to(list: &Path) -> String {
    format!("留下的文件夹和登记都记在残留清单里：{}。文件夹可以自己打开来看", list.display())
}

fn branches_stay(names: &[&String], repository: &Path) -> String {
    let names: Vec<&str> = names.iter().map(|name| name.as_str()).collect();
    format!("分支 {} 留着（仓库：{}）", names.join("、"), repository.display())
}

/// What the user was told, as a digest; the window sends it back with the yes.
pub fn seen(left: &[Left]) -> String {
    let told = left.iter().filter(|l| l.asks()).map(|l| {
        let whole = if let Fate::Seen(seen) = &l.fate { Some(seen) } else { None };
        json!([l.path.to_string_lossy(), l.goes, l.unclear, l.staying(), whole])
    });
    util::hex(&Sha256::digest(Value::Array(told.collect()).to_string().as_bytes()))
}

/// What of the members is there when the conversation is gone, a line each.
pub fn still_there(left: &[Left]) -> Vec<String> {
    let mut said = Vec::new();
    let mut branches: Vec<(&PathBuf, Vec<&String>)> = Vec::new();
    for one in left {
        let whose = if matches!(one.fate, Fate::Seen(_)) { format!("{}：", one.name()) } else { String::new() };
        said.extend(one.stays.iter().map(|line| format!("{whose}{line}")));
        let Some((name, repository)) = &one.branch else { continue };
        match branches.iter_mut().find(|(of, _)| *of == repository) {
            Some((_, names)) if names.contains(&name) => {}
            Some((_, names)) => names.push(name),
            None => branches.push((repository, vec![name])),
        }
    }
    said.extend(branches.into_iter().map(|(repository, names)| branches_stay(&names, repository)));
    said
}

/// The branch the kernel made for the folder `path` of `repository`, if it is there; `Err` when git did not say.
async fn branch_of(path: &Path, repository: Option<&Path>) -> Result<Option<(String, PathBuf)>, String> {
    let Some(repository) = repository else { return Ok(None) };
    let branch = format!("agentoffice/{}", plain_name(&name_of(path)));
    let tip = Answers::never_reused().tip(repository, &format!("refs/heads/{branch}")).await;
    let there = tip.map_err(|why| format!("没能确认分支 {branch} 还在不在：{}", why.told()))?.is_some();
    Ok(there.then(|| (branch, repository.to_path_buf())))
}

/// The name that is in the list of the quarantine, also when a stop left the folder under another one.
fn plain(path: &Path) -> PathBuf {
    path.with_file_name(plain_name(&name_of(path)))
}

fn item(path: &Path) -> Item {
    Item { path: path.to_path_buf(), repository: owning_repository(path), registration: linked(path) }
}

impl Worktrees {
    /// What is in the folder of a conversation, entry by entry. Changes nothing.
    pub async fn left_by(&self, session_id: &str) -> Vec<Left> {
        self.left_by_within(session_id, PATIENCE).await
    }

    async fn left_by_within(&self, session_id: &str, patience: Duration) -> Vec<Left> {
        let (until, places) = (Instant::now() + patience, Arc::new(Semaphore::new(AT_ONCE)));
        let mut looking = JoinSet::new();
        let entries = match self.entries_of(session_id) {
            Ok(entries) => entries,
            Err(why) => return vec![Left::that_stays(self.base.join(session_id), Fate::Unseen(why), None)],
        };
        for path in entries {
            let quarantined = self.is_quarantined(&plain(&path)).await;
            let places = places.clone();
            looking.spawn(async move {
                if quarantined {
                    return Left::that_stays(path, Fate::Quarantined, None);
                }
                let work = async {
                    let _place = places.acquire_owned().await;
                    let item = item(&path);
                    let branch = branch_of(&path, item.repository.as_deref()).await;
                    let mut report = leftovers::look(&item).await;
                    let branch = branch.unwrap_or_else(|why| {
                        report.unclear.push(why);
                        None
                    });
                    Left::new(path.clone(), report, branch)
                };
                let looked = tokio::time::timeout_at(until, work).await;
                looked.unwrap_or_else(|_| Left::that_stays(path, Fate::Unseen(SLOW.into()), None))
            });
        }
        let mut all = looking.join_all().await;
        all.sort_by(|a, b| a.path.cmp(&b.path));
        all
    }

    /// What a stop left half deleted comes first: its folder cannot go before it. `Err` says why nobody can tell what
    /// there is: that is not nothing.
    fn entries_of(&self, session_id: &str) -> Result<Vec<PathBuf>, String> {
        if !valid_id(session_id) {
            return Ok(Vec::new());
        }
        let dir = self.base.join(session_id);
        match leftovers::whereabouts(&dir) {
            Whereabouts::Here => {}
            Whereabouts::Gone | Whereabouts::As(_) => return Ok(Vec::new()),
            Whereabouts::Unknown(why) => return Err(why),
        }
        // A link in its place is not looked behind.
        if !fs::symlink_metadata(&dir).is_ok_and(|m| m.is_dir()) {
            return Err("它是一个文件或联接，没有动它".into());
        }
        let all = fs::read_dir(&dir).and_then(|all| all.map(|entry| entry.map(|entry| entry.path())).collect::<Result<Vec<_>, _>>());
        let mut all = all.map_err(|e| format!("有的内容读不了：{e}"))?;
        all.sort_by_key(|path| !path.to_string_lossy().ends_with(GOING));
        Ok(all)
    }

    /// `cleanupSessionWorktrees`: the user wants the conversation deleted, with a yes for each folder of `told`. They go
    /// one by one. One without a yes stays, and so does what is not as it was seen, or in use. The answer says why; the
    /// log and the list do too.
    pub async fn give_up(&self, session_id: &str, told: &[(Left, Option<Confirmed>)]) -> Given {
        let mut given = Given::default();
        let dir = self.base.join(session_id);
        let entries = self.entries_of(session_id);
        if let Err(why) = &entries {
            // As it is: on Windows even a link in its place would go with `remove_dir`.
            if told.iter().any(|(left, yes)| left.path == dir && yes.is_none()) {
                given.told.push(dir.clone());
            }
            given.cleaned.stay.push(Kept { path: dir.clone(), why: why.clone() });
        }
        let looked_into = valid_id(session_id) && entries.is_ok();
        for path in entries.unwrap_or_default() {
            let known = told.iter().find(|(left, _)| left.path == path);
            let gone = match known {
                Some((_, Some(yes))) => self.give_up_one(&path, yes).await,
                Some((Left { fate: Fate::Unseen(why), .. }, _)) => Err(format!("里面没能看全（{why}）")),
                Some((Left { fate: Fate::Quarantined, .. }, _)) => Err("在隔离清单里".into()),
                Some(_) => Err("没有你对它的确认".into()),
                None => Err("确认删除以后才有的，没有给你看过".into()),
            };
            match gone {
                Ok(rest) => {
                    given.cleaned.still_registered.extend(rest.map(|why| Kept { path: path.clone(), why }));
                    given.gone.push(path);
                }
                Err(why) => {
                    if matches!(known, Some((Left { fate: Fate::Unseen(_) | Fate::Quarantined, .. }, None))) {
                        given.told.push(path.clone());
                    }
                    given.cleaned.stay.push(Kept { path, why });
                }
            }
        }
        if looked_into {
            // Only when it is empty.
            let _ = fs::remove_dir(&dir);
        }
        for Kept { path, why } in &given.cleaned.stay {
            logging::warn("WORKTREE", "删对话时，成员的工作树留着没删", json!({ "path": path.to_string_lossy(), "why": why }));
        }
        if let Err(why) = self.put_down_kept(session_id, &given.cleaned.stay) {
            logging::warn("WORKTREE", "留着没删的工作树没能记进残留清单", json!({ "why": why }));
            // From now on the list has less than there is, and must say so.
            self.list_of_leftovers().checked(Some(Err(format!("删对话时留下的没能记进来：{why}"))));
            given.unlisted = Some(why);
        }
        given
    }

    async fn give_up_one(&self, path: &Path, yes: &Confirmed) -> Result<Option<String>, String> {
        let item = item(path);
        let name = plain_name(&name_of(path)).to_string();
        let target = Target {
            path: path.to_path_buf(),
            workspace_path: item.repository.clone().unwrap_or_else(|| path.to_path_buf()),
            branch_name: item.repository.is_some().then(|| format!("agentoffice/{name}")),
            thread_id: None,
        };
        if path.is_dir() && (self.is_quarantined(&plain(path)).await || self.guard(&target, "清理").await) {
            return Err("在隔离清单里，或者有程序正在用它".into());
        }
        self.remove(&item, yes).await
    }

    /// What a deletion was tried of is on the list already, with what came of it. The rest would only be found by the
    /// next start.
    fn put_down_kept(&self, session_id: &str, kept: &[Kept]) -> Result<(), String> {
        if kept.is_empty() {
            return Ok(());
        }
        let whole = self.base.join(session_id);
        self.list_of_leftovers().change(|all| {
            for one in kept {
                let key = own_key(&one.path);
                let known = all.iter_mut().find(|known| own_key(&known.path) == key || own_key(known.place()) == key);
                if let Some(known) = known {
                    // It is there, and the conversation that a start may have found for it is what is being deleted.
                    if matches!(known.state, State::Gone | State::Used | State::Removed) {
                        (known.state, known.still_registered) = (State::Left, false);
                        known.note = Some(format!("删对话时它留着：{}", one.why));
                    }
                    continue;
                }
                all.push(Leftover {
                    path: one.path.clone(),
                    now_at: None,
                    session: Some(session_id.to_string()),
                    thread: Some(plain_name(&name_of(&one.path)).to_string()).filter(|_| one.path != whole),
                    repository: owning_repository(&one.path),
                    why: format!("删对话时它留着：{}", one.why),
                    found_at: util::now_ms(),
                    state: State::Left,
                    note: None,
                    confirmed_at: None,
                    run: None,
                    touched: false,
                    still_registered: false,
                    registration: linked(&one.path),
                });
            }
        })
    }

    /// What is there still of the members of a conversation that is deleted, a line each, for who did not get the answer
    /// to that; and, when that may not be all, why.
    pub fn left_of(&self, session_id: &str) -> (Vec<String>, Option<String>) {
        let list = self.list_of_leftovers();
        let (entries, unsure) = match list.read() {
            Listed::Done { entries, .. } => (entries, None),
            Listed::NotYet { entries } => (entries, Some("这次启动还没有查完".to_string())),
            Listed::NotUpdated { why, entries } => (entries, Some(why)),
        };
        let mut said = Vec::new();
        for one in entries.iter().filter(|one| one.session.as_deref() == Some(session_id)) {
            let whose = one.thread.as_deref().map(|name| format!("{name}：")).unwrap_or_default();
            let why = one.note.as_deref().unwrap_or(&one.why);
            if one.still_registered {
                said.push(format!("{whose}它在项目仓库里的登记还留着，或者可能还留着：{why}"));
            } else if !matches!(one.state, State::Gone | State::Used | State::Removed) {
                said.push(format!("{whose}成员的文件夹 {} 还在：{why}", one.place().display()));
            }
        }
        if !said.is_empty() {
            said.push(where_to(list.path()));
        }
        (said, unsure)
    }

    /// With one yes for whatever is there.
    #[cfg(test)]
    pub async fn cleanup_session(&self, session_id: &str, yes: &Confirmed) -> Cleaned {
        let whatever =
            |path: PathBuf| (Left::new(path, Report { seen: Some(String::new()), ..Report::default() }, None), Some(yes.clone()));
        let told: Vec<_> = self.entries_of(session_id).unwrap_or_default().into_iter().map(whatever).collect();
        self.give_up(session_id, &told).await.cleaned
    }
}

#[cfg(test)]
#[path = "worktree_deleting_tests.rs"]
mod tests;
