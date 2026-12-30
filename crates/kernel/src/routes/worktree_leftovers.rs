//! Endpoint for viewing leftover member work trees (`GET /api/worktree-leftovers`).
//! Triggers no scan, does not modify the leftover list, and touches no leftover folders or registrations;
//! the only disk side effect is that checking `under_way` via [`crate::worktree::list::List::under_way`]
//! removes stale, unlocked `<run>.lock` files.

use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};

use axum::extract::State;
use axum::response::Response;
use serde::Serialize;

use super::ok;
use crate::error::{ApiError, ApiResult};
use crate::server::Shared;
use crate::worktree::Worktrees;
use crate::worktree::list::{Leftover, Listed, State as LeftoverState};
use crate::worktree_quarantine::Managed;

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct WorktreeLeftoversResponse {
    checked: &'static str,
    checked_at: Option<i64>,
    why: Option<String>,
    nothing: bool,
    list_path: String,
    broken_files: Vec<String>,
    broken_error: Option<String>,
    entries: Vec<WorktreeLeftoverView>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct WorktreeLeftoverView {
    path: String,
    place: String,
    now_at: Option<String>,
    session: Option<String>,
    session_title: Option<String>,
    thread: Option<String>,
    repository: Option<String>,
    why: String,
    found_at: i64,
    state: LeftoverState,
    note: Option<String>,
    confirmed_at: Option<i64>,
    touched: bool,
    still_registered: bool,
    still_over: bool,
    under_way: bool,
    quarantined: bool,
    kind: &'static str,
}

fn path_text(path: impl AsRef<Path>) -> String {
    path.as_ref().to_string_lossy().into_owned()
}

fn kind_of(worktrees: &Worktrees, path: &Path) -> &'static str {
    match worktrees.managed(path) {
        Some(Managed::Worktree) => "member",
        Some(Managed::Candidate) => "candidate",
        None => "stray",
    }
}

struct Snapshot {
    checked: &'static str,
    checked_at: Option<i64>,
    why: Option<String>,
    nothing: bool,
    list_path: String,
    broken_files: Vec<String>,
    broken_error: Option<String>,
    entries: Vec<(Leftover, bool, &'static str)>,
}

fn read_snapshot(data_dir: &Path) -> Snapshot {
    let worktrees = Worktrees::new(data_dir);
    let list = worktrees.list_of_leftovers();
    let listed = list.read();
    let nothing = listed.nothing();
    let list_path = path_text(list.path());
    let (broken_files, broken_error) = match list.aside() {
        Ok(all) => (all.into_iter().map(path_text).collect(), None),
        Err(e) if e.kind() == io::ErrorKind::NotFound => (Vec::new(), None),
        Err(e) => (Vec::new(), Some(e.to_string())),
    };
    let (checked, checked_at, why, raw_entries) = match listed {
        Listed::NotYet { entries } => ("not-yet", None, None, entries),
        Listed::NotUpdated { why, entries } => ("not-updated", None, Some(why), entries),
        Listed::Done { at, entries } => ("done", Some(at), None, entries),
    };
    let entries = raw_entries
        .into_iter()
        .map(|one| {
            let under_way = list.under_way(&one);
            let kind = kind_of(&worktrees, &one.path);
            (one, under_way, kind)
        })
        .collect();
    Snapshot { checked, checked_at, why, nothing, list_path, broken_files, broken_error, entries }
}

pub(super) async fn list(State(state): State<Shared>) -> ApiResult<Response> {
    let data_dir: PathBuf = state.data_dir.clone();
    let snapshot = tokio::task::spawn_blocking(move || read_snapshot(&data_dir)).await.map_err(|e| ApiError::internal(e.to_string()))?;

    let mut session_ids: Vec<String> = snapshot.entries.iter().filter_map(|(one, _, _)| one.session.clone()).collect();
    session_ids.sort();
    session_ids.dedup();

    let titles: HashMap<String, String> = if session_ids.is_empty() {
        HashMap::new()
    } else {
        state
            .db
            .call(move |conn| {
                let mut map = HashMap::new();
                let mut stmt = conn.prepare("SELECT title FROM sessions WHERE id = ?1")?;
                for id in session_ids {
                    if let Ok(title) = stmt.query_row([&id], |row| row.get::<_, String>(0))
                        && !title.trim().is_empty()
                    {
                        map.insert(id, title);
                    }
                }
                Ok(map)
            })
            .await
            .unwrap_or_default()
    };

    let worktrees = Worktrees::new(&state.data_dir);
    let mut entries = Vec::with_capacity(snapshot.entries.len());
    for (one, under_way, kind) in snapshot.entries {
        let quarantined = worktrees.is_quarantined(&one.path).await;
        let place = path_text(one.place());
        let still_over = one.still_over();
        let session_title = one.session.as_deref().and_then(|id| titles.get(id)).cloned();
        entries.push(WorktreeLeftoverView {
            path: path_text(&one.path),
            place,
            now_at: one.now_at.as_deref().map(path_text),
            session: one.session,
            session_title,
            thread: one.thread,
            repository: one.repository.as_deref().map(path_text),
            why: one.why,
            found_at: one.found_at,
            state: one.state,
            note: one.note,
            confirmed_at: one.confirmed_at,
            touched: one.touched,
            still_registered: one.still_registered,
            still_over,
            under_way,
            quarantined,
            kind,
        });
    }

    let body = WorktreeLeftoversResponse {
        checked: snapshot.checked,
        checked_at: snapshot.checked_at,
        why: snapshot.why,
        nothing: snapshot.nothing,
        list_path: snapshot.list_path,
        broken_files: snapshot.broken_files,
        broken_error: snapshot.broken_error,
        entries,
    };
    ok(serde_json::to_value(body).map_err(|e| ApiError::internal(e.to_string()))?)
}

#[cfg(test)]
#[path = "worktree_leftovers_tests.rs"]
mod tests;
