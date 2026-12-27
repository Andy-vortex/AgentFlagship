//! Deletes the folder of a member, or what a deletion that stopped left of it. This is the only way there is, and it
//! takes the user's yes ([`Confirmed`]), which only a route can make.
//!
//! That it begins is put down first, on the list of leftovers and on the disk (`worktree_list.rs`); when that cannot be
//! done, nothing is deleted. Then what came of it. A program that stopped in the middle leaves `removing` there, which
//! the next start turns into `half` and tells the user; nothing goes on by itself.
//!
//! The registration in the project's repository goes with the folder, with all that is in it. A branch never does.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde_json::json;

use super::disk::{self, literal};
use super::leftovers::{GOING, Item, common_of, is_there, name_of, plain_name, registration, same_place, without_place};
use super::list::{Leftover, State, this_run};
use super::{Worktrees, git, is_inside};
use crate::logging;
use crate::routes::confirmed::Confirmed;
use crate::util::now_ms;
use crate::worktree_quarantine::{Managed, Occupancy, occupancy, path_key};

/// How a deletion ended that did not succeed.
#[derive(Debug, PartialEq)]
enum Failed {
    /// All is as it was, under its own name or the one given.
    Untouched(String, Option<PathBuf>),
    /// Part of it is gone; the rest is there.
    Halfway(String, PathBuf),
}

/// What is said besides that it is gone.
type Rest = Option<String>;

impl Worktrees {
    /// Deletes `item`, if it is still what the user said yes to; `Err` says why it is there still, or what is left of
    /// it. Goes on to its end when nobody waits for it any more.
    pub async fn remove(&self, item: &Item, yes: &Confirmed) -> Result<(), String> {
        let (trees, item, yes) = (self.clone(), item.clone(), yes.clone());
        let done = tokio::spawn(async move { trees.put_down_and_remove(&item, &yes).await }).await;
        done.unwrap_or_else(|e| Err(format!("删除没有做完：{e}")))
    }

    fn may_be_deleted(&self, path: &Path) -> bool {
        let below = path.strip_prefix(self.base()).map(|rest| rest.components().count()).unwrap_or_default();
        (is_inside(path, self.base()) && below <= 2) || self.managed(path) == Some(Managed::Candidate)
    }

    async fn put_down_and_remove(&self, item: &Item, yes: &Confirmed) -> Result<(), String> {
        if !self.may_be_deleted(&item.path) {
            return Err("它不在程序放成员工作目录的地方，不能从这里删".into());
        }
        let (list, shown) = (self.list_of_leftovers(), item.path.to_string_lossy().into_owned());
        let before = list.change(|all| begin(all, item, yes));
        let before = before.map_err(|why| format!("没有删：要先记下来才能删，但是清单 {} {why}", list.path().display()))?;
        let Some(before) = before else { return Err("已经在删它了".into()) };
        logging::info("WORKTREE", "正在删成员的工作目录，用户确认过", json!({ "path": shown, "confirmedAt": yes.at() }));

        let ended = delete(item, yes).await;
        let ended_in_words = match &ended {
            Ok(None) => "删掉了".to_string(),
            Ok(Some(rest)) => format!("删掉了；{rest}"),
            Err(Failed::Untouched(why, _)) => format!("没有删：{why}"),
            Err(Failed::Halfway(why, at)) => format!("没有删干净，剩下的在 {}：{why}", name_of(at)),
        };
        let note = ended_in_words.clone();
        let noted = list.change(|all| {
            let Some(one) = all.iter_mut().find(|one| is_it(one, &item.path)) else { return };
            (one.run, one.note) = (None, Some(note));
            match &ended {
                Ok(_) => (one.state, one.now_at) = (State::Removed, None),
                Err(Failed::Untouched(_, at)) => {
                    one.state = before;
                    one.now_at = at.clone().filter(|at| *at != one.path);
                }
                Err(Failed::Halfway(_, at)) => (one.state, one.now_at) = (State::Half, Some(at.clone()).filter(|at| *at != one.path)),
            }
        });
        if let Err(why) = noted {
            logging::warn("WORKTREE", "删成员工作目录的结果没能记进清单", json!({ "path": shown, "why": why }));
        }
        let fields = json!({ "path": shown, "why": ended_in_words });
        if ended.is_err() {
            logging::warn("WORKTREE", "成员的工作目录没有删掉", fields);
            return Err(ended_in_words);
        }
        logging::info("WORKTREE", "成员的工作目录删掉了", fields);
        let plain = item.path.with_file_name(plain_name(&name_of(&item.path)));
        if let Err(why) = self.quarantine_list().remove(&plain).await {
            logging::warn("WORKTREE", "工作目录删掉了，但没能移出隔离清单", json!({ "path": shown, "why": why }));
        }
        Ok(())
    }
}

/// Whether `one` stands for the folder that is at `path` now.
fn is_it(one: &Leftover, path: &Path) -> bool {
    path_key(&one.path) == path_key(path) || path_key(one.place()) == path_key(path)
}

/// Puts down that `item` is being deleted, and says what it was before; `None` when it is being deleted already.
fn begin(all: &mut Vec<Leftover>, item: &Item, yes: &Confirmed) -> Option<State> {
    let run = this_run().to_string();
    let known = all.iter().position(|one| is_it(one, &item.path));
    let at = known.unwrap_or_else(|| {
        let name = |path: Option<&Path>| path.map(name_of).filter(|name| !name.is_empty());
        all.push(Leftover {
            path: item.path.clone(),
            now_at: None,
            session: name(item.path.parent()),
            thread: name(Some(&item.path)).map(|name| plain_name(&name).to_string()),
            repository: item.repository.clone(),
            why: "用户要删".into(),
            found_at: now_ms(),
            state: State::Left,
            note: None,
            confirmed_at: None,
            run: None,
        });
        all.len() - 1
    });
    let one = &mut all[at];
    if one.state == State::Removing && one.run.as_ref() == Some(&run) {
        return None;
    }
    // One that is there again after it was gone is just left over.
    let before = if matches!(one.state, State::Removing | State::Half) { State::Half } else { State::Left };
    one.state = State::Removing;
    one.confirmed_at = Some(yes.at());
    one.note = Some("用户确认过，正在删".into());
    one.run = Some(run);
    Some(before)
}

async fn delete(item: &Item, yes: &Confirmed) -> Result<Rest, Failed> {
    let dir = item.path.as_path();
    let untouched = |why: String| Failed::Untouched(why, None);
    match fs::symlink_metadata(literal(dir)) {
        Ok(meta) if meta.is_dir() => delete_folder(dir, yes).await,
        Ok(meta) => {
            // A file, or a link: what it leads to is not touched. A link to a folder is one itself on Windows.
            if yes.seen().is_some() {
                return Err(untouched("看过以后它变成了别的东西".into()));
            }
            let path = literal(dir);
            let gone = if meta.is_file() { fs::remove_file(&path) } else { fs::remove_file(&path).or_else(|_| fs::remove_dir(&path)) };
            gone.map(|()| None).map_err(|e| untouched(format!("没能删掉：{e}")))
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            let Some(repository) = item.repository.as_deref().filter(|place| place.is_dir()) else {
                return Err(untouched("文件夹已经不在了，它的项目也够不着，没有什么能删".into()));
            };
            let common = common_of(repository).await.map_err(untouched)?;
            let mut seen = Vec::new();
            for own in disk::registrations(&common, dir).map_err(untouched)? {
                seen.push(without_place(disk::walked(&own).await));
            }
            as_seen(seen, yes).await.map_err(untouched)?;
            unregister(&common, dir, yes).await.map(|()| None).map_err(untouched)
        }
        Err(e) => Err(untouched(format!("有的内容读不了：{e}"))),
    }
}

async fn as_seen(now: Vec<disk::Walked>, yes: &Confirmed) -> Result<(), String> {
    let Some(seen) = yes.seen() else { return Ok(()) };
    match disk::print(now).await {
        Some(now) if now == seen => Ok(()),
        Some(_) => Err("看过以后里面又变了，请重新看一遍再决定".into()),
        None => Err("没能再核对一遍里面有没有变".into()),
    }
}

async fn delete_folder(dir: &Path, yes: &Confirmed) -> Result<Rest, Failed> {
    let untouched = |why: String| Failed::Untouched(why, None);
    let registered = if is_there(&dir.join(".git")).map_err(untouched)? { registration(dir).await.ok() } else { None };
    // It gets another name for the last moment, because whoever still writes there does so by its name, and because
    // Windows refuses that while a program has something in it open: from here on only a program that had one of its
    // files open before (POSIX) could add something. So once more, but only quickly, and it is gone or has its name back.
    let name = name_of(dir);
    let going = if name.ends_with(GOING) { dir.to_path_buf() } else { dir.with_file_name(format!("{name}{GOING}")) };
    if going != dir {
        if is_there(&going).map_err(untouched)? {
            return Err(untouched(format!("旁边还有一份没删完的 {name}{GOING}，要先处理那一份")));
        }
        fs::rename(literal(dir), literal(&going)).map_err(|e| untouched(format!("有程序正开着它里面的文件，或者没有权限：{e}")))?;
    }
    #[cfg(test)]
    meanwhile::happen(dir, &going);
    let still = match occupancy(&going).await {
        Occupancy::Idle => {
            let mut now = vec![disk::walked(&going).await];
            if let Some((own, _)) = &registered {
                now.push(without_place(disk::walked(own).await));
            }
            as_seen(now, yes).await
        }
        _ => Err("有程序正在用它".into()),
    };
    if let Err(why) = still {
        // Not over a folder that somebody made there meanwhile.
        let back = match is_there(dir) {
            _ if dir == going => Ok(()),
            Ok(false) => fs::rename(literal(&going), literal(dir)).map_err(|e| e.to_string()),
            _ => Err("原来的名字又被用了".to_string()),
        };
        return Err(match back {
            Ok(()) => untouched(why),
            Err(e) => Failed::Untouched(format!("{why}；它现在叫 {name}{GOING}，没能改回原名：{e}"), Some(going)),
        });
    }
    fs::remove_dir_all(literal(&going)).map_err(|e| Failed::Halfway(e.to_string(), going.clone()))?;
    if let Some(scratch) = dir.parent().filter(|_| name == "checkout") {
        // A candidate's own folder in the temp folder, if it is empty now.
        let _ = fs::remove_dir(scratch);
    }
    let Some((_, common)) = registered else { return Ok(None) };
    let left = unregister(&common, dir, yes).await;
    Ok(left.err().map(|why| format!("它在项目仓库里的登记还留着：{why}")))
}

/// Drops the registrations of a folder that is gone. Git deletes a folder that is there, so there must be none, under
/// neither name.
async fn unregister(common: &Path, dir: &Path, _yes: &Confirmed) -> Result<(), String> {
    let plain = dir.with_file_name(plain_name(&name_of(dir)));
    let going = dir.with_file_name(format!("{}{GOING}", name_of(&plain)));
    if is_there(&plain)? || is_there(&going)? {
        return Err("同名的文件夹还在".into());
    }
    let mut said = String::new();
    for own in disk::registrations(common, dir)? {
        // By the name that git has.
        let Some(at) = disk::registered(&own)?.filter(|at| same_place(at, dir)) else { continue };
        let at = at.to_string_lossy();
        if is_there(&own.join("locked"))? {
            git(common, &["worktree", "unlock", &at]).await;
        }
        let gone = git(common, &["worktree", "remove", &at]).await;
        if !gone.ok {
            said = gone.stderr.trim().to_string();
        }
    }
    if disk::registrations(common, dir)?.is_empty() { Ok(()) } else { Err(format!("git 没有答应：{said}")) }
}

/// What a test lets happen in the last moment.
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

#[cfg(test)]
#[path = "worktree_removing_tests.rs"]
mod tests;
