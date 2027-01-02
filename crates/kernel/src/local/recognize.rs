//! Whether the folder at the place of a project is the one the user registered. A path alone does not say that: a
//! folder can be renamed and another put there, a drive letter can go to another disk, a folder can be deleted and
//! made again. Writing, undoing or tidying up there would write a member's files into, or delete files from, a folder
//! nobody meant.
//!
//! [`recognize`] is the one place where that is asked. It gives a [`Recognized`], which nothing else can make, and
//! everything in `writeback` that changes the user's folder takes one. It is asked under the project's lock and right
//! before the first file, never at the door: whoever waits for the lock waits for any time.
//!
//! It is looked at again (`is_the_one`) when a write-back or a recovery begins in the writer, and before every step
//! for every file (`Writer::still_there`, which `Writer::touch` asks last of all). What is left is the moment between
//! that look and the one call that renames, links or removes a single file: no system does the two in one.
//!
//! `recognize_tests.rs` reads the sources to hold all of this.

use std::path::{Path, PathBuf};

use serde_json::json;
use sha2::{Digest, Sha256};

use super::publish::{Place, blocking};
use super::registry::{self, LocalProject, SameFolder};
use super::{journal, work};
use crate::db::Db;
use crate::error::{ApiError, ApiResult};
use crate::orchestrator::shown::{CHANGED, MISSING};
use crate::server::Shared;
use crate::{logging, util};

/// The user's folder, recognized under the project's lock. Only [`recognize`] makes one.
#[derive(Debug)]
pub(crate) struct Recognized {
    root: PathBuf,
    /// `None`: the disk tells none, and none was ever kept.
    identity: Option<String>,
    /// For the tests of the writer alone, which have no project: whatever is there is taken for the folder.
    #[cfg(test)]
    unasked: bool,
}

impl Recognized {
    /// What a journal keeps of it.
    pub(crate) fn identity(&self) -> Option<&str> {
        self.identity.as_deref()
    }

    /// Whether it is about `root`, and that is still the folder that was recognized.
    pub(crate) fn holds(&self, root: &Path) -> bool {
        #[cfg(test)]
        if self.unasked {
            return true;
        }
        registry::normalize(root) == self.root && registry::in_place(&self.root) && is_the_one(&self.root, self.identity())
    }

    #[cfg(test)]
    pub(crate) fn unasked() -> Recognized {
        Recognized { root: PathBuf::new(), identity: None, unasked: true }
    }
}

/// Whether the folder at `root` is the one with `identity`. Without one nothing tells them apart, as before there were
/// any. One that cannot be looked at now is not known to be it.
pub(crate) fn is_the_one(root: &Path, identity: Option<&str>) -> bool {
    identity.is_none() || registry::compare_identity(identity, registry::root_identity(root).as_deref()) == SameFolder::Same
}

/// Why nothing may be written at the place of the folder.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Stranger {
    /// No folder is there, or a link: `publish::AWAY` says it.
    Away,
    /// Another folder is there.
    Different,
    /// The folder was known once, and nobody can tell now whether this is it.
    Unknown,
}

/// The button, by the name it has.
pub(super) const RECOGNIZE: &str = "请在“设置 → 本地文件夹”里点“这就是我的项目文件夹，重新认它”";

impl Stranger {
    pub(super) fn words(self) -> &'static str {
        match self {
            Stranger::Away => super::publish::AWAY,
            Stranger::Different => "这个位置上现在不是登记时的那个文件夹",
            Stranger::Unknown => "认不出这个位置上还是不是登记时的那个文件夹",
        }
    }

    /// What the user can do about it, as a sentence without its end.
    pub(super) fn way_out(self) -> String {
        match self {
            Stranger::Away => "请先把文件夹放回原来的位置".into(),
            Stranger::Different | Stranger::Unknown => {
                format!("请把登记时的那个文件夹放回来；如果这里的就是你的项目文件夹（比如从备份恢复过、换过磁盘），{RECOGNIZE}")
            }
        }
    }

    /// The same where a record keeps it (`held::WHY`).
    pub(super) fn key(self) -> &'static str {
        match self {
            Stranger::Away => "away",
            Stranger::Different => "otherFolder",
            Stranger::Unknown => "unsureFolder",
        }
    }

    pub(super) fn of_key(key: &str) -> Option<Stranger> {
        [Stranger::Away, Stranger::Different, Stranger::Unknown].into_iter().find(|one| one.key() == key)
    }
}

/// Which folder is meant.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Meant {
    /// The one of the project: for a new write-back, and for what one left open. A user who has said that another
    /// folder is their project now ([`again`]) means that one for both, or what is open would stay so for ever.
    Registered,
    /// The one that the write-back with this id wrote into, whatever was said of the project since: only that folder
    /// has anything to take back. A write-back from before that was kept is about the registered one.
    WrittenBy(String),
}

/// Kept in place of an identity when the user said that the folder is theirs and its disk tells nothing: it is no identity,
/// so it is compared with none, and unlike nothing at all it says that what a journal from before knows of another
/// folder is over.
const UNTOLD: &str = "untold";

/// Recognizes the folder of `place`. Only for the holder of the project's lock, right before the first file is touched.
pub(super) async fn recognize(db: &Db, place: &Place, meant: Meant) -> Result<Recognized, Stranger> {
    let id = place.project.id.clone();
    // Read now: `place` may be older than what was kept in the same turn.
    let kept = match db.call(move |conn| Ok(registry::get(conn, &id)?)).await {
        Ok(row) => row.map_or_else(|| place.project.root_identity.clone(), |row| row.root_identity),
        Err(error) => {
            logging::error("LOCAL", "读不到文件夹的登记", json!({ "project": place.project.id, "error": error.message }));
            return Err(Stranger::Unknown);
        }
    };
    let untold = kept.as_deref() == Some(UNTOLD);
    let (at, registered) = (place.clone(), kept.clone().filter(|_| !untold));
    let looked = move || {
        let root = &at.project.root_path;
        if !registry::in_place(root) {
            return (None, Err(Stranger::Away));
        }
        let before = match &meant {
            Meant::Registered if untold => None,
            Meant::Registered => registered.or_else(|| open_in(&at)),
            Meant::WrittenBy(id) => {
                let written = at.record_of(id).ok().flatten().and_then(|journal| journal.root_identity);
                written.or(registered)
            }
        };
        let now = registry::root_identity(root);
        let found = match (registry::compare_identity(before.as_deref(), now.as_deref()), &before) {
            (SameFolder::Same, _) => Ok(now),
            (SameFolder::Different, _) => Err(Stranger::Different),
            (SameFolder::Unknown, Some(_)) => Err(Stranger::Unknown),
            // Not "unknown, so it is the same": nothing was ever kept to compare with (a project from before there were
            // identities, or a disk that tells none), and for those this goes on as it always did. It does so once: what
            // is there now is kept below, before any file is touched, and from then on another folder is told apart.
            (SameFolder::Unknown, None) => Ok(now),
        };
        (before, found)
    };
    let (before, found) = blocking(looked).await.unwrap_or_else(|error| {
        logging::error("LOCAL", "没能核对用户的文件夹", json!({ "project": place.project.id, "error": error }));
        (None, Err(Stranger::Unknown))
    });
    // What a journal says of it comes first: that is the folder the project had, also when this one is refused.
    let seen = found.as_ref().ok().cloned().flatten();
    let to_keep = if kept.is_none() { before.or(seen) } else { seen.filter(|_| untold) };
    if let Some(now) = to_keep {
        let id = place.project.id.clone();
        // This one goes on without it, as it always did.
        if let Err(error) = db.call(move |conn| Ok(registry::keep_identity(conn, &id, &now, UNTOLD)?)).await {
            logging::warn("LOCAL", "没能补记文件夹的身份", json!({ "project": place.project.id, "error": error.message }));
        }
    }
    let identity = found.inspect_err(|why| {
        logging::warn("LOCAL", "这个位置上的不是认得的那个文件夹，没有动它", json!({ "project": place.project.id, "why": why.key() }));
    })?;
    let root = registry::normalize(&place.project.root_path);
    Ok(Recognized {
        root,
        identity,
        #[cfg(test)]
        unasked: false,
    })
}

/// The folder that an open journal was begun in, for a project that has none on record.
fn open_in(place: &Place) -> Option<String> {
    let all = journal::list_unfinished(&place.journal()).unwrap_or_default();
    all.into_iter().filter_map(|(_, journal)| journal.ok()).filter(journal::Journal::is_open).find_map(|journal| journal.root_identity)
}

// ---- the way out ----

/// What is at the place of the folder, for the user to look at, when it is not known to be the registered one: why, and
/// the digest of it that comes back with their yes. Only reads.
pub(super) fn to_ask(project: &LocalProject) -> Option<(Stranger, String)> {
    look(project).map(|found| (found.why, found.digest))
}

struct Found {
    why: Stranger,
    now: Option<String>,
    digest: String,
}

fn look(project: &LocalProject) -> Option<Found> {
    if project.root_identity.as_deref().is_none_or(|kept| kept == UNTOLD) || !registry::in_place(&project.root_path) {
        return None;
    }
    let now = registry::root_identity(&project.root_path);
    let why = match registry::compare_identity(project.root_identity.as_deref(), now.as_deref()) {
        SameFolder::Same => return None,
        SameFolder::Different => Stranger::Different,
        SameFolder::Unknown => Stranger::Unknown,
    };
    let told = json!([project.id, project.root_path.to_string_lossy(), project.root_identity, now]);
    Some(Found { why, now, digest: util::hex(&Sha256::digest(told.to_string().as_bytes())) })
}

/// "This is my project folder": keeps the identity of what is there now. Only for the user's own click
/// (`routes::recognize_again`); `shown` is the digest of what they were shown, and has to be that of what is there
/// under the lock. What the disk cannot tell is kept as [`UNTOLD`]: then it goes on as for a project that never had one,
/// for otherwise nothing would ever be written there again.
pub(super) async fn again(state: &Shared, project: &LocalProject, shown: &str) -> ApiResult<()> {
    if shown.is_empty() {
        let why = "这次确认没有带上当时显示的文件夹，什么都没有做。请看过说明，再确认一次。";
        return Err(ApiError::conflict(why, Some(MISSING)));
    }
    let conflict = |why: String| ApiError::conflict(why, Some("LOCAL_PROJECT_IN_USE"));
    let changed = || {
        let why = "这个位置上的文件夹在你看过以后变了，或者已经不用重新认了，什么都没有做。请看过现在的情况，再确认一次。";
        ApiError::conflict(why, Some(CHANGED))
    };
    let (row, turn) = work::lock_for(state, &project.mirror_path).await.map_err(conflict)?.ok_or_else(changed)?;
    let (of, seen) = (row.clone(), shown.to_string());
    let found = blocking(move || look(&of).filter(|found| found.digest == seen)).await.map_err(ApiError::internal)?;
    let (id, now) = (row.id.clone(), found.ok_or_else(changed)?.now);
    state.db.call(move |conn| Ok(registry::replace_identity(conn, &id, now.as_deref().unwrap_or(UNTOLD))?)).await?;
    drop(turn);
    logging::info("LOCAL", "用户确认这个位置上的就是项目文件夹", json!({ "project": row.id }));
    Ok(())
}

#[cfg(test)]
#[path = "recognize_tests.rs"]
mod tests;
