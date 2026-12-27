//! Folders that are not Git repositories, opened as projects through an internal copy (a private
//! Git repository under `<data>/local/<id>/mirror`). This module holds the registry
//! (`local_projects`, schema version 8; `local_size_consents` and `local_sync_commits`, version 11) and the one mapping from a user's folder to the folder
//! Git commands run in, the `/api/local-projects` routes and the jobs behind them. The orchestrator
//! reaches it through `work`.

mod away;
mod check;
pub mod cleanup;
pub mod drift;
mod files;
pub mod jobs;
pub(crate) mod journal;
mod leftovers;
pub mod lock;
pub mod mirror;
mod mirror_config;
mod notes;
pub mod publish;
mod receipt;
pub mod registry;
mod removal;
pub mod routes;
mod rules;
pub mod scan;
pub mod settle;
mod strays;
mod tidy;
pub mod undo;
mod unmerged;
mod view;
pub mod volume;
mod watch;
pub mod work;
pub(crate) mod writeback;

#[cfg(test)]
mod deletion_tests;
#[cfg(test)]
mod removal_tests;
#[cfg(test)]
mod small_model_tests;
#[cfg(test)]
mod tests;

use std::path::{Path, PathBuf};

use rusqlite::Connection;

use registry::LocalProject;
pub use routes::kind_name;

#[derive(Debug, Clone, PartialEq)]
pub enum ProjectKind {
    /// At or under a folder with `.git`; the existing Git path, unchanged.
    Git { marker: PathBuf },
    /// A registered local folder project.
    LocalFolder(Box<LocalProject>),
    /// Neither: not a Git work tree and not registered.
    Unregistered,
}

/// Git first: a path inside a Git work tree is a Git project even when a row for it exists.
///
/// But for a folder that was registered and whose place now leads to another one through a link: that is
/// still the project the user means, and `registry::in_place` keeps everyone out of it. Taken for what the
/// link leads to, members would work in a folder nobody agreed to.
pub fn classify(conn: &Connection, user_path: &Path) -> rusqlite::Result<ProjectKind> {
    if !registry::in_place(user_path)
        && let Some(project) = registry::list(conn)?.into_iter().find(|p| registry::is_root(user_path, &p.root_path))
    {
        return Ok(ProjectKind::LocalFolder(Box::new(project)));
    }
    if let Some(marker) = registry::git_marker(user_path) {
        return Ok(ProjectKind::Git { marker });
    }
    if let Some(project) = registry::find(conn, user_path)? {
        return Ok(ProjectKind::LocalFolder(Box::new(project)));
    }
    Ok(ProjectKind::Unregistered)
}

/// Whether `git` is, or by its name was, the Git folder of an internal copy: `<data>/local/<id>/mirror/.git`, also while
/// the copy has the name it has during its deletion. Which data folder it is does not matter: any of them is ours.
pub fn is_git_of_a_copy(git: &Path) -> bool {
    let names: Vec<_> = git.iter().rev().take(4).map(|name| name.to_str().unwrap_or_default()).collect();
    matches!(names[..], [".git", mirror::MIRROR_DIR, copy, "local"] if cleanup::Name::parse(copy).is_some())
}

/// The only mapping from a user's folder to the folder Git commands run in: a registered local
/// folder maps to its mirror; everything else (Git projects included) comes back exactly as given.
pub fn git_workspace(conn: &Connection, user_path: &Path) -> rusqlite::Result<PathBuf> {
    match classify(conn, user_path)? {
        ProjectKind::LocalFolder(project) => Ok(project.mirror_path),
        ProjectKind::Git { .. } | ProjectKind::Unregistered => Ok(user_path.to_path_buf()),
    }
}
