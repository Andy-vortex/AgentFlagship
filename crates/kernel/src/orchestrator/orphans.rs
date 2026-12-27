//! Leftover candidate folders (`agentoffice-run-*` in the temp folder) of runs whose repository
//! is gone. A run's candidate work tree lives in such a folder (`git_run.rs`); when the kernel
//! stops before closing it and the repository is later deleted, nothing else ever removes it.
//!
//! At start, after recovery, a folder is removed only when all of these hold: it is a real folder
//! (not a link) directly in the temp folder, named `agentoffice-run-…`, owned by the kernel's
//! user; its `checkout/.git` file names a linked work tree of a repository whose Git folder no
//! longer exists; and no managed run record in the database names the folder, nor does the work
//! tree quarantine list (`worktree_quarantine.rs`: processes may still be inside; it is reclaimed
//! there once idle). Anything else is left as it is, including folders whose repository still
//! exists (recovery may still need them).
//!
//! And never one of an internal copy of a local folder project, which is told in the log instead: such a copy goes, or
//! has another name for a while, because the user removes it, and what a member had not committed was shown to them as
//! something that stays (`local::unmerged`). That nobody names it any more proves only that the records are gone.

use std::path::{Path, PathBuf};

use rusqlite::Connection;

use crate::error::ApiError;
use crate::local;

pub const PREFIX: &str = "agentoffice-run-";

/// Managed run records (`orchestration_run:*` in `app_settings`) that mention a candidate folder,
/// and the quarantine list when it does: a folder named in any of them is never swept.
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

/// The Git folder that is gone, of an orphan: the folder `dir` (a direct entry of the temp folder).
fn orphan(dir: &Path, owner: Option<u32>, references: &[String]) -> Option<PathBuf> {
    let name = dir.file_name().and_then(|n| n.to_str())?;
    if !name.starts_with(PREFIX) || name.len() <= PREFIX.len() {
        return None;
    }
    let meta = std::fs::symlink_metadata(dir).ok()?;
    if !meta.is_dir() || !owned_by(&meta, owner) {
        return None;
    }
    if references.iter().any(|r| r.contains(name)) {
        return None;
    }
    common_dir(&dir.join("checkout")).filter(|git| std::fs::symlink_metadata(git).is_err())
}

#[derive(Debug, Default, PartialEq)]
pub struct Swept {
    pub removed: Vec<PathBuf>,
    /// Orphans of an internal copy: left where they are.
    pub kept: Vec<PathBuf>,
}

/// Removes the orphaned candidate folders in `temp`, but for those of internal copies.
pub fn sweep(temp: &Path, owner: Option<u32>, references: &[String]) -> Swept {
    let mut swept = Swept::default();
    let Ok(entries) = std::fs::read_dir(temp) else { return swept };
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(git) = orphan(&path, owner, references) else { continue };
        if local::is_git_of_a_copy(&git) {
            swept.kept.push(path);
        } else if std::fs::remove_dir_all(&path).is_ok() {
            swept.removed.push(path);
        }
    }
    swept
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
    fn only_unreferenced_candidates_of_deleted_repositories_are_removed() {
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

        let swept = sweep(&temp, owner, &references);
        assert_eq!(swept, Swept { removed: vec![orphaned.clone()], kept: vec![] });
        assert!(!orphaned.exists());
        for kept in [&live, &named, &other, &odd, &empty] {
            assert!(kept.exists(), "{} is kept", kept.display());
        }
        // A folder owned by someone else is never touched.
        let foreign = candidate(&temp, "agentoffice-run-aaaa0007", &gone.to_string_lossy());
        if cfg!(unix) {
            assert_eq!(sweep(&temp, owner.map(|u| u + 1), &references), Swept::default());
            assert!(foreign.exists());
        }
        let _ = std::fs::remove_dir_all(&temp);
    }

    #[cfg(unix)]
    #[test]
    fn a_link_named_like_a_candidate_is_not_followed() {
        let temp = util::test_dir("orphans-link");
        let target = candidate(&temp, "target", &temp.join("gone/.git/worktrees/checkout").to_string_lossy());
        let outside = temp.join("outside");
        std::fs::create_dir(&outside).unwrap();
        std::os::unix::fs::symlink(&target, outside.join("agentoffice-run-bbbb0001")).unwrap();
        assert_eq!(sweep(&outside, owner_of(&temp), &[]), Swept::default());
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
    fn a_quarantined_candidate_is_not_swept() {
        let temp = util::test_dir("orphans-quarantine");
        let conn = crate::db::open_database(&temp).unwrap().conn;
        let gone = temp.join("deleted/.git/worktrees/checkout");
        let kept = candidate(&temp, "agentoffice-run-cccc0001", &gone.to_string_lossy());
        let swept = candidate(&temp, "agentoffice-run-cccc0002", &gone.to_string_lossy());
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
        assert_eq!(sweep(&temp, owner_of(&temp), &references).removed, vec![swept.clone()]);
        assert!(kept.join("checkout/src/a.ts").exists());
        assert!(!swept.exists());
        drop(conn);
        let _ = std::fs::remove_dir_all(&temp);
    }
}
