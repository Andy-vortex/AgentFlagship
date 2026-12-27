//! `/api/local-projects/leftovers`: the copies without a project (`cleanup`), for the settings: which are there and
//! why, what was deleted and why it could be, and the user's own decision to delete one.

use std::collections::{BTreeSet, HashMap};

use axum::Router;
use axum::extract::{Path as UrlPath, Query, State};
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::{delete, get};
use rusqlite::TransactionBehavior;
use serde_json::{Value, json};

use super::cleanup::{self, By, Fate, Name};
use super::notes::{self, State as Now};
use super::publish::blocking;
use crate::error::{ApiError, ApiResult};
use crate::server::{Shared, json_response, to_the_end};
use crate::{logging, util};

const DAY: i64 = 24 * 60 * 60 * 1000;

pub(super) fn routes(router: Router<Shared>) -> Router<Shared> {
    router.route("/api/local-projects/leftovers", get(list)).route("/api/local-projects/leftovers/{name}", delete(remove))
}

/// `GET /api/local-projects/leftovers` → `LocalLeftovers`. Which folders are there is looked at now; why they are is
/// what the last look at a start, or the user's last try, found.
async fn list(State(state): State<Shared>) -> ApiResult<Response> {
    let data = state.data_dir.clone();
    let (found, notes) = blocking(move || (cleanup::look(&data), notes::read(&data))).await.map_err(ApiError::internal)?;
    let mut problem = None;
    let notes = notes.unwrap_or_else(|error| {
        problem = Some(format!("读不到清理记录：{error}"));
        Default::default()
    });
    let found = found.unwrap_or_else(|error| {
        problem = Some(format!("没法查看保存这些副本的位置：{error}"));
        BTreeSet::new()
    });
    let owned = cleanup::owned(&state.db, &found, TransactionBehavior::Deferred).await.unwrap_or_else(|error| {
        problem = Some(error);
        BTreeSet::new()
    });
    // Nobody can say which ones are left over: then only those that were found to be before.
    let unsure = problem.is_some();
    let copies: Vec<Value> = found
        .iter()
        .filter_map(|name| {
            let note = notes.copies.get(&name.text());
            if owned.contains(name) && !name.is_going() || unsure && note.is_none() {
                return None;
            }
            let (now, days) = note.map_or((Now::Waits, 0), |note| (note.state, note.waited / DAY));
            let why = match note {
                Some(note) if now != Now::Waits => note.why.clone(),
                _ => format!("已经 {days} 天没有项目在用它。满 30 天后程序才会检查能不能清理；里面有没有没写回的成果，现在还没查过"),
            };
            let path = name.path(&state.data_dir);
            Some(json!({
                "name": name.text(),
                "path": path.to_string_lossy(),
                "state": now,
                "why": why,
                "bytes": note.and_then(|note| note.bytes),
            }))
        })
        .collect();
    let cleared = notes.cleared.iter().rev().filter(|one| one.done);
    Ok(json_response(
        StatusCode::OK,
        json!({
            "checkedAt": notes.checked_at,
            "problem": problem.or(notes.problem.clone()),
            "copies": copies,
            "cleared": cleared.map(|one| json!({ "path": one.path, "bytes": one.bytes, "why": one.why, "at": one.at })).collect::<Vec<_>>(),
        }),
    ))
}

/// `DELETE /api/local-projects/leftovers/{name}` → `{ ok }`: the user does not want this copy. With something in it, or
/// when that cannot be told, refused until they were told what (`discardUnmerged`).
async fn remove(
    State(state): State<Shared>,
    UrlPath(name): UrlPath<String>,
    Query(query): Query<HashMap<String, String>>,
) -> ApiResult<Response> {
    let given_up = query.get("discardUnmerged").is_some_and(|v| v == "true");
    to_the_end(let_go(state, name, given_up)).await?
}

async fn let_go(state: Shared, name: String, given_up: bool) -> ApiResult<Response> {
    let gone = || ApiError::not_found("这一份已经不在了", Some("LOCAL_PROJECT_NOT_FOUND"));
    let name = Name::parse(&name).ok_or_else(gone)?;
    let data = state.data_dir.clone();
    let found = blocking(move || cleanup::look(&data)).await.map_err(ApiError::internal)?;
    if !found.map_err(|e| ApiError::internal(e.to_string()))?.contains(&name) {
        return Err(gone());
    }
    let fate = cleanup::let_go(&state.data_dir, &state.db, &name, util::now_ms(), By::User { given_up }, cleanup::delete).await;
    if !matches!(fate, Fate::Held(_)) {
        cleanup::record(&state.data_dir, &name, &fate).await;
    }
    match fate {
        Fate::Deleted => {
            logging::info("LOCAL", "用户删除了无主的内部副本", json!({ "copy": name.text(), "givenUp": given_up }));
            Ok(json_response(StatusCode::OK, json!({ "ok": true })))
        }
        Fate::Kept(why) => Err(ApiError::conflict(
            format!("这一份还没删：{why}。现在删除，里面的内容就找不回来了。确定不要了，请再确认一次"),
            Some("LOCAL_PROJECT_UNMERGED"),
        )),
        Fate::Half(why) => Err(ApiError::conflict(
            format!("这一份没有删干净：{why}。下次启动程序时会接着删，你也可以再点一次删除"),
            Some("LOCAL_PROJECT_DELETE_FAILED"),
        )),
        Fate::Held(why) => Err(ApiError::conflict(format!("这一份现在不能删：{why}"), Some("LOCAL_PROJECT_IN_USE"))),
        Fate::Waits(_) => Err(ApiError::internal("a deletion by the user does not wait")),
    }
}

#[cfg(test)]
#[path = "leftovers_tests.rs"]
mod tests;
