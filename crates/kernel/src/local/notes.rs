//! What the cleanup of copies without a project writes down, in `<data>/local/leftovers.json`: how long each
//! copy has had no project, why it is still there, and what was deleted. Next to the copies and not in the
//! database, since a database that is lost or put back is what makes such copies. The settings show it.
//!
//! A record of a deletion is written before the first file goes, and marked as done after the last. While it is not
//! done, it is the only proof that what stands under `<id>.deleting` was looked through and may be deleted.

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

use super::{files, registry};

const FILE: &str = "leftovers.json";
const LISTED: usize = 50;

#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) enum State {
    #[default]
    Waits,
    Kept,
    Half,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub(super) struct Copy {
    /// Without a project for this long, in milliseconds, as far as the starts tell.
    pub waited: i64,
    /// The latest time any look had.
    pub last: i64,
    #[serde(default)]
    pub state: State,
    #[serde(default)]
    pub why: String,
    #[serde(default)]
    pub bytes: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Cleared {
    pub id: String,
    pub path: String,
    pub bytes: Option<u64>,
    pub why: String,
    pub at: i64,
    pub by_user: bool,
    /// The user was told what is in it, and does not want it.
    pub given_up: bool,
    pub done: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Notes {
    /// The last look that came to its end.
    pub checked_at: Option<i64>,
    /// Why the last look could not be done.
    #[serde(default)]
    pub problem: Option<String>,
    /// By the names of the folders.
    pub copies: BTreeMap<String, Copy>,
    pub cleared: Vec<Cleared>,
}

impl Notes {
    /// The deletion of `id` that was begun and has not come to its end.
    pub fn begun(&self, id: &str) -> Option<&Cleared> {
        self.cleared.iter().find(|one| one.id == id && !one.done)
    }

    /// Writes down that `now` is deleted, or goes on being deleted.
    pub fn begin(&mut self, now: Cleared) {
        match self.cleared.iter_mut().find(|one| one.id == now.id && !one.done) {
            Some(before) => before.given_up |= now.given_up,
            None => self.cleared.push(now),
        }
    }

    pub fn finish(&mut self, id: &str) {
        self.cleared.iter_mut().filter(|one| one.id == id).for_each(|one| one.done = true);
        // One that is not done is never dropped: it is needed to go on.
        let mut too_many = self.cleared.iter().filter(|one| one.done).count().saturating_sub(LISTED);
        self.cleared.retain(|one| {
            let goes = one.done && too_many > 0;
            too_many -= usize::from(goes);
            !goes
        });
    }
}

static TURN: Mutex<()> = Mutex::new(());

/// `None` while there never was a copy.
fn place(data_dir: &Path) -> io::Result<Option<PathBuf>> {
    let local = registry::normalize(data_dir).join("local");
    Ok(files::stands(&local)?.then(|| local.join(FILE)))
}

/// Notes that say nothing readable are none: every count starts anew then, and nothing is taken for half deleted.
pub(super) fn read(data_dir: &Path) -> io::Result<Notes> {
    let Some(file) = place(data_dir)? else { return Ok(Notes::default()) };
    match fs::read(file) {
        Ok(text) => Ok(serde_json::from_slice(&text).unwrap_or_default()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Notes::default()),
        Err(e) => Err(e),
    }
}

/// Reads the notes, changes them and writes them back in one step. Blocking.
pub(super) fn change<T>(data_dir: &Path, change: impl FnOnce(&mut Notes) -> T) -> io::Result<T> {
    let _turn = TURN.lock().unwrap_or_else(|p| p.into_inner());
    let before = read(data_dir)?;
    let mut notes = before.clone();
    let answer = change(&mut notes);
    if notes != before {
        let file = place(data_dir)?.ok_or_else(|| io::Error::other("there are no copies"))?;
        let next = file.with_extension("json.tmp");
        if files::is_link(&next)? {
            return Err(io::Error::other("something else stands where the notes are written"));
        }
        let mut options = fs::OpenOptions::new();
        options.write(true).create(true).truncate(true);
        crate::fsutil::owner_only_create(&mut options);
        let mut out = options.open(&next)?;
        io::Write::write_all(&mut out, &serde_json::to_vec_pretty(&notes)?)?;
        out.sync_all()?;
        drop(out);
        fs::rename(&next, &file)?;
    }
    Ok(answer)
}
