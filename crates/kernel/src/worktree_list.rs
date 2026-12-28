//! The list of members' folders that no conversation uses any more: `<data>/worktree-leftovers.json`. It is no table of
//! the database because it has to outlive that: a lost database is one reason why folders are left over.
//!
//! A folder is on it once, however often it is found. What was on it stays on it: a folder that is gone is marked as gone.
//! It is also where a deletion is put down before it begins ([`super::removing`]).
//!
//! Two kernels may have the same data folder. So whoever changes the list has the lock of `worktree-leftovers.lock` from
//! the reading to the writing; and whoever deletes has one of its own for as long, `worktree-leftovers.<run>.lock`, by
//! which others tell a deletion that is under way from one that stopped. The system gives both back when a program ends.

use std::fs::{File, OpenOptions, TryLockError};
use std::path::{Path, PathBuf};
use std::{fs, io};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::leftovers::{Whereabouts, is_there, whereabouts};
use crate::{fsutil, util};

pub const FILE: &str = "worktree-leftovers.json";
const VERSION: i64 = 1;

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
}

impl Leftover {
    /// Where the folder is now.
    pub fn place(&self) -> &Path {
        self.now_at.as_deref().unwrap_or(&self.path)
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
        super::leftovers::Item { path, repository: self.repository.clone() }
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

    fn load(&self) -> Result<Vec<Leftover>, Unread> {
        let text = match fs::read_to_string(&self.0) {
            Ok(text) => text,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) if e.kind() == io::ErrorKind::InvalidData => return Err(Unread::Broken(e.to_string())),
            Err(e) => return Err(Unread::Closed(e.to_string())),
        };
        let broken = |e: serde_json::Error| Unread::Broken(e.to_string());
        let mut all: Value = serde_json::from_str(&text).map_err(broken)?;
        if all["version"] != VERSION {
            return Err(Unread::Closed(format!("是别的版本写的（{}）", all["version"])));
        }
        serde_json::from_value(all["entries"].take()).map_err(broken)
    }

    #[cfg_attr(not(test), allow(dead_code))] // For the window that offers to delete leftovers (WP1-UI).
    pub fn read(&self) -> Result<Vec<Leftover>, String> {
        self.load().map_err(Unread::why)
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
        let file = open(&self.0.with_extension("lock"), true).and_then(|file| file.lock().map(|()| file));
        file.map(|file| Held { file, once: None }).map_err(|e| format!("锁不上：{e}"))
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

    /// Whether somebody is deleting `one` right now, in this program or another. What cannot be told is a yes.
    pub(super) fn under_way(&self, one: &Leftover) -> bool {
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
        let _turn = self.turn()?;
        let mut all = self.load().map_err(Unread::why)?;
        let before = all.clone();
        let answer = change(&mut all);
        if all != before {
            self.save(&all).map_err(|e| format!("写不进去：{e}"))?;
        }
        Ok(answer)
    }

    /// A file that is no list is put aside under another name, which is returned, so that there can be one again.
    pub(super) fn set_broken_aside(&self) -> Option<(PathBuf, String)> {
        let _turn = self.turn().ok()?;
        let Err(Unread::Broken(why)) = self.load() else { return None };
        let aside = self.0.with_extension(format!("broken-{}.json", util::now_ms()));
        fs::rename(&self.0, &aside).ok().map(|()| (aside, why))
    }
}

#[cfg(test)]
#[path = "worktree_list_tests.rs"]
mod tests;
