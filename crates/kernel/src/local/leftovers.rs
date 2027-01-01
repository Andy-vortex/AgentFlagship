//! `/api/local-projects/leftovers`: the copies without a project (`cleanup`), for the settings: which are there, since
//! when and what was found in them, what was deleted, and the user's own decision to delete one.

use std::collections::{BTreeSet, HashMap};

use axum::Router;
use axum::extract::{Path as UrlPath, Query, State};
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::{delete, get};
use rusqlite::TransactionBehavior;
use serde_json::{Value, json};

use super::check::{self, Check, Place};
use super::cleanup::{self, Name};
use super::notes::{self, State as Now};
use super::publish::blocking;
use super::removal::{self, Job, Outcome, Why};
use super::{lock, watch};
use crate::error::{ApiError, ApiResult};
use crate::server::{Shared, json_response, to_the_end};
use crate::{logging, util};

pub(super) fn routes(router: Router<Shared>) -> Router<Shared> {
    router.route("/api/local-projects/leftovers", get(list)).route("/api/local-projects/leftovers/{name}", delete(remove))
}

/// `GET /api/local-projects/leftovers` → `LocalLeftovers`. Which folders are there is looked at now; what is in them is
/// what the last look, at a start or for the user, found.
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
            let whole = found.contains(&name.as_whole());
            // It was to be deleted and was not, and is all there under this name.
            let renamed = name.is_going() && notes.moved.contains(&name.id) && notes.begun(&name.id).is_none();
            let note = notes.copies.get(&name.text()).or_else(|| notes.copies.get(&name.as_whole().text()).filter(|_| renamed));
            let begun = notes.begun(&name.id).filter(|_| name.is_going());
            // Of a project that has no other copy it is still the copy, or the rest of it.
            let of_a_project = owned.contains(name) && (!name.is_going() || !whole && (renamed || begun.is_some_and(|one| one.project)));
            // One that is being looked through for the last time is not left over.
            let being_deleted = renamed && watch::is_open(&state.data_dir, &name.id);
            if of_a_project || being_deleted || unsure && note.is_none() {
                return None;
            }
            let why = if renamed { Some(removal::renamed(&state.data_dir, name)) } else { note.and_then(|note| note.why.clone()) };
            let now = match note.map_or(Now::Unchecked, |note| note.state) {
                _ if renamed => Now::Renamed,
                // Also after the user had a look at what is left.
                _ if begun.is_some() => Now::Half,
                now => now,
            };
            Some(json!({
                "name": name.text(),
                "path": name.path(&state.data_dir).to_string_lossy(),
                "state": now,
                "since": note.map(|note| note.since),
                "why": why,
                "found": note.map(|note| note.found.as_slice()).unwrap_or_default(),
                "files": note.and_then(|note| note.files),
                "bytes": note.and_then(|note| note.bytes),
                "checkedAt": note.and_then(|note| note.checked_at),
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

/// The answer to everyone who has not agreed to exactly this: what was found, and its digest. `seen`: what they sent.
pub(super) fn to_agree(check: &Check, seen: &str) -> ApiError {
    let changed = !seen.is_empty();
    let first = if changed {
        "还没有删：这一份和你刚才看到的不一样了，请重新看一遍"
    } else {
        "还没有删，请先看清楚"
    };
    let found = match check.found.len() {
        0 => "没有查到只在这一份里才有的东西".to_string(),
        n => format!("里面查到 {n} 类别处可能没有的东西，删掉就找不回来了"),
    };
    ApiError::conflict(format!("{first}。{found}。"), Some("LOCAL_PROJECT_UNMERGED")).with("check", check.json(changed))
}

/// `DELETE /api/local-projects/leftovers/{name}?seen=` → `{ ok }`: the user does not want this copy. Refused with what is
/// in it until `seen` is the digest of that.
async fn remove(
    State(state): State<Shared>,
    UrlPath(name): UrlPath<String>,
    Query(query): Query<HashMap<String, String>>,
) -> ApiResult<Response> {
    let seen = query.get("seen").cloned().unwrap_or_default();
    to_the_end(let_go(state, name, seen)).await?
}

/// The user stopped the look before anything was deleted.
pub(super) fn stopped() -> ApiError {
    ApiError::conflict("已取消，这次什么都没有动", Some("LOCAL_PROJECT_CANCELLED"))
}

fn held(why: Why) -> ApiError {
    let error = ApiError::conflict(format!("这一份现在不能删：{}。这次一个文件都没删。", why.said), Some("LOCAL_PROJECT_IN_USE"));
    if why.detail.is_empty() { error } else { error.with("details", why.detail) }
}

async fn let_go(state: Shared, name: String, seen: String) -> ApiResult<Response> {
    let gone = || ApiError::not_found("这一份已经不在了", Some("LOCAL_PROJECT_NOT_FOUND"));
    let busy = || held(Why::new("正在查它或者删它", ""));
    let name = Name::parse(&name).ok_or_else(gone)?;
    // It has another name for a while, which does not mean that it is gone.
    if watch::is_open(&state.data_dir, &name.id) {
        return Err(busy());
    }
    let (data, id) = (state.data_dir.clone(), name.id.clone());
    let (found, begun) = blocking(move || (cleanup::look(&data), removal::begun(&data, &id))).await.map_err(ApiError::internal)?;
    let found = found.map_err(|e| ApiError::internal(e.to_string()))?;
    if !found.contains(&name) {
        return Err(gone());
    }
    let begun = if name.is_going() { begun.map_err(held)? } else { None };
    let is_rest = begun.is_some_and(|one| one.project) && !found.contains(&name.as_whole());
    let watch = watch::open(&state, &name.id).ok_or_else(busy)?;
    let _held = cleanup::hold(&state.data_dir, &name.id).map_err(held)?;
    let reader = lock::no_readers(&state.data_dir, &name.id).map_err(|e| held(Why::new("没法确认有没有人在读它", e)))?;
    let _alone = reader.ok_or_else(|| held(Why::new("有程序正在读它，比如正在规划或整理对话", "")))?;
    let no_cli = lock::try_no_cli(&state.data_dir, &name.id).map_err(|e| held(Why::new("没法确认有没有主控命令行在读它", e)))?;
    let _no_cli = no_cli.ok_or_else(|| held(Why::new("主控命令行正在读它，请等它结束后再试", "")))?;
    let this = BTreeSet::from([name.clone()]);
    let owned = cleanup::owned(&state.db, &this, TransactionBehavior::Immediate);
    let owned = !owned.await.map_err(|why| held(Why::new("没法确认它有没有项目", why)))?.is_empty();
    let (data, this) = (state.data_dir.clone(), name.clone());
    let renamed = blocking(move || removal::is_renamed(&data, &this)).await.map_err(ApiError::internal)?;
    let renamed = renamed.map_err(|e| held(Why::new("读不到以前的删除记录", e)))?;
    if owned && (!name.is_going() || renamed || is_rest) {
        return Err(held(Why::new("它有项目在用，请在那个项目里移除", "")));
    }
    let now = util::now_ms();
    let job = Job { data_dir: &state.data_dir, db: &state.db, name: &name, project: None, now, watch: &watch, remove: cleanup::delete };
    // What is left of one the user agreed to before is asked about like any other.
    let check = check::look(&state.db, Place::of(&state.data_dir, &name), None, &watch).await.ok_or_else(stopped)?;
    cleanup::record(&state.data_dir, &name, now, &check).await;
    if let Some(why) = check.blocked() {
        return Err(held(why));
    }
    if check.digest() != seen {
        return Err(to_agree(&check, &seen));
    }
    match job.carry_out(&seen, async || Ok(())).await {
        Outcome::Gone => {
            logging::info("LOCAL", "用户删除了没有项目在用的内部副本", json!({ "copy": name.text() }));
            if !owned {
                lock::forget_project(&state.data_dir, &name.id);
            }
            Ok(json_response(StatusCode::OK, json!({ "ok": true })))
        }
        Outcome::Differs(check) => {
            cleanup::record(&state.data_dir, &name, now, &check).await;
            Err(to_agree(&check, &seen))
        }
        Outcome::Half(why) => {
            cleanup::write_down(&state.data_dir, &name.as_going(), now, Now::Half, Some(&why)).await;
            let said = "这一份没有删干净，还剩下一部分。程序不会自己接着删，要删请再点一次删除，看过剩下的再确认";
            Err(ApiError::conflict(said, Some("LOCAL_PROJECT_DELETE_FAILED")).with("details", why))
        }
        Outcome::Held(why) => Err(held(why)),
        Outcome::Cancelled => Err(stopped()),
    }
}

#[cfg(test)]
#[path = "leftovers_tests.rs"]
mod tests;
