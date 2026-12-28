//! The list of members' folders that no conversation uses any more: `<data>/worktree-leftovers.json`. It is no table of
//! the database because it has to outlive that: a lost database is one reason why folders are left over.
//!
//! A folder is on it once, however often it is found. What was on it stays on it: a folder that is gone is marked as gone.
//! It is also where a deletion is put down before it begins ([`super::removing`]).

use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock, PoisonError};
use std::{fs, io};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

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
    /// The user said yes, and it is being deleted.
    Removing,
    /// That stopped before it was over. Nothing goes on with it by itself.
    Half,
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
    /// The run of the program that is deleting it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run: Option<String>,
}

impl Leftover {
    /// Where the folder is now.
    pub fn place(&self) -> &Path {
        self.now_at.as_deref().unwrap_or(&self.path)
    }

    /// For [`super::leftovers::look`] and [`super::Worktrees::remove`].
    #[cfg_attr(not(test), allow(dead_code))] // For the window that offers to delete leftovers (WP1-UI).
    pub fn item(&self) -> super::leftovers::Item {
        super::leftovers::Item { path: self.place().to_path_buf(), repository: self.repository.clone() }
    }
}

/// This run of the program.
pub(super) fn this_run() -> &'static str {
    static RUN: OnceLock<String> = OnceLock::new();
    RUN.get_or_init(|| util::uuid_prefix(18))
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
        let next = self.0.with_extension(format!("{}.tmp", util::uuid_prefix(8)));
        let text = serde_json::to_vec_pretty(&json!({ "version": VERSION, "entries": all }))?;
        let done = fsutil::write_new_private_file(&next, &text).and_then(|()| fs::rename(&next, &self.0));
        if done.is_err() {
            let _ = fs::remove_file(&next);
        }
        done
    }

    /// Lets `change` edit the list and writes it when something is different. One at a time.
    pub(super) fn change<T>(&self, change: impl FnOnce(&mut Vec<Leftover>) -> T) -> Result<T, String> {
        static TURN: Mutex<()> = Mutex::new(());
        let _turn = TURN.lock().unwrap_or_else(PoisonError::into_inner);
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
        let Err(Unread::Broken(why)) = self.load() else { return None };
        let aside = self.0.with_extension(format!("broken-{}.json", util::now_ms()));
        fs::rename(&self.0, &aside).ok().map(|()| (aside, why))
    }
}
