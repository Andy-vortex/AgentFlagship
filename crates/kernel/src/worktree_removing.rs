//! Deletes the folder of a member, or what a deletion that stopped left of it. This is the only way there is. It takes
//! the user's yes ([`Confirmed`]), which only a route can make, or, for the program's own clean-up, a look that found
//! nothing in it to lose ([`take_away`]). One folder at a time: whoever wants several gone asks for each, so that each is
//! put down, deleted and told by itself.
//!
//! What the user asked for is put down. That it begins is put down first, on the list of leftovers and on the disk (`worktree_list.rs`), and once more right
//! before the first of it goes; when that cannot be done, nothing is deleted. Then what came of it. A program that
//! stopped in the middle leaves `removing` there, and the next start tells the user whether anything was gone by then.
//! Nothing goes on by itself.
//!
//! The registration in the project's repository goes with the folder, with all that is in it, but only once the folder
//! is under none of its names any more. When it stays, that is told. A branch never goes.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde_json::json;

use super::disk::{self, literal};
use super::leftovers::{GOING, Item, Whereabouts, by_the_project, is_there, left_behind, name_of, now_at, own_key};
use super::leftovers::{plain_name, registered_as, same_place, whereabouts, without_place};
use super::list::{Leftover, List, State, UNSEEN};
use super::{Worktrees, is_inside};
use crate::logging;
use crate::routes::confirmed::{Confirmed, ConfirmedStrikeOut, To};
use crate::util::now_ms;
use crate::worktree;
use crate::worktree_quarantine::{Managed, Occupancy, QuarantineStatus, linked, occupancy};

/// How a deletion ended that did not succeed.
#[derive(Debug, PartialEq)]
enum Failed {
    /// All is as it was, under its own name or the one given.
    Untouched(String, Option<PathBuf>),
    /// There is no folder, and what the project has of it is as it was.
    NoFolder(String),
    /// Part of it is gone; the rest is there.
    Halfway(String, PathBuf),
}

/// On whose word something goes. Either way only what was seen goes: what is there is held against it at the last moment.
#[derive(Clone, Copy)]
enum Word<'a> {
    User(&'a Confirmed, &'a List),
    Look(&'a Nothing<'a>),
}

/// What a look ([`super::leftovers::Report`]) saw that found nothing in the folder to lose.
pub(super) struct Nothing<'a> {
    pub seen: &'a str,
    pub workspace: &'a Path,
    /// The branch of the member, which goes next, and the commit it was at.
    pub branch: Option<(&'a str, Option<&'a str>)>,
}

/// Why the program's own clean-up of a folder did not come to its end.
#[derive(Debug)]
pub(super) struct Stuck {
    pub why: String,
    /// Something of it may be gone.
    pub begun: bool,
    /// Where it is, or what is left of it.
    pub at: PathBuf,
}

/// Deletes the folder `item` and its registration, if all that is there is still what was seen and nobody is in it.
pub(super) async fn take_away(item: &Item, nothing: &Nothing<'_>) -> Result<Rest, Stuck> {
    delete_one(item, Word::Look(nothing), false).await.map_err(|failed| match failed {
        Failed::Untouched(why, at) => Stuck { why, begun: false, at: at.unwrap_or_else(|| item.path.clone()) },
        Failed::NoFolder(why) => Stuck { why, begun: true, at: item.path.clone() },
        Failed::Halfway(why, at) => Stuck { why: format!("没有删干净，剩下的在 {}：{why}", name_of(&at)), begun: true, at },
    })
}

impl Word<'_> {
    /// The last that happens before something of `dir` goes. `Err`: nothing may.
    async fn given(&self, dir: &Path) -> Result<(), String> {
        let nothing = match self {
            Word::User(_, list) => return touch(list, dir).await,
            Word::Look(nothing) => nothing,
        };
        let Some((branch, seen)) = nothing.branch else { return Ok(()) };
        match worktree::Answers::never_reused().tip(nothing.workspace, &format!("refs/heads/{branch}")).await {
            Ok(tip) if tip.as_deref() == seen => Ok(()),
            Ok(_) => Err(format!("看过以后它的分支 {branch} 又变了")),
            Err(silent) => Err(format!("没能再核对一遍它的分支 {branch}：{silent}")),
        }
    }
}

/// What is said besides that the folder is gone: that its registration is there still, or may be, and why.
pub type Rest = Option<String>;

fn untouched(why: String) -> Failed {
    Failed::Untouched(why, None)
}

impl Worktrees {
    /// Deletes `item`, if it is still what the user said yes to; `Err` says why it is there still, or what is left of
    /// it, which is in the log as well. Goes on to its end when nobody waits for it any more.
    pub async fn remove(&self, item: &Item, yes: &Confirmed) -> Result<Rest, String> {
        let (trees, item, yes) = (self.clone(), item.clone(), yes.clone());
        let shown = item.path.to_string_lossy().into_owned();
        let stays = move |why: &str| logging::warn("WORKTREE", "成员的工作目录没有删掉", json!({ "path": shown, "why": why }));
        let tell = stays.clone();
        let done = tokio::spawn(async move { trees.put_down_and_remove(item, yes).await.inspect_err(|why| tell(why)) }).await;
        done.unwrap_or_else(|e| {
            let why = format!("删除没有做完：{e}");
            stays(&why);
            Err(why)
        })
    }

    /// Takes the entry of `path` (its [`Leftover::path`]) off the list. No folder, registration or branch changes; so not
    /// while the folder is there, which the next start would put on the list again. A folder that is gone goes off the
    /// quarantine list too, for the same reason, but only when its project has no registration of it either: the folder
    /// may be on a drive that is not there, and a mount folder without its drive looks empty. `Ok(Some(…))` is what the
    /// user has to know about it.
    pub async fn strike_out(&self, path: &Path, yes: &ConfirmedStrikeOut) -> Result<Rest, String> {
        let (list, key) = (self.list_of_leftovers(), own_key(path));
        let at_it = list.clone();
        let struck = list.change_aside(move |all| -> Result<(Leftover, bool), String> {
            let at = all.iter().position(|one| own_key(&one.path) == key).ok_or("清单里没有这一条")?;
            if at_it.under_way(&all[at]) {
                return Err("正在删它，等删完再划".to_string());
            }
            let place = whereabouts(&all[at].path);
            let gone = place == Whereabouts::Gone;
            match place {
                Whereabouts::Unknown(why) => return Err(format!("现在看不到文件夹还在不在，没有划掉：{why}")),
                // It may have gone since the last start, or its registration.
                Whereabouts::Gone => all[at].still_registered = all[at].has_registration(at_it.data_dir()).unwrap_or(true),
                _ if all[at].state == State::Used => {}
                Whereabouts::Here => return Err("文件夹还在，没有划掉；不要它了可以删掉它".into()),
                Whereabouts::As(at) => return Err(format!("文件夹还在，现在叫 {}，没有划掉；不要它了可以删掉它", name_of(&at))),
            }
            Ok((all.remove(at), gone))
        });
        let (one, gone) = struck.await.and_then(|struck| struck)?;
        let mut kept = None;
        match self.quarantine_status(&one.path).await {
            QuarantineStatus::NotQuarantined => {}
            QuarantineStatus::Quarantined => {
                let off = match (gone, one.still_registered) {
                    (false, _) => Err("文件夹还在".into()),
                    (true, true) => Err("登记没了才会移出去，因为文件夹也可能只是所在的盘没有接上".into()),
                    (true, false) => self.quarantine_list().remove(&one.path).await,
                };
                kept = off.err().map(|why| format!("它还在隔离清单里，下次启动会再列出来：{why}"));
            }
            QuarantineStatus::Unreadable(why) => {
                kept = Some(format!("隔离清单现在读不了（{why}），没法确认它是不是还在里面；如果在，下次启动会再列出来"));
            }
        }
        let mut rest = Vec::new();
        if one.still_registered {
            let more = if kept.is_none() { "；划掉以后程序不再提醒" } else { "" };
            rest.push(format!("它在项目仓库里的登记还留着，或者可能还留着{more}"));
        }
        rest.extend(kept);
        let rest = Some(rest.join("；")).filter(|rest| !rest.is_empty());
        let fields = json!({ "path": path.to_string_lossy(), "confirmedAt": yes.at(), "rest": rest });
        logging::info("WORKTREE", "残留清单里划掉了一条，用户确认过", fields);
        Ok(rest)
    }

    /// How many folders below the folder of all work trees `path` is: 2 for a member's, 1 for a conversation's.
    fn below(&self, path: &Path) -> usize {
        let inside = path.strip_prefix(self.base()).ok().filter(|_| is_inside(path, self.base()));
        inside.map(|rest| rest.components().count()).unwrap_or_default()
    }

    /// Whether `path` is a candidate folder (`checkout`), or the name this module gave it while deleting
    /// (`checkout` + [`GOING`]). Keeps [`Worktrees::managed`] narrow elsewhere.
    fn is_candidate_path(&self, path: &Path) -> bool {
        if self.managed(path) == Some(Managed::Candidate) {
            return true;
        }
        let name = name_of(path);
        name.strip_suffix(GOING)
            .is_some_and(|plain| plain == "checkout" && self.managed(&path.with_file_name(plain)) == Some(Managed::Candidate))
    }

    /// Whether `remove` would refuse `path` up front before touching the list or disk, and the exact reason it gives.
    pub fn not_removable_here(&self, path: &Path) -> Option<&'static str> {
        let below = self.below(path);
        if !matches!(below, 1 | 2) && !self.is_candidate_path(path) {
            return Some("它不在程序放成员工作目录的地方，不能从这里删");
        }
        // What is there instead of the folder of a conversation, a file or a link, is an entry like others.
        if below == 1 && fs::symlink_metadata(literal(path)).is_ok_and(|meta| meta.is_dir()) {
            return Some("这是整个对话的目录，不能一次删掉；里面的要一个一个删");
        }
        None
    }

    async fn put_down_and_remove(&self, mut item: Item, yes: Confirmed) -> Result<Rest, String> {
        let below = self.below(&item.path);
        if let Some(why) = self.not_removable_here(&item.path) {
            return Err(why.into());
        }
        let (list, shown) = (self.list_of_leftovers(), item.path.to_string_lossy().into_owned());
        let unwritten = |why: String| format!("没有删：要先记下来才能删，但是清单 {} {why}", list.path().display());
        let (run, _held) = list.begin_run().map_err(|e| unwritten(e.to_string()))?;
        let (at_it, of, at) = (list.clone(), item.clone(), yes.at());
        let before = list.change_aside(move |all| begin(&at_it, all, &of, at, run)).await.map_err(unwritten)?;
        let Some((before, repository, registration)) = before else { return Err("已经在删它了".into()) };
        item.repository = item.repository.or(repository);
        item.registration = item.registration.or(registration);
        logging::info("WORKTREE", "正在删成员的工作目录，用户确认过", json!({ "path": shown, "confirmedAt": yes.at() }));

        let ended = delete_one(&item, Word::User(&yes, &list), below == 1).await;
        let ended_in_words = match &ended {
            Ok(None) => "删掉了".to_string(),
            Ok(Some(rest)) => format!("文件夹删掉了；{rest}"),
            Err(Failed::Untouched(why, _) | Failed::NoFolder(why)) => format!("没有删：{why}"),
            Err(Failed::Halfway(why, at)) => format!("没有删干净，剩下的在 {}：{why}", name_of(at)),
        };
        let note = match (&ended, whereabouts(&item.path)) {
            (Err(Failed::Untouched(..)), Whereabouts::Unknown(why)) => format!("{UNSEEN}{why}"),
            _ => ended_in_words.clone(),
        };
        let path = item.path.clone();
        let told = ended.as_ref().map(Clone::clone).map_err(|_| ended_in_words.clone());
        let all_gone = ended == Ok(None);
        let noted = list.change_aside(move |all| {
            // What else was under one of its names had the same registration.
            for one in all.iter_mut().filter(|one| all_gone && one.still_registered && same_place(&one.path, &path)) {
                (one.still_registered, one.registration) = (false, None);
                one.note = Some("文件夹不在了；它在项目仓库里的登记后来也拆掉了".into());
            }
            if let Some(one) = all.iter_mut().find(|one| is_it(one, &path)) {
                (one.run, one.note) = (None, Some(note));
                end(one, &path, before, ended);
            }
        });
        if let Err(why) = noted.await {
            logging::warn("WORKTREE", "删成员工作目录的结果没能记进清单", json!({ "path": shown, "why": why }));
        }
        let fields = json!({ "path": shown, "why": ended_in_words });
        match &told {
            Err(_) => return told,
            Ok(Some(_)) => logging::warn("WORKTREE", "成员的工作目录删掉了，它的登记可能还在", fields),
            _ => logging::info("WORKTREE", "成员的工作目录删掉了", fields),
        }
        let plain = item.path.with_file_name(plain_name(&name_of(&item.path)));
        // Another one may have its name by now, and that entry is for the name.
        if whereabouts(&plain) == Whereabouts::Gone
            && let Err(why) = self.quarantine_list().remove(&plain).await
        {
            logging::warn("WORKTREE", "工作目录删掉了，但没能移出隔离清单", json!({ "path": shown, "why": why }));
        }
        told
    }
}

/// Whether `one` stands for the folder that is at `path` now.
fn is_it(one: &Leftover, path: &Path) -> bool {
    own_key(&one.path) == own_key(path) || own_key(one.place()) == own_key(path)
}

/// What an entry was before, its project, and the registration its `.git` named.
type Begun = (State, Option<PathBuf>, Option<PathBuf>);

/// Puts down that `item` is being deleted, and says what it was before and whose it is; `None` when somebody is
/// deleting it already.
fn begin(list: &List, all: &mut Vec<Leftover>, item: &Item, confirmed_at: i64, run: String) -> Option<Begun> {
    let mut known = all.iter().position(|one| is_it(one, &item.path));
    let (mut path, mut now_at) = (item.path.clone(), None);
    if known.is_none() {
        // It came under this name after it was put on the list. When the plain name is there as well, they are two.
        let plain = item.path.with_file_name(plain_name(&name_of(&item.path)));
        if matches!(whereabouts(&plain), Whereabouts::As(at) if own_key(&at) == own_key(&item.path)) {
            known = all.iter().position(|one| own_key(&one.path) == own_key(&plain));
            (path, now_at) = (plain, Some(item.path.clone()));
        }
        if let Some(at) = known.filter(|at| !list.under_way(&all[*at])) {
            all[at].now_at = Some(item.path.clone());
        }
    }
    let at = known.unwrap_or_else(|| {
        let name = |path: Option<&Path>| path.map(name_of).filter(|name| !name.is_empty());
        all.push(Leftover {
            path,
            now_at,
            session: name(item.path.parent()),
            thread: name(Some(&item.path)).map(|name| plain_name(&name).to_string()),
            repository: item.repository.clone(),
            why: "用户要删".into(),
            found_at: now_ms(),
            state: State::Left,
            note: None,
            confirmed_at: None,
            run: None,
            touched: false,
            still_registered: false,
            registration: None,
        });
        all.len() - 1
    });
    let one = &mut all[at];
    if list.under_way(one) {
        return None;
    }
    // One that is there again after it was gone is just left over.
    let before = if one.touched { State::Half } else { State::Left };
    one.state = State::Removing;
    one.confirmed_at = Some(confirmed_at);
    one.note = Some("用户确认过，正在删".into());
    one.run = Some(run);
    one.registration = linked(&item.path).or(one.registration.take());
    Some((before, one.repository.clone(), one.registration.clone()))
}

/// Puts down how it ended for `one`, which was `before` and at `path`.
fn end(one: &mut Leftover, path: &Path, before: State, ended: Result<Rest, Failed>) {
    // Only an entry by the folder's own name can say that it is under another one.
    let moved =
        |one: &Leftover, at: PathBuf| Some(at).filter(|at| *at != one.path && plain_name(&name_of(&one.path)) == name_of(&one.path));
    match ended {
        Ok(rest) => {
            (one.state, one.now_at, one.touched, one.still_registered) = (State::Removed, None, false, rest.is_some());
            one.registration = one.registration.take().filter(|_| rest.is_some());
        }
        Err(Failed::NoFolder(_)) => (one.state, one.now_at, one.touched, one.still_registered) = (State::Gone, None, false, true),
        Err(Failed::Untouched(_, at)) => {
            (one.state, one.touched) = (before, before == State::Half);
            one.now_at = moved(one, at.unwrap_or_else(|| path.to_path_buf()));
        }
        Err(Failed::Halfway(_, at)) => (one.state, one.now_at) = (State::Half, moved(one, at)),
    }
}

/// Puts down that from now on something of it is gone. Without that on the disk nothing may go.
async fn touch(list: &List, dir: &Path) -> Result<(), String> {
    let dir = dir.to_path_buf();
    let put_down = list.change_aside(move |all| {
        let one = all.iter_mut().find(|one| one.state == State::Removing && is_it(one, &dir));
        one.map(|one| one.touched = true).ok_or("里没有它了".to_string())
    });
    put_down.await.and_then(|done| done).map_err(|why| format!("要先记下来才能动它，但是清单 {} {why}", list.path().display()))
}

/// `lone`: there may be anything but a folder.
async fn delete_one(item: &Item, word: Word<'_>, lone: bool) -> Result<Rest, Failed> {
    let dir = item.path.as_path();
    match fs::symlink_metadata(literal(dir)) {
        Ok(meta) if meta.is_dir() && lone => Err(untouched("它变成了整个对话的目录，里面的要一个一个删".into())),
        Ok(meta) if meta.is_dir() => delete_folder(item, word).await,
        Ok(meta) => {
            // A file, or a link: what it leads to is not touched. A link to a folder is one itself on Windows.
            as_seen(vec![disk::alone(dir).map_err(untouched)?], word).await.map_err(untouched)?;
            word.given(dir).await.map_err(untouched)?;
            let path = literal(dir);
            let gone = if meta.is_file() { fs::remove_file(&path) } else { fs::remove_file(&path).or_else(|_| fs::remove_dir(&path)) };
            gone.map_err(|e| untouched(format!("没能删掉：{e}")))?;
            // What a registration of this name has was not part of it.
            Ok(match by_the_project(item).await {
                Ok((_, all)) if !all.is_empty() => Some("它在项目仓库里的登记还留着，可以再看一遍、再删一次".into()),
                Err(why) if item.repository.is_some() => Some(format!("它在项目仓库里的登记可能还留着：{why}")),
                _ => None,
            })
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            match now_at(dir) {
                Whereabouts::Gone => {}
                Whereabouts::As(at) => {
                    return Err(Failed::Untouched(format!("文件夹还在，它现在叫 {}；要删就删那一个", name_of(&at)), Some(at)));
                }
                Whereabouts::Here => return Err(untouched("它又出现了，请重新看一遍再决定".into())),
                Whereabouts::Unknown(why) => return Err(untouched(why)),
            }
            let none = |why: String| Failed::NoFolder(format!("文件夹已经不在了；{why}"));
            let (common, all) = by_the_project(item).await.map_err(none)?;
            // Not found by the place, but it is there.
            if all.is_empty()
                && let Some(own) = &item.registration
                && let Some(why) = left_behind(own).map_err(none)?
            {
                return Err(none(why));
            }
            let mut seen = Vec::new();
            for own in &all {
                seen.push(without_place(disk::walked(own).await));
            }
            as_seen(seen, word).await.map_err(none)?;
            word.given(dir).await.map_err(none)?;
            unregister(&common, dir, word).await.map(|()| None).map_err(|err| none(err.into_words()))
        }
        Err(e) => Err(untouched(format!("有的内容读不了：{e}"))),
    }
}

async fn as_seen(now: Vec<disk::Walked>, word: Word<'_>) -> Result<(), String> {
    let seen = match word {
        Word::User(yes, _) => match yes.to() {
            To::Seen(seen) => seen,
            To::Whatever => return Ok(()),
        },
        Word::Look(nothing) => nothing.seen,
    };
    match disk::print(now).await {
        Some(now) if now == seen => Ok(()),
        Some(_) => Err("看过以后里面又变了，或者它变成了别的东西，请重新看一遍再决定".into()),
        None => Err("没能再核对一遍里面有没有变".into()),
    }
}

/// Gives a folder that was to go its name back; not over a folder that somebody made there meanwhile.
fn put_back(dir: &Path, going: &Path, why: String) -> Failed {
    let back = match is_there(dir) {
        _ if dir == going => Ok(()),
        Ok(false) => fs::rename(literal(going), literal(dir)).map_err(|e| e.to_string()),
        _ => Err("原来的名字又被用了".to_string()),
    };
    match back {
        Ok(()) => untouched(why),
        Err(e) => Failed::Untouched(format!("{why}；它现在叫 {}，没能改回原名：{e}", name_of(going)), Some(going.to_path_buf())),
    }
}

async fn delete_folder(item: &Item, word: Word<'_>) -> Result<Rest, Failed> {
    let dir = item.path.as_path();
    let registered = registered_as(item).await;
    // It gets another name for the last moment, because whoever still writes there does so by its name, and because
    // Windows refuses that while a program has something in it open: from here on only a program that had one of its
    // files open before (POSIX) could add something. So once more, but only quickly, and it is gone or has its name back.
    let name = name_of(dir);
    let going = if name.ends_with(GOING) { dir.to_path_buf() } else { dir.with_file_name(format!("{name}{GOING}")) };
    #[cfg(test)]
    meanwhile::happen_before(dir);
    if going != dir {
        if is_there(&going).map_err(untouched)? {
            return Err(untouched(format!("旁边还有一份没删完的 {name}{GOING}，要先处理那一份")));
        }
        fs::rename(literal(dir), literal(&going)).map_err(|e| untouched(format!("有程序正开着它里面的文件，或者没有权限：{e}")))?;
    }
    #[cfg(test)]
    meanwhile::happen(false, dir, &going);
    let files = disk::walked(&going).await;
    let still = match occupancy(&going).await {
        Occupancy::Idle => {
            let mut now = vec![files.clone()];
            for own in registered.iter().flat_map(|(_, all)| all) {
                now.push(without_place(disk::walked(own).await));
            }
            as_seen(now, word).await
        }
        _ => Err("有程序正在用它".into()),
    };
    if let Err(why) = still {
        return Err(put_back(dir, &going, why));
    }
    if let Err(why) = word.given(dir).await {
        return Err(put_back(dir, &going, why));
    }
    #[cfg(test)]
    meanwhile::happen(true, dir, &going);
    if let Err(e) = fs::remove_dir_all(literal(&going)) {
        let left = disk::walked(&going).await;
        let all_there = files.whole && left.whole && left.unclear == files.unclear && left.all == files.all;
        return Err(if all_there { put_back(dir, &going, format!("没能删掉：{e}")) } else { Failed::Halfway(e.to_string(), going) });
    }
    if let Some(scratch) = dir.parent().filter(|_| name == "checkout" || name.strip_suffix(GOING) == Some("checkout")) {
        // A candidate's own folder in the temp folder, if it is empty now.
        let _ = fs::remove_dir(scratch);
    }
    Ok(match registered {
        Ok((common, _)) => match unregister(&common, dir, word).await {
            Ok(()) => None,
            Err(Unregistered::Still(why)) => Some(format!("它在项目仓库里的登记还留着：{why}")),
            Err(Unregistered::Unsure(why)) => Some(format!("它在项目仓库里的登记没能确认拆掉，可能还留着：{why}")),
        },
        Err(why) => Some(format!("它在项目仓库里的登记可能还留着：{why}")),
    })
}

/// Why a registration did not go: either it is known to stay, or it could not be confirmed gone.
enum Unregistered {
    Still(String),
    Unsure(String),
}

impl Unregistered {
    fn into_words(self) -> String {
        match self {
            Unregistered::Still(why) | Unregistered::Unsure(why) => why,
        }
    }
}

/// Drops the registrations of a folder that is gone. Git deletes a folder that is there, and what is registered belongs
/// to it as long as it is under any of its names.
async fn unregister(common: &Path, dir: &Path, _word: Word<'_>) -> Result<(), Unregistered> {
    if !disk::is_git_folder(common) {
        // Git would go on to a repository above it, and a missing or swapped folder says nothing about registrations.
        return Err(Unregistered::Unsure(format!("{} 现在不是完整的 git 仓库", common.display())));
    }
    let all = disk::registrations(common, dir).map_err(Unregistered::Unsure)?;
    if all.is_empty() {
        return Ok(());
    }
    match whereabouts(&dir.with_file_name(plain_name(&name_of(dir)))) {
        Whereabouts::Gone => {}
        Whereabouts::Here => return Err(Unregistered::Still("同名的文件夹还在".into())),
        Whereabouts::As(at) => return Err(Unregistered::Still(format!("同名的文件夹还在，现在叫 {}", name_of(&at)))),
        Whereabouts::Unknown(why) => return Err(Unregistered::Unsure(why)),
    }
    let mut said = String::new();
    for own in &all {
        // By the name that git has.
        let Some(at) = disk::registered(own).map_err(Unregistered::Unsure)?.filter(|at| same_place(at, dir)) else { continue };
        let at = at.to_string_lossy();
        if is_there(&own.join("locked")).map_err(Unregistered::Unsure)? {
            let _ = worktree::git(common, &["worktree", "unlock", &at]).await;
        }
        let gone = worktree::git(common, &["worktree", "remove", &at]).await;
        if !gone.ok {
            said = gone.stderr.trim().to_string();
        }
    }
    // Git may have taken away only part of one, and then nothing says any more whose it was.
    if !disk::is_git_folder(common) {
        return Err(Unregistered::Unsure(format!("{} 现在不是完整的 git 仓库", common.display())));
    }
    for own in all.iter().chain(&disk::registrations(common, dir).map_err(Unregistered::Unsure)?) {
        if is_there(own).map_err(Unregistered::Unsure)? {
            return Err(Unregistered::Still(format!("git 没有答应，{} 还在：{said}", own.display())));
        }
    }
    Ok(())
}

/// What a test lets happen in the last moment: `set_before` while it has its own name, `set` before it is looked at once
/// more, `set_last` right before it goes.
#[cfg(test)]
pub(crate) mod meanwhile {
    use std::cell::RefCell;
    use std::path::Path;

    type Event = Box<dyn FnOnce(&Path, &Path)>;
    thread_local!(static EVENTS: RefCell<[Option<Event>; 3]> = const { RefCell::new([None, None, None]) });

    pub fn set(event: impl FnOnce(&Path, &Path) + 'static) {
        EVENTS.with_borrow_mut(|all| all[0] = Some(Box::new(event)));
    }

    pub fn set_last(event: impl FnOnce(&Path, &Path) + 'static) {
        EVENTS.with_borrow_mut(|all| all[1] = Some(Box::new(event)));
    }

    pub fn set_before(event: impl FnOnce(&Path) + 'static) {
        EVENTS.with_borrow_mut(|all| all[2] = Some(Box::new(move |dir, _| event(dir))));
    }

    pub fn happen_before(dir: &Path) {
        if let Some(event) = EVENTS.with_borrow_mut(|all| all[2].take()) {
            event(dir, dir);
        }
    }

    pub fn happen(last: bool, dir: &Path, going: &Path) {
        if let Some(event) = EVENTS.with_borrow_mut(|all| all[usize::from(last)].take()) {
            event(dir, going);
        }
    }
}

#[cfg(test)]
#[path = "worktree_removing_tests.rs"]
mod tests;
