//! What is written down about copies outside the database, in `<data>/local/leftovers.json`: which copies have no
//! project and what was found in them, and every deletion. Next to the copies and not in the database, since a
//! database that is lost or put back is what makes such copies. The settings show it.
//!
//! A deletion has two marks. `moved`: the copy has its other name and is looked through for the last time; not one file
//! is gone, so a stop there can be taken back. `cleared` that is not `done`: the user agreed to what was found, and it is
//! being deleted; after a stop it says that what is there is half a copy. It is no yes to delete the rest.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

use super::check::Found;
use super::{files, registry};

const FILE: &str = "leftovers.json";
/// So many deletions that came to their end are kept, the latest ones.
const LISTED: usize = 50;

#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) enum State {
    /// Nobody could look into it yet.
    #[default]
    Unchecked,
    Checked,
    /// A deletion stopped in the middle.
    Half,
    /// It was not deleted, and has its other name. Told of the folders at that moment, and never written down.
    Renamed,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub(super) struct Copy {
    /// When it was first seen to have no project.
    pub since: i64,
    pub state: State,
    /// Why it could not be looked into, or not be deleted to the end.
    pub why: Option<String>,
    /// As it was at `checked_at`.
    pub found: Vec<Found>,
    pub files: Option<u64>,
    pub bytes: Option<u64>,
    pub checked_at: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Cleared {
    pub id: String,
    pub path: String,
    pub bytes: Option<u64>,
    pub why: String,
    pub at: i64,
    /// With the project it belonged to.
    pub project: bool,
    pub done: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub(super) struct Notes {
    /// The last look that came to its end.
    pub checked_at: Option<i64>,
    /// Why the last look could not be done.
    pub problem: Option<String>,
    /// By the names of the folders.
    pub copies: BTreeMap<String, Copy>,
    pub moved: BTreeSet<String>,
    pub cleared: Vec<Cleared>,
}

impl Notes {
    /// The deletion of `id` that was begun and has not come to its end.
    pub fn begun(&self, id: &str) -> Option<&Cleared> {
        self.cleared.iter().find(|one| one.id == id && !one.done)
    }

    /// Writes down that `now` is deleted from here on.
    pub fn begin(&mut self, now: Cleared) {
        self.moved.remove(&now.id);
        match self.cleared.iter_mut().find(|one| one.id == now.id && !one.done) {
            // The rest of one that was stopped: what the whole of it took is still so.
            Some(one) => (one.at, one.why) = (now.at, now.why),
            None => self.cleared.push(now),
        }
    }

    pub fn finish(&mut self, id: &str) {
        self.cleared.iter_mut().filter(|one| one.id == id).for_each(|one| one.done = true);
        // One that is not done is never dropped: it says that what is there is half a copy.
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

/// Notes that say nothing readable are none: nothing is taken for half deleted then.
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
