//! The bodies of the local folder routes: `LocalProject` and `LocalProjectReport`
//! (packages/shared/src/local-projects.ts).

use std::path::Path;

use rusqlite::Connection;
use serde_json::{Value, json};

use super::jobs::{self, Live, Turn};
use super::mirror::{self, Outcome};
use super::registry::{self, LocalProject, Status};
use super::removal::{self, Left};
use super::rules::Rules;
use super::scan::{DirSize, LOCKED_RULES, ScanReport, Skipped, Tier};
use super::{ProjectKind, classify};
use crate::util;

/// Every list of a report shows at most this many entries and says how many there are.
pub const LIST_CAP: usize = 500;

/// Why the last import, refresh or delete did not end well, or why a project is not ready.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Problem {
    pub code: String,
    pub message: String,
}

impl Problem {
    pub fn new(code: &str, message: impl Into<String>) -> Problem {
        Problem { code: code.to_string(), message: message.into() }
    }

    /// As `local_projects.status_detail` keeps it.
    pub fn stored(&self) -> String {
        json!({ "code": self.code, "message": self.message }).to_string()
    }

    pub(super) fn read(detail: &str) -> Option<Problem> {
        let value: Value = serde_json::from_str(detail).ok()?;
        Some(Problem::new(value["code"].as_str()?, value["message"].as_str()?))
    }

    fn interrupted() -> Problem {
        Problem::new("LOCAL_PROJECT_INTERRUPTED", "上次导入没有做完就停下了，请重新导入")
    }
}

/// A removal that stopped before the first file went.
const REMOVAL_STOPPED: &str = "LOCAL_PROJECT_REMOVAL_STOPPED";

/// What a removal that stopped on its way has left, as it is on the disk now: that counts more than what came after it.
fn removal_stopped(row: &LocalProject) -> Option<Problem> {
    let data_dir = row.mirror_path.ancestors().nth(3)?;
    let left = removal::left(data_dir, row).ok()??;
    let code = if left == Left::Renamed { REMOVAL_STOPPED } else { removal::FAILED };
    Some(Problem::new(code, removal::told(data_dir, row, left)))
}

/// A stored project row paired with its in-memory job state.
///
/// The fields are private so `view::project` can only be given a pair backed by one of three proofs:
/// 1. `&Connection` (`get`, `list`, `classify`): read together on the database thread, so an older
///    row cannot be paired with a newer `jobs::live` after a job drops its `Turn`.
/// 2. `&Turn` (`while_running`): the caller still holds this project's turn, so `jobs::TABLE` is
///    guaranteed to have `running = Some(...)` for it.
/// 3. `after_unreadable_finish` (`pub(super)`, for `jobs::run` only): the job that just held
///    exclusive ownership failed to read the row back via `Snapshot::get` after releasing its turn,
///    and falls back to either the settled row returned by its own save call or, if saving also
///    failed, its starting row paired with the `problem` it just recorded.
#[derive(Debug, Clone)]
pub struct Snapshot {
    row: LocalProject,
    live: Live,
}

impl Snapshot {
    /// Reads one project row and its live job state together on the database thread.
    pub fn get(conn: &Connection, id: &str) -> rusqlite::Result<Option<Snapshot>> {
        Ok(registry::get(conn, id)?.map(|row| {
            let live = jobs::live(&row.id);
            Snapshot { row, live }
        }))
    }

    /// Reads all project rows and each row's live job state together on the database thread.
    pub fn list(conn: &Connection) -> rusqlite::Result<Vec<Snapshot>> {
        Ok(registry::list(conn)?
            .into_iter()
            .map(|row| {
                let live = jobs::live(&row.id);
                Snapshot { row, live }
            })
            .collect())
    }

    /// Classifies `user_path` and, when it is a registered local folder, pairs the row with its
    /// live job state on the database thread.
    pub fn classify(conn: &Connection, user_path: &Path) -> rusqlite::Result<(ProjectKind, Option<Snapshot>)> {
        let kind = classify(conn, user_path)?;
        let snapshot = match &kind {
            ProjectKind::LocalFolder(row) => Some(Snapshot { row: (**row).clone(), live: jobs::live(&row.id) }),
            ProjectKind::Git { .. } | ProjectKind::Unregistered => None,
        };
        Ok((kind, snapshot))
    }

    /// Pairs a stored row with its live job state while `turn` is held for this project.
    ///
    /// Holding `&Turn` for `row.id` guarantees that this operation still owns the project and
    /// `jobs::TABLE` has `running = Some(...)` for it, so `(row, live)` cannot be an older row
    /// paired with a finished (no longer running) in-memory state. Returns `None` if `turn` is
    /// for a different project.
    pub fn while_running(row: &LocalProject, turn: &Turn) -> Option<Snapshot> {
        let same = turn.project_id() == row.id;
        debug_assert!(same, "Turn for {} cannot snapshot project {}", turn.project_id(), row.id);
        same.then(|| Snapshot { row: row.clone(), live: jobs::live(&row.id) })
    }

    /// Fallback snapshot for the single place where a finished job cannot read the project row back
    /// from SQLite (`jobs::run`, right after releasing its `Turn`).
    ///
    /// `jobs::run` only calls this when the post-`drop(turn)` `Snapshot::get` returns `Err`, and
    /// selects `row` according to the earlier save call:
    /// 1. Save succeeded and returned the written row (`Ok(Some(saved_row))`): `jobs::run` passes
    ///    that settled `saved_row`, so pairing it with `jobs::live` (no longer running, plus any
    ///    live `ask`/`problem` just recorded) is truthful and never turns a successful import into
    ///    `FAILED / LOCAL_PROJECT_INTERRUPTED`.
    /// 2. Save succeeded and found the row already deleted (`Ok(None)`): `jobs::run` does not call
    ///    this function and broadcasts nothing, matching `Snapshot::get` returning `Ok(None)`.
    /// 3. Save failed (`Err(_)`): `jobs::run` recorded a `problem` (at least
    ///    `LOCAL_PROJECT_COPY_FAILED`) into `jobs::TABLE` before releasing its `Turn`, and passes
    ///    its starting row, so pairing them truthfully reports that failure instead of leaving the
    ///    client stuck in a running state.
    ///
    /// Must only be called from `jobs::run`.
    pub(super) fn after_unreadable_finish(row: LocalProject) -> Snapshot {
        let live = jobs::live(&row.id);
        Snapshot { row, live }
    }

    pub fn row(&self) -> &LocalProject {
        &self.row
    }

    pub fn into_row(self) -> LocalProject {
        self.row
    }
}

/// `LocalProject`: the stored row with what is going on right now laid over it.
pub fn project(snapshot: &Snapshot) -> Value {
    let (row, live) = (&snapshot.row, &snapshot.live);
    let has_copy = row.last_sync_sha.is_some();
    let (status, problem) = if let Some(run) = &live.running {
        (run.status, None)
    } else if live.ask.is_some() {
        ("NEEDS_APPROVAL", None)
    } else {
        let problem = removal_stopped(row).or_else(|| live.problem.clone()).or_else(|| Problem::read(&row.status_detail));
        let too_large = problem.as_ref().is_some_and(|p| p.code == "LOCAL_PROJECT_TOO_LARGE");
        match row.status {
            Status::Ready if too_large => ("TOO_LARGE", problem),
            Status::Ready => ("READY", problem),
            Status::TooLarge => ("TOO_LARGE", problem),
            Status::Failed => ("FAILED", problem.or_else(|| Some(Problem::interrupted()))),
            // An import the kernel did not live to finish: nothing runs and nothing was recorded.
            Status::Scanning | Status::Copying | Status::Recording => ("FAILED", problem.or_else(|| Some(Problem::interrupted()))),
        }
    };
    let rules = Rules::of(row);
    json!({
        "id": row.id,
        "path": row.root_path.to_string_lossy(),
        "status": status,
        "hasCopy": has_copy,
        "problem": problem.map(|p| json!({ "code": p.code, "message": p.message })),
        "progress": live.running.as_ref().map(|r| json!({
            "files": r.files, "bytes": r.bytes, "totalFiles": r.total_files, "totalBytes": r.total_bytes, "startedAt": r.started_at,
        })),
        "ask": live.ask.as_ref().map(|a| json!({ "id": a.id, "files": a.files, "bytes": a.bytes })),
        "ignore": rules.ignore,
        "include": rules.include,
        "disabledRules": rules.disabled,
        "singleFileBytes": rules.single_file_bytes,
        "lastSyncAt": row.last_sync_at,
        "createdAt": row.created_at,
    })
}

/// How the user can bring a left-out entry in.
fn left_out(items: Vec<Value>, total: usize, include: &str) -> Value {
    json!({ "total": total, "items": items, "include": include })
}

fn names(list: &[String], include: &str) -> Value {
    left_out(list.iter().take(LIST_CAP).map(|p| json!({ "path": p })).collect(), list.len(), include)
}

fn sizes(list: &[DirSize], include: &str) -> Value {
    left_out(list.iter().take(LIST_CAP).map(|d| json!({ "path": d.rel, "bytes": d.bytes })).collect(), list.len(), include)
}

fn reasons<'a>(list: impl Iterator<Item = &'a Skipped>) -> Value {
    let all: Vec<&Skipped> = list.collect();
    left_out(all.iter().take(LIST_CAP).map(|s| json!({ "path": s.rel, "reason": s.reason })).collect(), all.len(), "no")
}

/// `LocalProjectReport`. `outcome` is there after an import or refresh that went through.
pub fn report(scan: &ScanReport, outcome: Option<&Outcome>) -> Value {
    let at_copy: &[Skipped] = outcome.map(|o| o.skipped.as_slice()).unwrap_or_default();
    // A file that turned out to be only in the cloud at copy time belongs with the other cloud files.
    let cloud: Vec<String> =
        scan.cloud_only.iter().cloned().chain(at_copy.iter().filter(|s| s.reason == mirror::NOW_CLOUD).map(|s| s.rel.clone())).collect();
    let kept: &[String] = outcome.map(|o| o.kept.as_slice()).unwrap_or_default();
    json!({
        "scannedAt": util::now_ms(),
        "tier": match scan.tier { Tier::Direct => "direct", Tier::NeedsConfirmation => "confirm", Tier::Refused => "refused" },
        "totalFiles": scan.total_files,
        "totalBytes": scan.total_bytes,
        "truncated": scan.truncated,
        "largestDirs": scan.largest_dirs.iter().map(|d| json!({ "path": d.rel, "files": d.files, "bytes": d.bytes })).collect::<Vec<_>>(),
        "ignored": scan.ignored,
        "ignoredFolders": names(&scan.ignored_dirs, "no"),
        "leftOut": {
            "sensitive": names(&scan.sensitive, "tick"),
            "tooLarge": sizes(&scan.too_large, "raiseLimit"),
            "cloudOnly": names(&cloud, "no"),
            "unreadable": reasons(scan.unreadable.iter().chain(at_copy.iter().filter(|s| s.reason != mirror::NOW_CLOUD))),
            "links": names(&scan.links, "no"),
            "unsupportedNames": names(&scan.unsupported_names, "no"),
        },
        "notes": {
            "nestedRepos": names(&scan.nested_repos, "no"),
            "readOnly": names(&scan.read_only, "no"),
            "hardLinks": names(&scan.hard_links, "no"),
            "longPaths": names(&scan.long_paths, "no"),
            "kept": names(kept, "no"),
        },
    })
}

/// The default list as the settings show it; `locked` ones cannot be switched off.
pub fn default_rules() -> Value {
    json!(super::scan::DEFAULT_RULES.iter().map(|r| json!({ "rule": r, "locked": LOCKED_RULES.contains(r) })).collect::<Vec<_>>())
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    fn sample_row(id: &str, status: Status, last_sync_sha: Option<&str>) -> LocalProject {
        LocalProject {
            id: id.to_string(),
            root_path: PathBuf::from("/sample/folder"),
            root_identity: None,
            mirror_path: PathBuf::from("/sample/data/local").join(id).join("mirror"),
            consent_at: 1,
            consent_text_hash: "0".repeat(64),
            ignore_user: vec![],
            limits: json!({}),
            last_sync_sha: last_sync_sha.map(str::to_string),
            last_sync_at: last_sync_sha.map(|_| 2),
            status,
            status_detail: String::new(),
            created_at: 1,
            updated_at: 2,
        }
    }

    #[test]
    fn after_unreadable_finish_with_saved_ready_row_is_ready_not_interrupted() {
        let sha = "a".repeat(40);
        let row = sample_row("view-unreadable-ready", Status::Ready, Some(&sha));
        let snapshot = Snapshot::after_unreadable_finish(row);
        let rendered = project(&snapshot);
        assert_eq!(rendered["status"], "READY", "{rendered}");
        assert!(rendered["problem"].is_null(), "{rendered}");
        assert_ne!(rendered["problem"]["code"], "LOCAL_PROJECT_INTERRUPTED", "{rendered}");
        assert!(rendered["progress"].is_null(), "{rendered}");
    }
}
