//! The list of members' folders that no conversation uses any more: `<data>/worktree-leftovers.json`. It is no table of
//! the database because it has to outlive that: a lost database is one reason why folders are left over.
//!
//! A folder is on it once, however often it is found. What was on it stays on it: a folder that is gone is marked as gone.
//! It is also where a deletion is put down before it begins ([`super::removing`]).
//!
//! Two kernels may have the same data folder. So whoever changes the list has the lock of `worktree-leftovers.lock` from
//! the reading to the writing; and whoever deletes has one of its own for as long, `worktree-leftovers.<run>.lock`, by
//! which others tell a deletion that is under way from one that stopped. The system gives both back when a program ends.

use std::collections::BTreeMap;
use std::fs::{File, OpenOptions, TryLockError};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError, Weak, mpsc};
use std::time::Duration;
use std::{fs, io, thread};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::leftovers::{Whereabouts, has_registration, is_there, whereabouts};
use crate::server::Hub;
use crate::{fsutil, logging, util};

pub const FILE: &str = "worktree-leftovers.json";
const VERSION: i64 = 1;
/// After so long a wait for another program the log says what is waited for.
const PATIENCE: Duration = Duration::from_secs(10);
/// Why something is on the list that is no folder. It has no registration.
pub(super) const STRAY: &str = "不是程序放在这里的文件，没法确认是谁的、还要不要";
/// How a note begins that is true only for as long as the folder cannot be seen.
pub(super) const UNSEEN: &str = "现在看不到它：";
/// How the look of this start ended, by list: when it was done, or why the list is not up to date.
static CHECKED: Mutex<BTreeMap<PathBuf, Result<i64, String>>> = Mutex::new(BTreeMap::new());
/// Event hubs listening for changes to each list file, so any write or completed check broadcasts once through one gate.
static LISTENERS: Mutex<BTreeMap<PathBuf, Vec<Weak<Hub>>>> = Mutex::new(BTreeMap::new());

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum State {
    /// The folder is there and nobody uses it.
    Left,
    /// The folder is not there any more, and it was not this program that finished deleting it.
    Gone,
    /// Its conversation is there again.
    Used,
    /// The user said yes. [`Leftover::touched`] says whether anything of it is gone yet.
    Removing,
    /// Part of it was deleted, or may have been, and then that stopped. Nothing goes on with it by itself.
    Half,
    /// The folder is deleted; [`Leftover::still_registered`] says whether that was all.
    Removed,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Leftover {
    pub path: PathBuf,
    /// Where it is, if a stop in the middle of something left it under another name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub now_at: Option<PathBuf>,
    #[serde(default)]
    pub session: Option<String>,
    #[serde(default)]
    pub thread: Option<String>,
    #[serde(default)]
    pub repository: Option<PathBuf>,
    /// Why it is on the list.
    pub why: String,
    pub found_at: i64,
    pub state: State,
    /// What came of it since.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// When the user said yes to deleting it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confirmed_at: Option<i64>,
    /// The deletion that is at it, see [`List::under_way`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run: Option<String>,
    /// Something of it is gone, or may be: put down before the first of it goes.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub touched: bool,
    /// The folder is gone, and its registration in the project is there still, or may be; `note` says why.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub still_registered: bool,
    /// The registration its `.git` named when that was last seen.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub registration: Option<PathBuf>,
}

/// The list, and what it is worth. Only [`Listed::Done`] can say that nothing is left over: whoever wants the entries has
/// to say what becomes of the other two.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "checked", rename_all = "kebab-case")]
pub enum Listed {
    /// This start has not looked everywhere yet; the entries are those of before.
    NotYet { entries: Vec<Leftover> },
    /// There may be more than these, or they may have changed.
    NotUpdated { why: String, entries: Vec<Leftover> },
    /// All was looked at, and put down, at this time.
    Done { at: i64, entries: Vec<Leftover> },
}

impl Listed {
    /// Whether it was sure at that look that nothing is left over: no folder, and no registration of one.
    #[cfg_attr(not(test), allow(dead_code))] // For the window that offers to delete leftovers (WP1-UI).
    pub fn nothing(&self) -> bool {
        matches!(self, Listed::Done { entries, .. } if !entries.iter().any(Leftover::still_over))
    }
}

impl Leftover {
    /// Whether this entry still counts as a leftover: a folder may remain, or its registration in the project may.
    pub fn still_over(&self) -> bool {
        self.still_registered || !matches!(self.state, State::Gone | State::Used | State::Removed)
    }

    /// Where the folder is now.
    pub fn place(&self) -> &Path {
        self.now_at.as_deref().unwrap_or(&self.path)
    }

    /// When the folder is gone: whether the project has a registration of it still, or `Err` when that cannot be told.
    /// After a deletion that saw to it there is none.
    pub(super) fn has_registration(&self, data_dir: &Path) -> Result<bool, String> {
        if self.why == STRAY || self.state == State::Removed && !self.still_registered {
            return Ok(false);
        }
        has_registration(&self.path, self.repository.as_deref(), self.registration.as_deref(), data_dir)
    }

    /// For [`super::leftovers::look`] and [`super::Worktrees::remove`]. The list knows since the last start only where it
    /// is, so this asks the disk.
    #[cfg_attr(not(test), allow(dead_code))] // For the window that offers to delete leftovers (WP1-UI).
    pub fn item(&self) -> super::leftovers::Item {
        let path = match is_there(self.place()) {
            Ok(false) => match whereabouts(&self.path) {
                Whereabouts::As(at) => at,
                Whereabouts::Here => self.path.clone(),
                Whereabouts::Gone | Whereabouts::Unknown(_) => self.place().to_path_buf(),
            },
            _ => self.place().to_path_buf(),
        };
        super::leftovers::Item { path, repository: self.repository.clone(), registration: self.registration.clone() }
    }
}

/// A lock on a file, given back when dropped.
#[derive(Debug)]
pub(super) struct Held {
    file: File,
    /// The file to remove with it.
    once: Option<PathBuf>,
}

impl Drop for Held {
    fn drop(&mut self) {
        if let Some(path) = &self.once {
            let _ = fs::remove_file(path);
        }
        // Closing the file alone may give it back later (Windows), or not while a child that is just starting still has a
        // copy of it (Unix).
        let _ = self.file.unlock();
    }
}

fn open(path: &Path, create: bool) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.read(true).write(true).create(create);
    fsutil::owner_only_create(&mut options);
    options.open(path)
}

#[derive(Debug, Clone)]
pub struct List(PathBuf);

/// Why the list could not be read.
enum Unread {
    /// It is no list: nothing reads it later either.
    Broken(String),
    Closed(String),
}

impl Unread {
    fn why(self) -> String {
        match self {
            Unread::Broken(why) | Unread::Closed(why) => why,
        }
    }
}

impl List {
    pub fn of(data_dir: &Path) -> List {
        List(data_dir.join(FILE))
    }

    pub fn path(&self) -> &Path {
        &self.0
    }

    pub(super) fn data_dir(&self) -> &Path {
        self.0.parent().unwrap_or(Path::new("."))
    }

    /// `None`: there is none yet.
    fn load(&self) -> Result<Option<Vec<Leftover>>, Unread> {
        let text = match fs::read_to_string(&self.0) {
            Ok(text) => text,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) if e.kind() == io::ErrorKind::InvalidData => return Err(Unread::Broken(e.to_string())),
            Err(e) => return Err(Unread::Closed(e.to_string())),
        };
        let broken = |e: serde_json::Error| Unread::Broken(e.to_string());
        let mut all: Value = serde_json::from_str(&text).map_err(broken)?;
        if all["version"] != VERSION {
            return Err(Unread::Closed(format!("是别的版本写的（{}）", all["version"])));
        }
        serde_json::from_value(all["entries"].take()).map(Some).map_err(broken)
    }

    /// Waits for nobody.
    #[cfg_attr(not(test), allow(dead_code))] // For the window that offers to delete leftovers (WP1-UI).
    pub fn read(&self) -> Listed {
        // This first: what is read after it is not older.
        let checked = CHECKED.lock().unwrap_or_else(PoisonError::into_inner).get(&self.0).cloned();
        match (checked, self.load()) {
            (_, Err(why)) => Listed::NotUpdated { why: format!("清单读不了：{}", why.why()), entries: Vec::new() },
            (None, Ok(entries)) => Listed::NotYet { entries: entries.unwrap_or_default() },
            (Some(Err(why)), Ok(entries)) => Listed::NotUpdated { why, entries: entries.unwrap_or_default() },
            (Some(Ok(_)), Ok(None)) => {
                Listed::NotUpdated { why: "清单文件不见了，下次启动会重新列".into(), entries: Vec::new() }
            }
            (Some(Ok(at)), Ok(Some(entries))) => Listed::Done { at, entries },
        }
    }

    /// Registers `hub` to receive `WORKTREE_LEFTOVERS_UPDATED` whenever this list is written or its start check finishes.
    pub(crate) fn bind_hub(&self, hub: &Arc<Hub>) {
        let mut map = LISTENERS.lock().unwrap_or_else(PoisonError::into_inner);
        let entry = map.entry(self.0.clone()).or_default();
        entry.retain(|weak| weak.strong_count() > 0);
        let weak = Arc::downgrade(hub);
        if !entry.iter().any(|existing| Weak::ptr_eq(existing, &weak)) {
            entry.push(weak);
        }
    }

    fn notify_updated(&self) {
        let hubs: Vec<Arc<Hub>> = {
            let mut map = LISTENERS.lock().unwrap_or_else(PoisonError::into_inner);
            let Some(list) = map.get_mut(&self.0) else { return };
            let mut live = Vec::with_capacity(list.len());
            list.retain(|weak| match weak.upgrade() {
                Some(hub) => {
                    live.push(hub);
                    true
                }
                None => false,
            });
            if list.is_empty() {
                map.remove(&self.0);
            }
            live
        };
        if hubs.is_empty() {
            return;
        }
        let event = json!({ "type": "WORKTREE_LEFTOVERS_UPDATED" });
        for hub in hubs {
            hub.broadcast(&event);
        }
    }

    /// Puts down for [`List::read`] how the look of this start ended; `None` when it begins.
    pub(super) fn checked(&self, how: Option<Result<i64, String>>) {
        let finished = how.is_some();
        {
            let mut all = CHECKED.lock().unwrap_or_else(PoisonError::into_inner);
            match how {
                Some(how) => all.insert(self.0.clone(), how),
                None => all.remove(&self.0),
            };
        }
        if finished {
            self.notify_updated();
        }
    }

    /// What is on it, whether or not this start has looked already. `Err`: it cannot be read, which is not empty.
    pub fn entries(&self) -> Result<Vec<Leftover>, String> {
        self.load().map(Option::unwrap_or_default).map_err(Unread::why)
    }

    /// On the disk, not only on its way there, when this comes back with `Ok`.
    fn save(&self, all: &[Leftover]) -> io::Result<()> {
        // One at a time, so one name does: what a stop left there goes with the next.
        let next = self.0.with_extension("tmp");
        let _ = fs::remove_file(&next);
        let text = serde_json::to_vec_pretty(&json!({ "version": VERSION, "entries": all }))?;
        let done = fsutil::write_new_private_file(&next, &text).and_then(|()| fs::rename(&next, &self.0));
        if done.is_err() {
            let _ = fs::remove_file(&next);
        }
        done
    }

    /// Whoever has it is the only one, in any program, that changes the list. Held for as long as one reading and one
    /// writing takes.
    fn turn(&self) -> Result<Held, String> {
        self.turn_or_tell(PATIENCE, |lock| {
            let line = "另一个程序一直占着残留清单的锁，还在等；它放开之前，清单不更新，也不删成员的工作目录";
            logging::warn("WORKTREE", line, json!({ "path": lock.to_string_lossy() }));
        })
    }

    /// `tell` is called once, on another thread, when it takes longer than `patience`.
    fn turn_or_tell(&self, patience: Duration, tell: impl FnOnce(&Path) + Send + 'static) -> Result<Held, String> {
        let (path, unlocked) = (self.0.with_extension("lock"), |e: io::Error| format!("锁不上：{e}"));
        let file = open(&path, true).map_err(unlocked)?;
        match file.try_lock() {
            Ok(()) => {}
            Err(TryLockError::Error(e)) => return Err(unlocked(e)),
            Err(TryLockError::WouldBlock) => {
                let (_until_locked, waits) = mpsc::channel::<()>();
                thread::spawn(move || {
                    if waits.recv_timeout(patience) == Err(mpsc::RecvTimeoutError::Timeout) {
                        tell(&path);
                    }
                });
                file.lock().map_err(unlocked)?;
            }
        }
        Ok(Held { file, once: None })
    }

    fn of_run(&self, run: &str) -> PathBuf {
        self.0.with_extension(format!("{run}.lock"))
    }

    /// Something to put into [`Leftover::run`], and what to keep for as long as the deletion takes.
    pub(super) fn begin_run(&self) -> io::Result<(String, Held)> {
        let run = util::uuid_prefix(18);
        let path = self.of_run(&run);
        let file = open(&path, true)?;
        file.try_lock()?;
        Ok((run, Held { file, once: Some(path) }))
    }

    /// Whether somebody is deleting `one` right now, in this program or another; that its state is [`State::Removing`] does
    /// not say so, for that program may have ended. What cannot be told is a yes.
    pub fn under_way(&self, one: &Leftover) -> bool {
        let run = one.run.as_deref().filter(|run| one.state == State::Removing && super::valid_id(run));
        let Some(path) = run.map(|run| self.of_run(run)) else { return false };
        match open(&path, false) {
            Err(e) => e.kind() != io::ErrorKind::NotFound,
            Ok(file) => match file.try_lock() {
                // That one ended without a word, and nobody else needs its file.
                Ok(()) => {
                    drop(Held { file, once: Some(path) });
                    false
                }
                Err(TryLockError::WouldBlock | TryLockError::Error(_)) => true,
            },
        }
    }

    /// [`List::change`] off the runtime threads: another program may have its turn.
    pub(super) async fn change_aside<T: Send + 'static>(
        &self,
        change: impl FnOnce(&mut Vec<Leftover>) -> T + Send + 'static,
    ) -> Result<T, String> {
        let list = self.clone();
        tokio::task::spawn_blocking(move || list.change(change)).await.unwrap_or_else(|e| Err(e.to_string()))
    }

    /// Lets `change` edit the list and writes it when something is different. One at a time, over all programs.
    pub(super) fn change<T>(&self, change: impl FnOnce(&mut Vec<Leftover>) -> T) -> Result<T, String> {
        let (answer, wrote) = {
            let _turn = self.turn()?;
            let before = self.load().map_err(Unread::why)?;
            let mut all = before.clone().unwrap_or_default();
            let answer = change(&mut all);
            // An empty one is written too: that there is none does not say that nothing was found.
            let changed = before.as_ref() != Some(&all);
            if changed {
                self.save(&all).map_err(|e| format!("写不进去：{e}"))?;
            }
            (answer, changed)
        };
        if wrote {
            self.notify_updated();
        }
        Ok(answer)
    }

    /// The lists that were put aside. What was on them, like a registration that is there still, may be on no other.
    pub fn aside(&self) -> io::Result<Vec<PathBuf>> {
        let begin = format!("{}.broken-", self.0.file_stem().unwrap_or_default().to_string_lossy());
        let mut found = Vec::new();
        for entry in fs::read_dir(self.0.parent().unwrap_or(Path::new(".")))? {
            let entry = entry?;
            if entry.file_name().to_string_lossy().starts_with(&begin) {
                found.push(entry.path());
            }
        }
        found.sort();
        Ok(found)
    }

    /// Why the list has not all there is although it can be read and written: one was put aside.
    pub(super) fn lost(&self) -> Option<String> {
        match self.aside() {
            Ok(all) if all.is_empty() => None,
            Ok(all) => Some(format!(
                "以前的清单坏了，记在上面的（像还留着的登记）没有都列进来；看过以后把它删掉或移走：{}",
                all.iter().map(|at| at.to_string_lossy()).collect::<Vec<_>>().join("、")
            )),
            // Without its folder there is none.
            Err(e) if e.kind() == io::ErrorKind::NotFound => None,
            Err(e) => Some(format!("看不了以前有没有坏掉的清单：{e}")),
        }
    }

    /// A file that is no list is put aside under another name, which is returned, so that there can be one again.
    pub(super) fn set_broken_aside(&self) -> Option<(PathBuf, String)> {
        let moved = {
            let _turn = self.turn().ok()?;
            let Err(Unread::Broken(why)) = self.load() else { return None };
            let aside = self.0.with_extension(format!("broken-{}.json", util::now_ms()));
            fs::rename(&self.0, &aside).ok().map(|()| (aside, why))
        };
        if moved.is_some() {
            self.notify_updated();
        }
        moved
    }
}

#[cfg(test)]
#[path = "worktree_list_tests.rs"]
mod tests;
