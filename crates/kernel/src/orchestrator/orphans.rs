//! Leftover candidate folders (`agentoffice-run-*` in the temp folder) of runs whose repository
//! is out of reach. A run's candidate work tree lives in such a folder (`git_run.rs`): accepted work
//! that the user has not merged yet. Only closing the run removes it, never a start.
//!
//! That a repository is not there does not say that it was deleted: its drive may not be plugged in.
//! And that no managed run record names the folder says nothing either: the database may have been lost
//! or replaced. The commits of the candidate are in the repository, so without it nobody can tell
//! whether its files are the only copy. So a start only tells of such a folder in the log.
//!
//! It tells of one when all of these hold: it is a real folder (not a link) directly in the temp folder,
//! named `agentoffice-run-…`, owned by the kernel's user; the Git folder of the repository that its
//! `checkout/.git` file names cannot be found; and neither a managed run record in the database nor the
//! work tree quarantine list (`worktree_quarantine.rs`) names it, which have their own words for it.
//! A folder whose repository answers is left as it is, too, also with nothing in it that would be lost:
//! recovery may need it, and it may be the one another kernel works in right now (the temp folder is
//! shared, the database is not).

use std::path::{Path, PathBuf};

use rusqlite::Connection;

use crate::error::ApiError;
use crate::worktree::leftovers::Kept;

pub const PREFIX: &str = "agentoffice-run-";
/// So many are told of one by one; there may be thousands, and the log has a size.
const TOLD: usize = 50;

/// Managed run records (`orchestration_run:*` in `app_settings`) that mention a candidate folder,
/// and the quarantine list when it does: a folder named in any of them is accounted for.
pub fn referenced(conn: &Connection) -> Result<Vec<String>, ApiError> {
    let mut statement = conn.prepare(
        "SELECT value_json FROM app_settings
          WHERE (key GLOB 'orchestration_run:*' OR key = ?2) AND instr(value_json, ?1) > 0",
    )?;
    let rows = statement.query_map([PREFIX, crate::worktree_quarantine::SETTINGS_KEY], |row| row.get::<_, String>(0))?;
    Ok(rows.filter_map(Result::ok).collect())
}

/// The Git folder of the repository a linked work tree belongs to, read from its `.git` file
/// (`gitdir: <repo>/.git/worktrees/<name>`). `None` when the file is not of that form.
fn common_dir(checkout: &Path) -> Option<PathBuf> {
    let meta = std::fs::symlink_metadata(checkout.join(".git")).ok()?;
    if !meta.is_file() || meta.len() > 4096 {
        return None;
    }
    let text = std::fs::read_to_string(checkout.join(".git")).ok()?;
    let line = text.lines().next()?.strip_prefix("gitdir:")?.trim();
    if line.is_empty() {
        return None;
    }
    let gitdir = Path::new(line);
    let gitdir = if gitdir.is_absolute() { gitdir.to_path_buf() } else { checkout.join(gitdir) };
    let worktrees = gitdir.parent()?;
    if worktrees.file_name()? != "worktrees" {
        return None;
    }
    worktrees.parent().map(Path::to_path_buf)
}

#[cfg(unix)]
fn owned_by(meta: &std::fs::Metadata, owner: Option<u32>) -> bool {
    use std::os::unix::fs::MetadataExt;
    owner.is_some_and(|uid| meta.uid() == uid)
}

#[cfg(not(unix))]
fn owned_by(_meta: &std::fs::Metadata, _owner: Option<u32>) -> bool {
    // The temp folder is per user on Windows.
    true
}

/// The user that owns `path` (the kernel's data folder, which the kernel created).
#[cfg(unix)]
pub fn owner_of(path: &Path) -> Option<u32> {
    use std::os::unix::fs::MetadataExt;
    std::fs::metadata(path).ok().map(|m| m.uid())
}

#[cfg(not(unix))]
pub fn owner_of(_path: &Path) -> Option<u32> {
    None
}

/// The Git folder that the candidate folder `dir` (a direct entry of the temp folder) belongs to, when it cannot be
/// found and nothing accounts for the candidate.
fn out_of_reach(dir: &Path, owner: Option<u32>, references: &[String]) -> Option<PathBuf> {
    let name = dir.file_name()?.to_str()?;
    if !name.starts_with(PREFIX) || name.len() <= PREFIX.len() {
        return None;
    }
    let meta = std::fs::symlink_metadata(dir).ok()?;
    if !meta.is_dir() || !owned_by(&meta, owner) || references.iter().any(|r| r.contains(name)) {
        return None;
    }
    common_dir(&dir.join("checkout")).filter(|git| std::fs::symlink_metadata(git).is_err())
}

/// What the log says of [`unaccounted`]: the newest one by one, and how many more there are and where.
pub fn told(temp: &Path, mut all: Vec<Kept>) -> Vec<Kept> {
    if all.len() > TOLD {
        all.sort_by_cached_key(|kept| std::cmp::Reverse(std::fs::symlink_metadata(&kept.path).and_then(|m| m.modified()).ok()));
        let more = all.split_off(TOLD).len();
        let why = format!("这里还有 {more} 个名字以 {PREFIX} 开头的候选目录，比上面 {TOLD} 个旧，项目也都够不着，也没有清理");
        all.push(Kept { path: temp.to_path_buf(), why });
    }
    all
}

/// The candidate folders in `temp` whose repository is out of reach and that nothing accounts for. They stay.
pub fn unaccounted(temp: &Path, owner: Option<u32>, references: &[String]) -> std::io::Result<Vec<Kept>> {
    let entries = std::fs::read_dir(temp)?;
    let mut kept = Vec::new();
    for path in entries.flatten().map(|entry| entry.path()) {
        if let Some(git) = out_of_reach(&path, owner, references) {
            let why = "可能是盘没有接上，也可能项目已经删掉；没法确认里面的成果别处还有没有，所以没有清理";
            kept.push(Kept { path, why: format!("它的项目现在够不着（{}）：{why}", git.display()) });
        }
    }
    Ok(kept)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::util;

    fn candidate(temp: &Path, name: &str, gitdir: &str) -> PathBuf {
        let dir = temp.join(name);
        std::fs::create_dir_all(dir.join("checkout/src")).unwrap();
        std::fs::write(dir.join("checkout/.git"), format!("gitdir: {gitdir}\n")).unwrap();
        std::fs::write(dir.join("checkout/src/a.ts"), "x").unwrap();
        dir
    }

    #[test]
    fn candidates_of_a_repository_out_of_reach_stay_and_are_told_of() {
        let temp = util::test_dir("orphans");
        let repo = temp.join("repo/.git");
        std::fs::create_dir_all(repo.join("worktrees/checkout")).unwrap();
        let gone = temp.join("deleted/.git/worktrees/checkout");
        let owner = owner_of(&temp);

        let orphaned = candidate(&temp, "agentoffice-run-aaaa0001", &gone.to_string_lossy());
        let live = candidate(&temp, "agentoffice-run-aaaa0002", &repo.join("worktrees/checkout").to_string_lossy());
        let named = candidate(&temp, "agentoffice-run-aaaa0003", &gone.to_string_lossy());
        let other = candidate(&temp, "other-run-aaaa0004", &gone.to_string_lossy());
        let odd = candidate(&temp, "agentoffice-run-aaaa0005", "/nowhere/not-a-worktree");
        let empty = temp.join("agentoffice-run-aaaa0006");
        std::fs::create_dir(&empty).unwrap();
        let references = vec![format!("{{\"candidatePath\":\"{}\"}}", named.join("checkout").to_string_lossy())];

        let told = unaccounted(&temp, owner, &references).unwrap();
        assert_eq!(told.iter().map(|k| &k.path).collect::<Vec<_>>(), [&orphaned]);
        assert!(told[0].why.contains("够不着") && told[0].why.contains("deleted"), "{told:?}");
        assert_eq!(std::fs::read_to_string(orphaned.join("checkout/src/a.ts")).unwrap(), "x");
        for kept in [&live, &named, &other, &odd, &empty] {
            assert!(kept.exists(), "{} is kept", kept.display());
        }
        // A folder owned by someone else is not told of.
        let foreign = candidate(&temp, "agentoffice-run-aaaa0007", &gone.to_string_lossy());
        if cfg!(unix) {
            assert!(unaccounted(&temp, owner.map(|u| u + 1), &references).unwrap().is_empty());
            assert!(foreign.exists());
        }
        let _ = std::fs::remove_dir_all(&temp);
    }

    #[test]
    fn of_very_many_the_newest_are_told_of_and_the_rest_are_counted() {
        let temp = util::test_dir("orphans-many");
        let gone = temp.join("deleted/.git/worktrees/checkout");
        for i in 0..TOLD {
            candidate(&temp, &format!("agentoffice-run-b{i:07}"), &gone.to_string_lossy());
        }
        let all = unaccounted(&temp, owner_of(&temp), &[]).unwrap();
        assert_eq!(told(&temp, all.clone()).len(), TOLD);
        std::thread::sleep(std::time::Duration::from_millis(50));
        let newest = candidate(&temp, "agentoffice-run-a0000000", &gone.to_string_lossy());
        candidate(&temp, "agentoffice-run-c0000000", &gone.to_string_lossy());
        let said = told(&temp, unaccounted(&temp, owner_of(&temp), &[]).unwrap());
        assert_eq!(said.len(), TOLD + 1);
        assert!(said[..2].iter().any(|kept| kept.path == newest), "{said:?}");
        let last = said.last().unwrap();
        assert!(last.path == *temp && last.why.contains("还有 2 个"), "{last:?}");
    }

    #[cfg(unix)]
    #[test]
    fn a_link_named_like_a_candidate_is_not_followed() {
        let temp = util::test_dir("orphans-link");
        let target = candidate(&temp, "target", &temp.join("gone/.git/worktrees/checkout").to_string_lossy());
        let outside = temp.join("outside");
        std::fs::create_dir(&outside).unwrap();
        std::os::unix::fs::symlink(&target, outside.join("agentoffice-run-bbbb0001")).unwrap();
        assert!(unaccounted(&outside, owner_of(&temp), &[]).unwrap().is_empty());
        assert!(target.join("checkout/src/a.ts").exists());
        let _ = std::fs::remove_dir_all(&temp);
    }

    #[test]
    fn run_records_that_name_a_candidate_are_found() {
        let dir = util::test_dir("orphans-db");
        let conn = crate::db::open_database(&dir).unwrap().conn;
        let named = serde_json::json!({"sessionId": "s1", "phase": "INTERRUPTED", "candidatePath": "/t/agentoffice-run-x/checkout"});
        super::super::runs::save_run(&conn, "run-a", &named).unwrap();
        super::super::runs::save_run(&conn, "run-b", &serde_json::json!({"sessionId": "s1", "phase": "COMPLETED"})).unwrap();
        let found = referenced(&conn).unwrap();
        assert_eq!(found.len(), 1);
        assert!(found[0].contains("agentoffice-run-x"));
        drop(conn);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_quarantined_candidate_is_accounted_for() {
        let temp = util::test_dir("orphans-quarantine");
        let conn = crate::db::open_database(&temp).unwrap().conn;
        let gone = temp.join("deleted/.git/worktrees/checkout");
        let kept = candidate(&temp, "agentoffice-run-cccc0001", &gone.to_string_lossy());
        let other = candidate(&temp, "agentoffice-run-cccc0002", &gone.to_string_lossy());
        // As the quarantine list stores it (JSON escapes Windows separators).
        let list = serde_json::json!([{"path": kept.join("checkout").to_string_lossy(), "workspacePath": temp.join("deleted").to_string_lossy(),
            "reason": "移除候选工作树前发现进程仍停留在工作树内", "pids": [], "at": 1}]);
        conn.execute(
            "INSERT INTO app_settings (key, value_json, updated_at) VALUES (?, ?, 1)",
            [crate::worktree_quarantine::SETTINGS_KEY, &list.to_string()],
        )
        .unwrap();
        let references = referenced(&conn).unwrap();
        assert_eq!(references.len(), 1);
        let told = unaccounted(&temp, owner_of(&temp), &references).unwrap();
        assert_eq!(told.iter().map(|k| &k.path).collect::<Vec<_>>(), [&other]);
        assert!(kept.join("checkout/src/a.ts").exists() && other.join("checkout/src/a.ts").exists());
        drop(conn);
        let _ = std::fs::remove_dir_all(&temp);
    }
}
