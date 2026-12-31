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
//! When it cannot be told what folders there are, or one that should go cannot, the conversation stays. All of them are
//! asked for that before the first one goes, so that a refusal leaves everything as it was: no folder is gone, none is
//! quarantined for it, and the list says what it said before.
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

use super::disk;
use super::leftovers::{self, GOING, Item, Kept, Report, Whereabouts, name_of, own_key, plain_name, whereabouts};
use super::list::{Leftover, Listed, State};
use super::{Answers, Cleaned, Worktrees, valid_id};
use crate::logging;
use crate::routes::confirmed::Confirmed;
use crate::util;
use crate::worktree_quarantine::{Occupancy, linked, occupancy, owning_repository, path_key};

/// The user waits for the answer, and the window gives up after 2 min (`DELETE_REQUEST_TIMEOUT_MS`). A folder that takes
/// longer was not seen as a whole. Measured on Windows with all processors busy: 20 members took up to 14.3 s, 40 took
/// 27.6 s; hardly busy, 40 took 3.3 s.
/// The tests are about what is seen, not about how fast; for them it is only against hanging.
const PATIENCE: Duration = Duration::from_secs(if cfg!(test) { 600 } else { 30 });
const AT_ONCE: usize = 4;
const NEW: &str = "确认删除以后才有的，没有给你看过";
const SLOW: &str = "没能及时看完，东西太多或者电脑正忙";

/// Whether a folder can go with a yes.
#[derive(Debug, Clone, PartialEq)]
pub enum Fate {
    /// Its [`Report::seen`].
    Seen(String),
    /// It stays: why not all of it was seen.
    Unseen(String),
    /// It stays, and was not looked into: it is on the quarantine list, for this reason.
    Quarantined(String),
}

/// What is in one entry of a conversation's folder.
#[derive(Debug, Clone, PartialEq)]
pub struct Left {
    pub path: PathBuf,
    /// Gone for good with the folder, in words. Of one that stays because not all of it was seen: what was.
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
        let Report { lost, stays, unclear, seen, .. } = report;
        match seen {
            Some(seen) => Left { path, goes: lost, unclear, stays, branch, fate: Fate::Seen(seen) },
            None => Left { goes: lost, ..Left::that_stays(path, Fate::Unseen(unclear.join("；")), branch) },
        }
    }

    /// Nothing in it is lost, whatever it is.
    fn that_stays(path: PathBuf, fate: Fate, branch: Option<(String, PathBuf)>) -> Left {
        let why = match &fate {
            Fate::Seen(_) => String::new(),
            Fate::Unseen(why) => format!("里面没能看全（{why}）"),
            Fate::Quarantined(reason) => format!("它在隔离清单里（{reason}），没有去看里面"),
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
        !(self.goes.is_empty() && self.unclear.is_empty() && self.stays.is_empty())
    }

    /// Whether all of it was seen. What was not may have something nothing else has.
    pub fn whole(&self) -> bool {
        matches!(self.fate, Fate::Seen(_))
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
    /// The list of leftovers could not be read, or has not all there is, so what is registered still of folders that went
    /// before is not known: why.
    pub unread: Option<String>,
    /// None was touched, for nobody could tell what folders there are, or those that stay could not be put on the list of
    /// leftovers: that, in words for the user.
    pub blind: Option<String>,
    /// So many were not touched after one could not go.
    pub spared: usize,
    /// The branches of those that are gone.
    pub branches: Vec<String>,
}

impl Given {
    /// These should have gone, or nobody was told of them. The conversation is not deleted then.
    pub fn failed(&self) -> Vec<&Kept> {
        self.cleaned.stay.iter().filter(|one| !self.told.contains(&one.path)).collect()
    }

    /// Why the conversation is not deleted, and what is gone all the same.
    pub fn refusal(&self) -> Option<String> {
        if self.blind.is_some() {
            return self.blind.clone();
        }
        let failed = self.failed();
        if failed.is_empty() {
            return None;
        }
        let why: Vec<String> = failed.iter().map(|one| format!("{}（{}）", plain_name(&name_of(&one.path)), one.why)).collect();
        let gone = match self.gone.len() {
            0 => "别的文件夹也都没有删".to_string(),
            many => {
                let branches =
                    if self.branches.is_empty() { String::new() } else { format!("，分支 {} 留着", self.branches.join("、")) };
                let spared = if self.spared > 0 { format!("；还有 {} 个没有动", self.spared) } else { String::new() };
                format!("另外 {many} 个文件夹已经删掉了{branches}{spared}")
            }
        };
        let rest = self.still_registered().into_iter().map(|line| format!("。{line}")).collect::<String>();
        Some(format!("对话没有删：有成员的工作文件夹没能删掉：{}。{gone}{rest}", why.join("、")))
    }

    /// Of which one the registration did not go with the folder, a line each.
    pub fn still_registered(&self) -> Vec<String> {
        let line = |one: &Kept| format!("{}：文件夹不在了；{}", plain_name(&name_of(&one.path)), one.why);
        self.cleaned.still_registered.iter().map(line).collect()
    }

    /// What the user is told besides `still_there`: what else stays, and where it can be found again. With `list`, the
    /// file of the list of leftovers.
    pub fn stays(&self, list: &Path) -> Vec<String> {
        let mut said = self.still_registered();
        if self.cleaned != Cleaned::default() {
            said.push(where_to(list));
        }
        let unread = |why| format!("残留清单 {} 读不了或者不全（{why}），不知道以前删掉的文件夹在项目仓库里还有没有登记", list.display());
        said.extend(self.unread.as_ref().map(unread));
        said
    }
}

/// Why a conversation stays of which nobody can tell what its members left, and what to do about it.
pub fn cannot_tell(dir: &Path, why: &str) -> String {
    let dir = dir.display();
    format!(
        "对话没有删，什么都没有动：放成员文件夹的地方看不了，不知道里面有没有别处没有的成果。位置：{dir}。原因：{why}。先把盘接回来、把权限改回来，或者关掉占着它的程序；它要是换成了文件或联接，就把那个移走。然后再删一次，会从头看一遍"
    )
}

/// Why a conversation stays whose folders that stay could not be put on the list, and what to do about it.
fn cannot_list(stay: &[Kept], why: &str) -> String {
    let places: Vec<String> = stay.iter().map(|one| one.path.display().to_string()).collect();
    format!(
        "对话没有删，什么都没有动：要留下的文件夹没能记进残留清单（{why}），对话没了就没有地方说它们在哪里。位置：{}。可以稍后再删一次",
        places.join("、")
    )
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
        let whose = if one.whole() { format!("{}：", one.name()) } else { String::new() };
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
async fn branch_of(item: &Item) -> Result<Option<(String, PathBuf)>, String> {
    let Some(repository) = &item.repository else { return Ok(None) };
    let branch = format!("agentoffice/{}", plain_name(&name_of(&item.path)));
    let unsure = |why: String| format!("没能确认分支 {branch} 还在不在：{why}");
    // Git goes on to a repository above the project when the project's own is not there, or not as git wants it: that one
    // has no such branch.
    let shown = leftovers::common_with(item.registration.as_deref()).map_err(unsure)?;
    let common = leftovers::common_of(repository).await.map_err(unsure)?;
    if shown.is_none_or(|shown| !disk::same_folder(&shown, &common)) {
        return Err(unsure(format!("git 不认它的项目仓库，答的是另一个仓库（{}）", common.display())));
    }
    let tip = Answers::never_reused().tip(repository, &format!("refs/heads/{branch}")).await;
    let there = tip.map_err(|why| unsure(why.told()))?.is_some();
    Ok(there.then(|| (branch, repository.clone())))
}

/// The name that is in the list of the quarantine, also when a stop left the folder under another one.
fn plain(path: &Path) -> PathBuf {
    path.with_file_name(plain_name(&name_of(path)))
}

/// A file or a link is in no program's way. What cannot be looked at is not taken for either.
fn is_no_folder(meta: std::io::Result<fs::Metadata>) -> Result<bool, String> {
    match meta {
        Ok(meta) => Ok(!meta.is_dir()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(format!("有的内容读不了：{e}")),
    }
}

/// That nobody could tell is not that nobody uses it.
fn not_in_use(found: Occupancy) -> Result<(), String> {
    match found {
        Occupancy::Missing | Occupancy::Idle => Ok(()),
        Occupancy::InUse(_) => Err("有程序正在用它".into()),
        Occupancy::Unknown(why) => Err(format!("没能确认有没有程序在用它：{why}")),
    }
}

fn item(path: &Path) -> Item {
    Item { path: path.to_path_buf(), repository: owning_repository(path), registration: linked(path) }
}

impl Worktrees {
    /// What is in the folder of a conversation, entry by entry. Changes nothing. `Err`: nobody can tell what there is.
    pub async fn left_by(&self, session_id: &str) -> Result<Vec<Left>, String> {
        self.left_by_within(session_id, PATIENCE).await
    }

    async fn left_by_within(&self, session_id: &str, patience: Duration) -> Result<Vec<Left>, String> {
        let (until, places) = (Instant::now() + patience, Arc::new(Semaphore::new(AT_ONCE)));
        let mut looking = JoinSet::new();
        for path in self.entries_of(session_id)? {
            let quarantined = self.why_quarantined(&plain(&path)).await;
            let places = places.clone();
            looking.spawn(async move {
                match quarantined {
                    Ok(None) => {}
                    Ok(Some(reason)) => return Left::that_stays(path, Fate::Quarantined(reason), None),
                    Err(why) => return Left::that_stays(path, Fate::Unseen(why), None),
                }
                let work = async {
                    let _place = places.acquire_owned().await;
                    let item = item(&path);
                    let branch = branch_of(&item).await;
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
        Ok(all)
    }

    /// The reason that the quarantine list has for `path`. A list that cannot be read is not an empty one.
    async fn why_quarantined(&self, path: &Path) -> Result<Option<String>, String> {
        let (all, key) = (self.quarantine_list().list().await, path_key(path));
        if let Some(one) = all.iter().find(|one| path_key(Path::new(one.path())) == key) {
            return Ok(Some(one.reason().to_string()));
        }
        self.quarantine_list().problem().map_or(Ok(None), |why| Err(format!("隔离清单读不全，没法确认它能不能动：{why}")))
    }

    /// Why the folder must not go now, whatever the user said. Asks only: who is refused because of it is not worse off.
    async fn held(&self, path: &Path) -> Result<(), String> {
        if let Some(reason) = self.why_quarantined(&plain(path)).await? {
            return Err(format!("在隔离清单里（{reason}）"));
        }
        if is_no_folder(fs::symlink_metadata(path))? { Ok(()) } else { not_in_use(occupancy(path).await) }
    }

    /// What a stop left half deleted comes first: its folder cannot go before it. `Err` says why nobody can tell what
    /// there is: that is not nothing.
    fn entries_of(&self, session_id: &str) -> Result<Vec<PathBuf>, String> {
        if !valid_id(session_id) {
            return Ok(Vec::new());
        }
        let dir = self.base.join(session_id);
        match whereabouts(&dir) {
            Whereabouts::Here => {}
            Whereabouts::Gone => return Ok(Vec::new()),
            Whereabouts::As(at) => return Err(format!("它现在叫 {}，要先把名字改回 {session_id}", name_of(&at))),
            Whereabouts::Unknown(why) => return Err(why),
        }
        // A link in its place is not looked behind.
        if !fs::symlink_metadata(&dir).is_ok_and(|m| m.is_dir()) {
            return Err("它是一个文件或联接，没有动它".into());
        }
        let all = fs::read_dir(&dir).and_then(|all| all.map(|entry| entry.map(|entry| entry.path())).collect::<Result<Vec<_>, _>>());
        let mut all = all.map_err(|e| format!("有的内容读不了：{e}"))?;
        // The worst there can be: Windows lists by name and other systems do not, which no test here would show.
        #[cfg(test)]
        all.sort_by(|a, b| b.cmp(a));
        // The others in the order in which the user is told of them: not every file system has one of its own.
        all.sort_by_cached_key(|path| (!path.to_string_lossy().ends_with(GOING), path.clone()));
        Ok(all)
    }

    /// `cleanupSessionWorktrees`: the user wants the conversation deleted, with a yes for each folder of `told`. They go
    /// one by one, when none of them has to stay that the user was not told of. One that is not as it was seen in the last
    /// moment stays, and so do those after it. The answer and the log say why; the list has what stays of a conversation
    /// that goes.
    pub async fn give_up(&self, session_id: &str, told: &[(Left, Option<Confirmed>)]) -> Given {
        let mut given = Given::default();
        let dir = self.base.join(session_id);
        let entries = match self.entries_of(session_id) {
            Ok(entries) => entries,
            Err(why) => {
                logging::warn("WORKTREE", "对话没有删，成员的文件夹看不了", json!({ "path": dir.to_string_lossy(), "why": why }));
                return Given { blind: Some(cannot_tell(&dir, &why)), ..given };
            }
        };
        let mut going = Vec::new();
        for path in entries {
            let known = told.iter().find(|(left, _)| left.path == path);
            let stays = match known {
                Some((left, Some(yes))) => match self.held(&path).await {
                    Ok(()) => {
                        going.push((path, left, yes));
                        continue;
                    }
                    Err(why) => why,
                },
                Some((Left { fate: Fate::Unseen(why), .. }, _)) => format!("里面没能看全（{why}）"),
                Some((Left { fate: Fate::Quarantined(reason), .. }, _)) => format!("在隔离清单里（{reason}）"),
                Some(_) => "没有你对它的确认".into(),
                None => NEW.into(),
            };
            if known.is_some_and(|(left, yes)| yes.is_none() && !left.whole()) {
                given.told.push(path.clone());
            }
            given.cleaned.stay.push(Kept { path, why: stays });
        }
        if given.refusal().is_none() {
            // What a refusal has to leave as it was.
            let before = self.list_of_leftovers().entries().ok();
            // First: once the conversation is gone, only the list leads to what stays.
            // A list that lost what was on it is none to rely on.
            let lost = self.list_of_leftovers().lost().filter(|_| !given.cleaned.stay.is_empty());
            if let Err(why) = lost.map_or(Ok(()), Err).and_then(|()| self.put_down_kept(session_id, &given.cleaned.stay)) {
                given.blind = Some(cannot_list(&given.cleaned.stay, &why));
                going.clear();
            }
            let many = going.len();
            for (at, (path, left, yes)) in going.into_iter().enumerate() {
                match self.give_up_one(&path, yes).await {
                    Ok(rest) => {
                        given.cleaned.still_registered.extend(rest.map(|why| Kept { path: path.clone(), why }));
                        given.branches.extend(left.branch.as_ref().map(|(name, _)| name.clone()));
                        given.gone.push(path);
                    }
                    Err(why) => {
                        given.cleaned.stay.push(Kept { path, why });
                        given.spared = many - at - 1;
                        break;
                    }
                }
            }
            if given.refusal().is_none() {
                self.look_again(session_id, &mut given);
            }
            if let Some(before) = before.filter(|_| given.refusal().is_some()) {
                self.as_before(&given, before);
            }
        }
        for Kept { path, why } in &given.cleaned.stay {
            logging::warn("WORKTREE", "删对话时，成员的工作树留着没删", json!({ "path": path.to_string_lossy(), "why": why }));
        }
        if given.refusal().is_some() {
            return given;
        }
        // Only when it is empty.
        let _ = fs::remove_dir(&dir);
        self.registered_before(session_id, &mut given);
        given
    }

    /// The conversation goes next: what came into its folder meanwhile would be left without a word.
    fn look_again(&self, session_id: &str, given: &mut Given) {
        let entries = match self.entries_of(session_id) {
            Ok(entries) => entries,
            Err(why) => return given.cleaned.stay.push(Kept { path: self.base.join(session_id), why }),
        };
        for path in entries {
            if !given.cleaned.stay.iter().any(|one| one.path == path) {
                given.cleaned.stay.push(Kept { path, why: NEW.into() });
            }
        }
    }

    /// A folder that is all there still, under its own name, is on the list as it was `before`.
    fn as_before(&self, given: &Given, before: Vec<Leftover>) {
        let list = self.list_of_leftovers();
        let undone = list.change(|all| {
            for one in &given.cleaned.stay {
                let key = own_key(&one.path);
                let Some(at) = all.iter().position(|now| own_key(&now.path) == key) else { continue };
                if all[at].touched || all[at].now_at.is_some() || list.under_way(&all[at]) {
                    continue;
                }
                match before.iter().find(|then| own_key(&then.path) == key) {
                    Some(then) => all[at] = then.clone(),
                    None => drop(all.remove(at)),
                }
            }
        });
        if let Err(why) = undone {
            logging::warn("WORKTREE", "没删成的工作树还记在残留清单里", json!({ "why": why }));
        }
    }

    /// Folders of this conversation that were gone before, whoever deleted them, and that their project has registered
    /// still, or may have.
    fn registered_before(&self, session_id: &str, given: &mut Given) {
        let list = self.list_of_leftovers();
        given.unread = list.lost();
        let entries = match list.entries() {
            Ok(entries) => entries,
            Err(why) => return given.unread = Some(why),
        };
        let mut before = Vec::new();
        for one in entries {
            let known = given.gone.contains(&one.path) || given.cleaned.stay.iter().any(|kept| kept.path == one.path);
            // The list knows how it was at the last start.
            if one.session.as_deref() != Some(session_id) || known || whereabouts(&one.path) != Whereabouts::Gone {
                continue;
            }
            let why = match one.has_registration(list.data_dir()) {
                Ok(false) => continue,
                Ok(true) => "它在项目仓库里的登记还留着".to_string(),
                Err(why) => format!("它在项目仓库里的登记可能还留着（{why}）"),
            };
            before.push(Kept { path: one.path, why });
        }
        if before.is_empty() {
            return;
        }
        // For who asks later, and does not get this answer.
        let noted = list.change(|all| {
            for one in all.iter_mut() {
                if let Some(kept) = before.iter().find(|kept| kept.path == one.path) {
                    (one.state, one.still_registered) = (if one.state == State::Removed { one.state } else { State::Gone }, true);
                    one.note = Some(kept.why.clone());
                }
            }
        });
        given.unread = given.unread.take().or(noted.err());
        given.cleaned.still_registered.extend(before);
    }

    async fn give_up_one(&self, path: &Path, yes: &Confirmed) -> Result<Option<String>, String> {
        // It may be quarantined since; whether it is in use is asked again when it has its last name.
        if let Some(reason) = self.why_quarantined(&plain(path)).await? {
            return Err(format!("在隔离清单里（{reason}）"));
        }
        self.remove(&item(path), yes).await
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
                    thread: (one.path != whole).then(|| plain_name(&name_of(&one.path)).to_string()),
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

    /// With one yes for whatever is there, each by itself.
    #[cfg(test)]
    pub async fn cleanup_session(&self, session_id: &str, yes: &Confirmed) -> Cleaned {
        let (dir, mut cleaned) = (self.base.join(session_id), Cleaned::default());
        match self.entries_of(session_id) {
            Err(why) => cleaned.stay.push(Kept { path: dir, why }),
            Ok(entries) => {
                for path in entries {
                    match self.give_up_one(&path, yes).await {
                        Ok(rest) => cleaned.still_registered.extend(rest.map(|why| Kept { path, why })),
                        Err(why) => cleaned.stay.push(Kept { path, why }),
                    }
                }
                let _ = fs::remove_dir(&dir);
            }
        }
        let _ = self.put_down_kept(session_id, &cleaned.stay);
        cleaned
    }
}

#[cfg(test)]
#[path = "worktree_deleting_tests.rs"]
mod tests;
