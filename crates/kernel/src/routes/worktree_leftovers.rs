//! Endpoints for viewing, inspecting, deleting, and striking out leftover member work trees
//! (`GET /api/worktree-leftovers`, `POST /api/worktree-leftovers/inspect`, `POST /api/worktree-leftovers/remove`,
//! `POST /api/worktree-leftovers/strike-out`).
//!
//! `GET` triggers no scan, does not modify the leftover list, and touches no leftover folders or registrations;
//! the only disk side effect is that checking `under_way` via [`crate::worktree::list::List::under_way`]
//! removes stale, unlocked `<run>.lock` files. Checking `not_removable_here` performs at most one
//! `symlink_metadata` read when an entry sits directly under `<data>/worktrees/`.
//! `POST /inspect` reads only through [`crate::worktree::leftovers::look`]: the kernel itself never renames,
//! deletes, or writes any files, though the read-only git queries it runs may cause git to rewrite that work
//! tree's registration `gitdir` file with the same content; it runs cancellably without `to_the_end`.
//! `POST /remove` requires a 64-hex `seen` digest via [`Confirmed::to_what_was_seen`], always builds its
//! [`crate::worktree::leftovers::Item`] from the list entry, and runs through [`to_the_end`].
//! `POST /strike-out` uses [`ConfirmedStrikeOut::now`] (which cannot be passed to deletion), looks up the entry
//! in the list, passes the entry's own `path` to [`Worktrees::strike_out`], and runs through [`to_the_end`].

use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};

use axum::body::Body;
use axum::extract::State;
use axum::http::HeaderMap;
use axum::response::Response;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::confirmed::{Confirmed, ConfirmedStrikeOut};
use super::ok;
use crate::error::{ApiError, ApiResult};
use crate::server::{JSON_BODY_LIMIT, Shared, parse_json, read_body, to_the_end};
use crate::worktree::Worktrees;
use crate::worktree::leftovers::{self, Report, own_key};
use crate::worktree::list::{Leftover, Listed, State as LeftoverState};
use crate::worktree_quarantine::{Managed, QuarantineStatus};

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
    quarantined: Option<bool>,
    kind: &'static str,
    not_removable_here: Option<&'static str>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct WorktreeLeftoverReportView {
    lost: Vec<String>,
    stays: Vec<String>,
    unclear: Vec<String>,
    seen: Option<String>,
    nothing: bool,
    files: Option<usize>,
    bytes: Option<u64>,
}

impl From<Report> for WorktreeLeftoverReportView {
    fn from(report: Report) -> Self {
        let nothing = report.nothing();
        Self {
            lost: report.lost,
            stays: report.stays,
            unclear: report.unclear,
            seen: report.seen,
            nothing,
            files: report.files,
            bytes: report.bytes,
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct InspectRequest {
    path: Option<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct InspectResponse {
    entry: WorktreeLeftoverView,
    report: WorktreeLeftoverReportView,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RemoveRequest {
    path: Option<String>,
    seen: Option<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct RemoveResponse {
    ok: bool,
    rest: Option<String>,
    entry: Option<WorktreeLeftoverView>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct StrikeOutRequest {
    path: Option<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct StrikeOutResponse {
    ok: bool,
    rest: Option<String>,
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

fn listed_entries(listed: Listed) -> Vec<Leftover> {
    match listed {
        Listed::NotYet { entries } | Listed::NotUpdated { entries, .. } | Listed::Done { entries, .. } => entries,
    }
}

type RawEntry = (Leftover, bool, &'static str, Option<&'static str>);

struct Snapshot {
    checked: &'static str,
    checked_at: Option<i64>,
    why: Option<String>,
    nothing: bool,
    list_path: String,
    broken_files: Vec<String>,
    broken_error: Option<String>,
    entries: Vec<RawEntry>,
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
            let not_removable_here = worktrees.not_removable_here(one.place());
            (one, under_way, kind, not_removable_here)
        })
        .collect();
    Snapshot { checked, checked_at, why, nothing, list_path, broken_files, broken_error, entries }
}

/// Looks up one entry in the current leftover list by [`own_key`] without touching the requested path on disk.
fn find_in_list(data_dir: &Path, path: &Path) -> Option<RawEntry> {
    let worktrees = Worktrees::new(data_dir);
    let list = worktrees.list_of_leftovers();
    let key = own_key(path);
    let one = listed_entries(list.read()).into_iter().find(|entry| own_key(&entry.path) == key)?;
    let under_way = list.under_way(&one);
    let kind = kind_of(&worktrees, &one.path);
    let not_removable_here = worktrees.not_removable_here(one.place());
    Some((one, under_way, kind, not_removable_here))
}

async fn build_entry_views(state: &Shared, raw_entries: Vec<RawEntry>) -> Vec<WorktreeLeftoverView> {
    let mut session_ids: Vec<String> = raw_entries.iter().filter_map(|(one, _, _, _)| one.session.clone()).collect();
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
    let mut entries = Vec::with_capacity(raw_entries.len());
    for (one, under_way, kind, not_removable_here) in raw_entries {
        let quarantined = match worktrees.quarantine_status(&one.path).await {
            QuarantineStatus::Quarantined => Some(true),
            QuarantineStatus::NotQuarantined => Some(false),
            QuarantineStatus::Unreadable(_) => None,
        };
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
            not_removable_here,
        });
    }
    entries
}

async fn entry_view(state: &Shared, raw: RawEntry) -> WorktreeLeftoverView {
    build_entry_views(state, vec![raw]).await.pop().expect("single entry view")
}

fn require_path(raw: Option<String>) -> ApiResult<PathBuf> {
    let text =
        raw.filter(|p| !p.trim().is_empty()).ok_or_else(|| ApiError::bad_request("缺少残留条目路径", "WORKTREE_LEFTOVER_INVALID"))?;
    Ok(PathBuf::from(text))
}

fn not_found() -> ApiError {
    ApiError::not_found("清单里没有这一条", Some("WORKTREE_LEFTOVER_NOT_FOUND"))
}

pub(super) async fn list(State(state): State<Shared>) -> ApiResult<Response> {
    let data_dir: PathBuf = state.data_dir.clone();
    let snapshot = tokio::task::spawn_blocking(move || read_snapshot(&data_dir)).await.map_err(|e| ApiError::internal(e.to_string()))?;
    let entries = build_entry_views(&state, snapshot.entries).await;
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

pub(super) async fn inspect(State(state): State<Shared>, headers: HeaderMap, body: Body) -> ApiResult<Response> {
    let bytes = read_body(&headers, body, JSON_BODY_LIMIT).await?;
    let request: InspectRequest = parse_json(&bytes, "残留条目参数无效", "WORKTREE_LEFTOVER_INVALID")?;
    let req_path = require_path(request.path)?;

    let data_dir = state.data_dir.clone();
    let found =
        tokio::task::spawn_blocking(move || find_in_list(&data_dir, &req_path)).await.map_err(|e| ApiError::internal(e.to_string()))?;
    let (one, under_way, kind, not_removable_here) = found.ok_or_else(not_found)?;
    if under_way {
        return Err(ApiError::conflict("已经在删它了，等删完再看", Some("WORKTREE_LEFTOVER_BUSY")));
    }

    let item = one.item();
    let report = leftovers::look(&item).await;
    let entry = entry_view(&state, (one, under_way, kind, not_removable_here)).await;
    let body = InspectResponse { entry, report: WorktreeLeftoverReportView::from(report) };
    ok(serde_json::to_value(body).map_err(|e| ApiError::internal(e.to_string()))?)
}

pub(super) async fn remove(State(state): State<Shared>, headers: HeaderMap, body: Body) -> ApiResult<Response> {
    let bytes = read_body(&headers, body, JSON_BODY_LIMIT).await?;
    let request: RemoveRequest = parse_json(&bytes, "残留条目参数无效", "WORKTREE_LEFTOVER_INVALID")?;
    let req_path = require_path(request.path)?;

    let data_dir = state.data_dir.clone();
    let found =
        tokio::task::spawn_blocking(move || find_in_list(&data_dir, &req_path)).await.map_err(|e| ApiError::internal(e.to_string()))?;
    let (one, _, _, _) = found.ok_or_else(not_found)?;

    let seen = request.seen.as_deref().unwrap_or("");
    let yes = Confirmed::to_what_was_seen(seen)
        .ok_or_else(|| ApiError::bad_request("请先查看里面的内容，再确认删除", "WORKTREE_LEFTOVER_SEEN_REQUIRED"))?;

    to_the_end(remove_entry(state, one, yes)).await?
}

async fn remove_entry(state: Shared, one: Leftover, yes: Confirmed) -> ApiResult<Response> {
    let item = one.item();
    let worktrees = Worktrees::new(&state.data_dir);
    let outcome = worktrees.remove(&item, &yes).await;

    let data_dir = state.data_dir.clone();
    let entry_path = one.path.clone();
    let refreshed =
        tokio::task::spawn_blocking(move || find_in_list(&data_dir, &entry_path)).await.map_err(|e| ApiError::internal(e.to_string()))?;
    let entry = match refreshed {
        Some(raw) => Some(entry_view(&state, raw).await),
        None => None,
    };

    match outcome {
        Ok(rest) => {
            let body = RemoveResponse { ok: true, rest, entry };
            ok(serde_json::to_value(body).map_err(|e| ApiError::internal(e.to_string()))?)
        }
        Err(why) => {
            let entry_value = match entry {
                Some(view) => serde_json::to_value(view).map_err(|e| ApiError::internal(e.to_string()))?,
                None => Value::Null,
            };
            Err(ApiError::conflict(why, Some("WORKTREE_LEFTOVER_NOT_REMOVED")).with("entry", entry_value))
        }
    }
}

pub(super) async fn strike_out(State(state): State<Shared>, headers: HeaderMap, body: Body) -> ApiResult<Response> {
    let bytes = read_body(&headers, body, JSON_BODY_LIMIT).await?;
    let request: StrikeOutRequest = parse_json(&bytes, "残留条目参数无效", "WORKTREE_LEFTOVER_INVALID")?;
    let req_path = require_path(request.path)?;

    let data_dir = state.data_dir.clone();
    let found =
        tokio::task::spawn_blocking(move || find_in_list(&data_dir, &req_path)).await.map_err(|e| ApiError::internal(e.to_string()))?;
    let (one, _, _, _) = found.ok_or_else(not_found)?;
    let yes = ConfirmedStrikeOut::now();

    to_the_end(strike_out_entry(state, one, yes)).await?
}

async fn strike_out_entry(state: Shared, one: Leftover, yes: ConfirmedStrikeOut) -> ApiResult<Response> {
    let worktrees = Worktrees::new(&state.data_dir);
    let entry_path = one.path.clone();
    match worktrees.strike_out(&entry_path, &yes).await {
        Ok(rest) => {
            let body = StrikeOutResponse { ok: true, rest };
            ok(serde_json::to_value(body).map_err(|e| ApiError::internal(e.to_string()))?)
        }
        Err(why) => {
            let data_dir = state.data_dir.clone();
            let refreshed = tokio::task::spawn_blocking(move || find_in_list(&data_dir, &entry_path))
                .await
                .map_err(|e| ApiError::internal(e.to_string()))?;
            let Some(raw) = refreshed else {
                return Err(not_found());
            };
            let view = entry_view(&state, raw).await;
            let entry_value = serde_json::to_value(view).map_err(|e| ApiError::internal(e.to_string()))?;
            Err(ApiError::conflict(why, Some("WORKTREE_LEFTOVER_NOT_STRUCK")).with("entry", entry_value))
        }
    }
}

#[cfg(test)]
#[path = "worktree_leftovers_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "worktree_leftovers_action_tests.rs"]
mod action_tests;

#[cfg(test)]
#[path = "worktree_leftovers_strike_out_tests.rs"]
mod strike_out_tests;
