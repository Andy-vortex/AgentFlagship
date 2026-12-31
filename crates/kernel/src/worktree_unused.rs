//! What a start does about folders of members that no conversation uses any more: it puts them on a list
//! (`worktree_list.rs`), and that is all. It deletes nothing, takes no registration or branch away, renames nothing and
//! asks git nothing. What is in them is looked at when the user wants to know (`worktree_leftovers.rs`), and they go when
//! the user says so (`worktree_removing.rs`).
//!
//! It goes by names: those of the folders, the sessions of the database and the quarantine list. A test reads this file
//! and refuses calls that could change more than the list.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use rusqlite::Connection;
use serde_json::{Value, json};
use tokio::task::JoinHandle;

use super::Worktrees;
use super::leftovers::{Beside, Kept, Whereabouts, being_probed, beside, name_of, own_key, plain_name, whereabouts};
use super::list::{Leftover, List, STRAY, State, UNSEEN};
use crate::logging;
use crate::server::Shared;
use crate::util::now_ms;
use crate::worktree_quarantine::{Managed, bind_database, linked, owning_repository};

/// A folder nobody uses, or something else where only such folders should be.
#[derive(Debug, Clone)]
pub(super) struct Found {
    pub path: PathBuf,
    pub now_at: Option<PathBuf>,
    pub repository: Option<PathBuf>,
    pub why: String,
}

/// What [`Worktrees::unused`] saw.
#[derive(Debug, Default)]
pub(super) struct Scan {
    pub found: Vec<Found>,
    /// What could not be looked into, or asked: there may be more than `found`.
    pub unread: Vec<String>,
}

/// How many are on the list now, by [`State`].
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Counted {
    pub left: usize,
    pub half: usize,
    pub gone: usize,
}

fn entries(dir: &Path) -> io::Result<Vec<fs::DirEntry>> {
    let mut all = fs::read_dir(dir)?.collect::<io::Result<Vec<_>>>()?;
    all.sort_by_key(|entry| entry.file_name());
    Ok(all)
}

fn is_folder(entry: &fs::DirEntry) -> bool {
    entry.file_type().is_ok_and(|kind| kind.is_dir())
}

impl Worktrees {
    /// The list of this data folder.
    pub fn list_of_leftovers(&self) -> List {
        List::of(self.base().parent().unwrap_or(self.base()))
    }

    /// The folders nobody uses. `sessions` are the conversations there are, `None` when they could not be read: whose a
    /// folder is cannot be told then. `quarantined` are the entries of that list, with the reason and the project.
    pub(super) fn unused(&self, sessions: Option<&HashSet<String>>, quarantined: Vec<Found>) -> Scan {
        let mut scan = Scan { found: quarantined, ..Scan::default() };
        let mut taken: HashSet<Vec<String>> = HashSet::new();
        for found in &mut scan.found {
            if let Whereabouts::As(at) = whereabouts(&found.path) {
                found.now_at = Some(at);
            }
            taken.insert(own_key(found.now_at.as_deref().unwrap_or(&found.path)));
        }
        let all = match entries(self.base()) {
            Ok(all) => all,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                if let Whereabouts::Unknown(why) = whereabouts(&self.base().join("any")) {
                    scan.unread.push(format!("{}：{why}", self.base().display()));
                }
                return scan;
            }
            Err(e) => {
                scan.unread.push(format!("{}：{e}", self.base().display()));
                return scan;
            }
        };
        let (mut strangers, mut known_one) = (Vec::new(), false);
        for session in all {
            let (path, id) = (session.path(), session.file_name().to_string_lossy().into_owned());
            if !is_folder(&session) {
                scan.found.push(Found { path, now_at: None, repository: None, why: STRAY.into() });
                continue;
            }
            let threads = match entries(&path) {
                Ok(threads) => threads,
                Err(e) => {
                    scan.unread.push(format!("{}：{e}", path.display()));
                    continue;
                }
            };
            let known = sessions.map(|ids| ids.contains(&id));
            known_one |= known == Some(true) && threads.iter().any(is_folder);
            for thread in threads {
                let (path, name) = (thread.path(), thread.file_name().to_string_lossy().into_owned());
                let half = plain_name(&name) != name;
                if (known != Some(false) && !half) || being_probed(&name) || taken.contains(&own_key(&path)) {
                    continue;
                }
                let repository = owning_repository(&path);
                let mut one = Found { path: path.clone(), now_at: None, repository, why: String::new() };
                if half {
                    one.why = format!("上次清理或检查停在半路，它本来叫 {}", plain_name(&name));
                    let plain = path.with_file_name(plain_name(&name));
                    #[cfg(test)]
                    super::removing::meanwhile::happen(false, &plain, &path);
                    let at = whereabouts(&plain);
                    #[cfg(test)]
                    super::removing::meanwhile::happen(true, &plain, &path);
                    let now = match &at {
                        Whereabouts::Here => beside(&plain, &path),
                        Whereabouts::As(other) => beside(other, &path),
                        Whereabouts::Gone => beside(&path, &path),
                        Whereabouts::Unknown(why) => Err(why.clone()),
                    };
                    match (now, at) {
                        (Ok(Beside::Two), _) => {}
                        (Ok(Beside::One), _) => one = Found { path: plain, now_at: Some(path), ..one },
                        // Another kernel is at it: it is gone since its name was read, or has another name again. One
                        // that has its own back in a conversation that is there is in use.
                        (Ok(Beside::Gone), Whereabouts::Gone) => continue,
                        (Ok(Beside::Gone), Whereabouts::As(other)) if other != path => {
                            one = Found { path: plain, now_at: Some(other), ..one };
                        }
                        (Ok(Beside::Gone), _) if known != Some(false) => continue,
                        (Ok(Beside::Gone), _) => one = Found { path: plain, ..one },
                        (Err(why), _) => {
                            scan.unread.push(format!("{}：{why}", path.display()));
                            one = Found { path: plain, ..one };
                        }
                    }
                } else if !is_folder(&thread) {
                    one.why = STRAY.into();
                } else {
                    one.why = "数据库里没有它的对话".into();
                    strangers.push(scan.found.len());
                }
                scan.found.push(one);
            }
        }
        if !known_one {
            for at in strangers {
                scan.found[at].why += "；磁盘上的成员工作目录它一个都不认识，数据库可能丢了或换过";
            }
        }
        scan
    }
}

/// What a note says of the registration comes after this.
const OF_IT: &str = "；它在项目仓库里的登记";

/// Where `one` is now, in the words of the list. Returns whether that could be seen.
fn settle(one: &mut Leftover, data_dir: &Path) -> bool {
    let place = whereabouts(&one.path);
    let seen = !matches!(place, Whereabouts::Unknown(_));
    let stopped = one.state == State::Removing;
    one.now_at = match &place {
        Whereabouts::As(at) => Some(at.clone()),
        _ => None,
    };
    one.run = None;
    one.registration = linked(one.place()).or(one.registration.take());
    // What it was before a deletion that stopped, or is after it.
    let left = if one.touched { State::Half } else { State::Left };
    match place {
        Whereabouts::Gone if stopped && one.touched => {
            one.state = State::Gone;
            one.note = Some("删的时候程序停了；文件夹已经不在了".into());
        }
        Whereabouts::Gone if stopped => {
            one.state = State::Gone;
            one.note = Some("用户确认过要删，还没动它程序就停了；现在文件夹已经不在了，不是程序删的".into());
        }
        Whereabouts::Gone if matches!(one.state, State::Left | State::Half | State::Used) => {
            one.state = State::Gone;
            one.note = Some("文件夹已经不在了，不是程序删完的".into());
        }
        Whereabouts::Gone => {}
        // What was gone when it could be seen needs no new word.
        Whereabouts::Unknown(_) if matches!(one.state, State::Gone | State::Removed) => {}
        Whereabouts::Unknown(why) => {
            one.state = if stopped { left } else { one.state };
            one.note = Some(format!("{UNSEEN}{why}"));
        }
        Whereabouts::Here | Whereabouts::As(_) if stopped && !one.touched => {
            one.state = left;
            let name = name_of(one.place());
            one.note = Some(format!("用户确认过要删，还没动它程序就停了；东西都在 {name}，不会自动接着删"));
        }
        Whereabouts::Here | Whereabouts::As(_) if stopped => {
            one.state = left;
            one.note = Some(format!("上次删到一半停了，剩下的在 {}；不会自动接着删", name_of(one.place())));
        }
        Whereabouts::Here | Whereabouts::As(_) => {
            if matches!(one.state, State::Gone | State::Removed) {
                (one.state, one.note, one.still_registered) = (left, None, false);
            } else if one.note.as_ref().is_some_and(|note| note.starts_with(UNSEEN)) {
                let half = || format!("上次没有删干净，剩下的在 {}", name_of(one.place()));
                one.note = (one.state == State::Half).then(half);
            }
        }
    }
    if seen && matches!(one.state, State::Gone | State::Removed) {
        registered(one, data_dir);
    }
    seen
}

/// Whether the registration of `one`, whose folder is gone, is there still.
fn registered(one: &mut Leftover, data_dir: &Path) {
    let (still, gone) = (one.has_registration(data_dir), one.state == State::Gone);
    let before = one.note.take().unwrap_or_default();
    let said = before.split(OF_IT).next().unwrap_or_default().to_string();
    let said = match &still {
        Ok(false) if gone => said,
        Ok(false) if one.still_registered => format!("{said}{OF_IT}后来也没了"),
        Ok(true) if gone => format!("{said}{OF_IT}还留着"),
        Err(why) if gone => format!("{said}{OF_IT}可能还留着（{why}）"),
        // The deletion told more of it.
        _ => before,
    };
    one.note = Some(said).filter(|said| !said.is_empty());
    one.still_registered = still.unwrap_or(true);
    if !one.still_registered {
        one.registration = None;
    }
}

/// Puts `found` on the list and says of what is there already how it is now.
pub(super) fn enter(all: &mut Vec<Leftover>, found: Vec<Found>, sessions: Option<&HashSet<String>>, worktrees: &Worktrees) -> Counted {
    // Those that somebody deletes right now, this program or another with the same data folder, are not touched.
    let list = worktrees.list_of_leftovers();
    let busy: Vec<bool> = all.iter().map(|one| list.under_way(one)).collect();
    let busy = |at: usize| busy.get(at) == Some(&true);
    let mut by_key: HashMap<Vec<String>, usize> = all.iter().enumerate().map(|(at, one)| (own_key(&one.path), at)).collect();
    let mut again = HashSet::new();
    for one in found {
        let key = own_key(&one.path);
        let at = *by_key.entry(key).or_insert_with(|| {
            // `<worktrees>/<session>/<thread>`; a candidate has neither.
            let inside: Vec<String> = one
                .path
                .strip_prefix(worktrees.base())
                .map(|p| p.iter().map(|n| n.to_string_lossy().into_owned()).collect())
                .unwrap_or_default();
            let (session, thread) = if inside.len() == 2 { (Some(&inside[0]), Some(&inside[1])) } else { (None, None) };
            all.push(Leftover {
                path: one.path.clone(),
                now_at: None,
                session: session.cloned(),
                thread: thread.map(|name| plain_name(name).to_string()),
                repository: None,
                why: String::new(),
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
        again.insert(at);
        let entry = &mut all[at];
        if busy(at) {
            continue;
        }
        // The same folder; this is the name by which it is looked for.
        entry.path = one.path;
        entry.why = one.why;
        entry.repository = one.repository.or(entry.repository.take());
        if entry.state == State::Used {
            entry.state = State::Left;
        }
    }
    let mut counted = Counted::default();
    for (at, one) in all.iter_mut().enumerate() {
        if !busy(at) {
            let seen = settle(one, list.data_dir());
            let known = sessions.zip(one.session.as_ref()).is_some_and(|(ids, id)| ids.contains(id));
            if seen && !again.contains(&at) && known && one.state == State::Left {
                one.state = State::Used;
            }
        }
        match one.state {
            State::Left => counted.left += 1,
            State::Half => counted.half += 1,
            State::Gone => counted.gone += 1,
            State::Used | State::Removing | State::Removed => {}
        }
    }
    counted
}

/// The conversations `ids` of the database, and those whose folder came after `before`, the names there were when the
/// database was asked: they have just begun, and it is not asked twice.
fn in_use(ids: Vec<String>, before: &HashSet<String>, now: HashSet<String>) -> HashSet<String> {
    ids.into_iter().chain(now.into_iter().filter(|name| !before.contains(name))).collect()
}

/// Called once by `main` after the app state exists. The quarantine list is pointed at the database first; the rest
/// happens in the background and holds up nobody. `elsewhere` finds folders outside of the worktrees folder.
pub fn list_on_start(state: &Shared, worktrees: Worktrees, elsewhere: JoinHandle<Result<Vec<Kept>, String>>) -> JoinHandle<()> {
    bind_database(state);
    let list = worktrees.list_of_leftovers();
    list.bind_hub(&state.hub);
    list.checked(None);
    let state = Arc::downgrade(state);
    tokio::spawn(async move {
        let ending = || state.upgrade().is_none_or(|s| s.orchestrator.shutting_down());
        if ending() {
            return;
        }
        let quarantined = worktrees.quarantined_folders().await;
        let unread = worktrees.quarantine_list().problem();
        let before = worktrees.session_names();
        let sessions = match state.upgrade() {
            Some(state) if !ending() => state.db.call(|conn| session_ids(conn)).await,
            _ => return,
        };
        if let Err(error) = &sessions {
            logging::warn("WORKTREE", "读不到对话列表，没法认出不再使用的成员工作目录", json!({ "error": error.message }));
        }
        let sessions: Option<HashSet<String>> = sessions.ok().map(|ids| in_use(ids, &before, worktrees.session_names()));
        let elsewhere = elsewhere.await.unwrap_or_else(|e| Err(e.to_string()));
        let (trees, ids) = (worktrees.clone(), sessions.clone());
        let looked = tokio::task::spawn_blocking(move || trees.unused(ids.as_ref(), quarantined)).await;
        let mut scan = looked.unwrap_or_else(|e| Scan { unread: vec![format!("没有查完：{e}")], ..Scan::default() });
        scan.unread.extend(unread.map(|why| format!("隔离清单：{why}")));
        if sessions.is_none() {
            scan.unread.push("读不到对话列表".into());
        }
        match elsewhere {
            Ok(all) => scan.found.extend(all.into_iter().map(|k| Found { path: k.path, now_at: None, repository: None, why: k.why })),
            Err(why) => scan.unread.push(format!("候选目录：{why}")),
        }
        let found = scan.found.clone();
        let done = tokio::task::spawn_blocking(move || put_down(&worktrees, scan, sessions.as_ref()));
        let lines = done.await.unwrap_or_else(|e| {
            list.checked(Some(Err(format!("没有查完：{e}"))));
            one_by_one(&found)
        });
        for (warns, said, fields) in lines {
            if warns { logging::warn("WORKTREE", &said, fields) } else { logging::info("WORKTREE", &said, fields) }
        }
    })
}

/// A line for the log: whether it warns, what it says, and its fields.
type Line = (bool, String, Value);

/// When the list has not all there is, or could not be written: then only the log can say which they are, so none is left out.
fn one_by_one(found: &[Found]) -> Vec<Line> {
    let line = |one: &Found| {
        let fields = json!({ "path": one.now_at.as_ref().unwrap_or(&one.path).to_string_lossy(), "why": one.why });
        (true, "残留清单这次不全，这个文件夹留着没动".to_string(), fields)
    };
    found.iter().map(line).collect()
}

fn put_down(worktrees: &Worktrees, scan: Scan, sessions: Option<&HashSet<String>>) -> Vec<Line> {
    let (list, many, mut said) = (worktrees.list_of_leftovers(), scan.found.len(), Vec::new());
    let place = list.path().to_string_lossy().into_owned();
    if let Some((aside, why)) = list.set_broken_aside() {
        let fields = json!({ "path": aside.to_string_lossy(), "why": why });
        said.push((true, "成员工作目录的残留清单坏了，另起一份，原来的留着".into(), fields));
    }
    let lost = list.lost();
    if !scan.unread.is_empty() {
        said.push((true, "有的成员工作目录看不进去，没有列进清单".into(), json!({ "why": &scan.unread })));
    }
    let each = one_by_one(&scan.found);
    let whole = scan.unread.is_empty() && lost.is_none();
    let entered = list.change(|all| enter(all, scan.found, sessions, worktrees));
    list.checked(Some(match &entered {
        Err(why) => Err(why.clone()),
        Ok(_) if !scan.unread.is_empty() => Err(format!("有的没能查看：{}", scan.unread.join("；"))),
        Ok(_) => lost.map_or(Ok(now_ms()), Err),
    }));
    if entered.is_err() || !whole {
        said.extend(each);
    }
    match entered {
        // What is gone is only on the list.
        Ok(now) if now.left + now.half == 0 => {}
        Ok(now) => {
            let half = if now.half > 0 { format!("（其中 {} 个上次删到一半）", now.half) } else { String::new() };
            let many = now.left + now.half;
            let fields = json!({ "list": place, "left": now.left, "half": now.half, "gone": now.gone });
            said.push((false, format!("发现 {many} 个不再使用的成员工作目录{half}，没有动它们，清单在 {place}"), fields));
        }
        Err(why) => {
            let line = format!("发现 {many} 个不再使用的成员工作目录，没有动它们，但是清单 {place} 没能更新");
            said.push((true, line, json!({ "list": place, "why": why })));
        }
    }
    said
}

impl Worktrees {
    fn session_names(&self) -> HashSet<String> {
        entries(self.base()).unwrap_or_default().iter().map(|entry| entry.file_name().to_string_lossy().into_owned()).collect()
    }

    /// The folders of the quarantine list. No run uses one again; an entry that names a folder the program does not make
    /// is passed over.
    pub(super) async fn quarantined_folders(&self) -> Vec<Found> {
        let all = self.quarantine_list().list().await;
        let found = |entry: &crate::worktree_quarantine::Entry| {
            Some(Found {
                path: self.as_it_is_looked_for(Path::new(entry.path()))?,
                now_at: None,
                repository: Some(entry.workspace_path().into()),
                why: format!("在隔离清单里：{}", entry.reason()),
            })
        };
        all.iter().filter_map(found).collect()
    }

    /// The quarantine list has the place that links led to when the folder was put on it. Of that place nobody can tell
    /// later whether the folder is gone or a drive is not there; of the path through the links one can.
    fn as_it_is_looked_for(&self, resolved: &Path) -> Option<PathBuf> {
        let root = match self.managed(resolved)? {
            Managed::Worktree => self.base().to_path_buf(),
            Managed::Candidate => std::env::temp_dir(),
        };
        Some(root.join(resolved.parent()?.file_name()?).join(resolved.file_name()?))
    }
}

/// Every one of them, or an error: a row that cannot be read is not left out.
fn session_ids(conn: &Connection) -> crate::error::ApiResult<Vec<String>> {
    let mut all = conn.prepare("SELECT id FROM sessions")?;
    let ids = all.query_map([], |row| row.get(0))?;
    Ok(ids.collect::<Result<_, _>>()?)
}

#[cfg(test)]
#[path = "worktree_unused_tests.rs"]
mod tests;
