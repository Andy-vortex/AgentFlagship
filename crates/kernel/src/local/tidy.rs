//! Packs the internal copies (design 4.9). Every sync, delivery and undo leaves loose objects behind, and
//! `gc.auto` is off in the copies, so that git never starts this by itself in the middle of a write-back.
//!
//! It happens while nobody works on a project: under the lock that everyone takes who changes the copy, and never
//! while a run of it works or waits for the user. Nothing is given up by it: `repack -a -d -k` keeps the
//! objects nothing refers to as well, and no ref, work tree or log is touched, so a result that was not delivered is
//! still there afterwards. The user's folder is not even looked at.

use std::collections::HashSet;
use std::path::Path;
use std::time::Duration;

use serde_json::json;

use super::registry::{self, LocalProject, Status};
use super::{files, work};
use crate::server::Shared;
use crate::{logging, worktree};

/// Not right at the start, when the user is about to begin something.
const FIRST: Duration = Duration::from_secs(2 * 60);
const EVERY: Duration = Duration::from_secs(30 * 60);
const LOOK_LIMIT: Duration = Duration::from_secs(10);
/// Whoever wants the project meanwhile waits no longer than this.
const LIMIT: Duration = Duration::from_secs(60);
const MANY_LOOSE: u64 = 2_000;
const MANY_PACKS: u64 = 20;
/// A copy larger than this could not be packed within [`LIMIT`] on a slow disk; it is left as it is.
const MOST_KIB: u64 = 1024 * 1024;

#[derive(Debug, PartialEq)]
pub(super) enum Tidied {
    Packed,
    NotNeeded,
    /// Someone has the project; the next round looks again.
    InUse,
}

pub(super) async fn keep_tidy(state: &Shared) {
    // A copy that could not be packed is left alone until the next start.
    let mut failed = HashSet::new();
    tokio::time::sleep(FIRST).await;
    while !state.orchestrator.shutting_down() {
        round(state, &mut failed).await;
        tokio::time::sleep(EVERY).await;
    }
}

async fn round(state: &Shared, failed: &mut HashSet<String>) {
    let rows = match state.db.call(|conn| Ok(registry::list(conn)?)).await {
        Ok(rows) => rows,
        Err(error) => return logging::warn("LOCAL", "没有整理内部副本：读不到项目登记", json!({ "error": error.message })),
    };
    for project in rows.iter().filter(|row| row.status == Status::Ready) {
        if failed.contains(&project.id) || state.orchestrator.shutting_down() {
            continue;
        }
        match tidy(state, project, MANY_LOOSE).await {
            Ok(Tidied::Packed) => logging::info("LOCAL", "已整理内部副本", json!({ "project": project.id })),
            Ok(Tidied::NotNeeded | Tidied::InUse) => {}
            Err(error) => {
                logging::warn("LOCAL", "内部副本没有整理成，内容没有变", json!({ "project": project.id, "error": error }));
                failed.insert(project.id.clone());
            }
        }
    }
}

/// Packs the copy of `project` if it has at least `many` loose objects, or too many packs.
pub(super) async fn tidy(state: &Shared, project: &LocalProject, many: u64) -> Result<Tidied, String> {
    // Refused while anyone has it, a run of it works, or one waits for the user.
    let Ok(_turn) = work::claim_unasked(state, project).await else { return Ok(Tidied::InUse) };
    let Some(base) = files::base(&state.data_dir, &project.id) else { return Err("not a project id".into()) };
    let mirror = base.join(super::mirror::MIRROR_DIR);
    for dir in [&base, &mirror, &mirror.join(".git")] {
        if !files::stands(dir).map_err(|e| e.to_string())? {
            return Ok(Tidied::NotNeeded);
        }
    }
    let counts = git(&mirror, &["count-objects", "-v"], LOOK_LIMIT).await?;
    let count = |name: &str| -> Result<u64, String> {
        let value = counts.lines().find_map(|line| line.strip_prefix(name)?.strip_prefix(": "));
        value.and_then(|v| v.trim().parse().ok()).ok_or_else(|| format!("git does not say {name}"))
    };
    // `garbage` is what an attempt that was stopped left: another one would add to it each time.
    let too_much = count("size")? + count("size-pack")? > MOST_KIB || count("garbage")? > 0;
    if too_much || (count("count")? < many && count("packs")? < MANY_PACKS) {
        return Ok(Tidied::NotNeeded);
    }
    git(&mirror, &["-c", "pack.threads=2", "repack", "-a", "-d", "-l", "-k", "-q"], LIMIT).await?;
    Ok(Tidied::Packed)
}

/// Names the repository, as `mirror::git` does: git never walks up to one around the data folder.
async fn git(mirror: &Path, args: &[&str], limit: Duration) -> Result<String, String> {
    let git_dir = format!("--git-dir={}", mirror.join(".git").to_string_lossy());
    let mut argv = vec![git_dir.as_str()];
    argv.extend_from_slice(args);
    let out = worktree::git_limited(mirror, &argv, limit).await;
    if out.ok { Ok(out.stdout) } else { Err(out.stderr) }
}

#[cfg(test)]
#[path = "tidy_tests.rs"]
mod tests;
