//! The bodies of the local folder routes: `LocalProject` and `LocalProjectReport`
//! (packages/shared/src/local-projects.ts).

use serde_json::{Value, json};

use super::jobs::Live;
use super::mirror::{self, Outcome};
use super::registry::{LocalProject, Status};
use super::removal::{self, Left};
use super::rules::Rules;
use super::scan::{DirSize, LOCKED_RULES, ScanReport, Skipped, Tier};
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

/// `LocalProject`: the stored row with what is going on right now laid over it.
pub fn project(row: &LocalProject, live: &Live) -> Value {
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
