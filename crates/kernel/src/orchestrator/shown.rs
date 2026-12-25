//! What a card showed the user, as a digest. The kernel makes it, the UI sends it back untouched with the
//! user's yes, and the kernel makes it again in the transaction that takes the yes: a yes to something else
//! than what holds now is none, and one that does not say what it was given to is none either.
//!
//! A digest has one part for each thing the card tells, so that a refusal can name what changed. To
//! everybody but this file it is a text without a meaning.

use std::path::{Path, PathBuf};

use rusqlite::Connection;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::store;
use crate::error::{ApiError, ApiResult};
use crate::local::volume::{self, Volume};
use crate::local::work::{self, LOCAL_FOLDER};
use crate::local::{ProjectKind, classify, publish};
use crate::server::Shared;
use crate::{repo, util};

/// The yes was given to something that is not so any more.
pub const CHANGED: &str = "SHOWN_CHANGED";
/// The yes does not say what the user was shown.
pub const MISSING: &str = "SHOWN_MISSING";

const PLAN: &[&str] = &["方案和派给谁", "你在卡片上选的成员", "文件夹和写回的说明", "派工的费用和并行设置", "职位限制"];
const WRITE_BACK: &[&str] = &["要写回的成果", "上次写回的情况", "写到哪个文件夹"];

/// The rules behind what a plan card says of cost: which models are chosen, and how many work at once.
const COST: &[&str] = &[
    "enabled",
    "preferFreeForWorkers",
    "fallbackToCheapForWorkers",
    "workerCliOnly",
    "manualFallback",
    "supervisorPreferredModel",
    "maxTokensPerModel",
    "exhaustedThresholdPercent",
    "workerConcurrency",
];

fn digest(parts: &[Value]) -> String {
    let each = parts.iter().map(|part| util::hex(&Sha256::digest(part.to_string().as_bytes()))[..32].to_string());
    each.collect::<Vec<_>>().join("-")
}

/// What the user chose on the card itself, out of `request`: an approval, or the question of a card for its
/// digest, which name it alike. The card tells it above the button, and it can go away under the user's
/// hand: advice read again whose facts have changed clears a choice.
pub fn picked(request: &Value) -> Value {
    let choices = request["dispatchSelection"]["choices"].as_array().into_iter().flatten();
    let choices: Vec<Value> = choices.map(|c| json!([c["taskId"], c["action"], c["member"]])).collect();
    // The stamp of a team covers its template and who gets what (`teams.rs`).
    json!([request["dispatchSelection"]["stamp"], choices, request["teamChoice"]["stamp"], request["editedTasks"]])
}

/// Whether `sent`, which came with the user's yes, is `now`.
fn check(sent: Option<&str>, now: &str, names: &[&str]) -> ApiResult<()> {
    let Some(sent) = sent.filter(|s| !s.is_empty()) else {
        let why = "这次确认没有带上卡片当时显示的内容，什么都没有做。请在卡片上看过说明，再确认一次。";
        return Err(ApiError::conflict(why, Some(MISSING)));
    };
    if sent == now {
        return Ok(());
    }
    let (was, is): (Vec<&str>, Vec<&str>) = (sent.split('-').collect(), now.split('-').collect());
    let changed: Vec<&str> = if was.len() == is.len() {
        names.iter().zip(was.iter().zip(&is)).filter(|(_, (a, b))| a != b).map(|(name, _)| *name).collect()
    } else {
        Vec::new()
    };
    let what = if changed.is_empty() { String::new() } else { format!("（{}）", changed.join("、")) };
    Err(ApiError::conflict(format!("你确认的内容在你看过以后变了{what}，什么都没有做。请看过现在的内容，再确认一次。"), Some(CHANGED)))
}

pub fn is_refusal(error: &ApiError) -> bool {
    error.code.is_some_and(|code| code == CHANGED || code == MISSING)
}

/// The disk of a local folder project; `None` for any other folder. Looked at outside the database
/// thread, which a disk that does not answer must not hold up.
pub async fn disk(state: &Shared, workspace: &str) -> ApiResult<Option<Volume>> {
    if !work::is_local(state, workspace).await {
        return Ok(None);
    }
    let (path, data_dir) = (PathBuf::from(workspace), state.data_dir.clone());
    let looked = tokio::task::spawn_blocking(move || volume::look(&path, &data_dir)).await;
    looked.map(Some).map_err(|e| ApiError::internal(e.to_string()))
}

/// What a plan card tells of the folder: `kind`, `project` and `volume` as `POST /api/local-projects/inspect`
/// answers them. `unsupported`: it is not there or cannot be read, and may still be the user's own.
fn folder(conn: &Connection, workspace: &str, disk: Option<&Volume>) -> ApiResult<Value> {
    let path = Path::new(workspace);
    let (kind, project) = if !std::fs::metadata(path).is_ok_and(|m| m.is_dir()) {
        ("unsupported", Value::Null)
    } else {
        match classify(conn, path)? {
            ProjectKind::Git { .. } => ("git", Value::Null),
            ProjectKind::LocalFolder(row) => (LOCAL_FOLDER, json!({"id": row.id, "path": row.root_path.to_string_lossy()})),
            ProjectKind::Unregistered => (LOCAL_FOLDER, Value::Null),
        }
    };
    let unknown = Volume { file_system: None, write_back: volume::WriteBack::Unknown, free_bytes: None };
    let disk = disk.filter(|_| !project.is_null()).unwrap_or(&unknown);
    Ok(json!({"kind": kind, "project": project, "volume": {"writeBack": disk.write_back.as_str(), "fileSystem": disk.file_system}}))
}

/// The digest of the plan card `card` as it stands now with `picked` chosen on it, and what it is told of its folder and of cost.
fn plan(conn: &Connection, session: &Value, card: &Value, picked: &Value, disk: Option<&Volume>) -> ApiResult<(String, Value, Value)> {
    let workspace = session["workspacePath"].as_str().unwrap_or_default();
    let folder = folder(conn, workspace, disk)?;
    let policy = store::read_policy(conn)?;
    let cost: Vec<&Value> = COST.iter().map(|key| &policy[key]).collect();
    let parts = [
        json!([session["id"], card["id"], card["senderId"], session["supervisorAgentId"], card["content"], card["planPayload"]]),
        picked.clone(),
        json!([workspace, folder]),
        json!(cost),
        // What positions keep a member from is not on the card yet. Its place here is for the card that
        // tells it; while the limits are off it tells nothing and this stays `null`.
        Value::Null,
    ];
    Ok((digest(&parts), folder, json!({"workerConcurrency": policy["workerConcurrency"]})))
}

/// The user's yes to a plan: the digest that came with it, what it chooses, and the disk of the folder now.
pub struct Yes {
    pub sent: Option<String>,
    pub picked: Value,
    pub disk: Option<Volume>,
}

/// Refuses an approval of `card` that was given to anything but what the card says now.
pub fn check_plan(conn: &Connection, session: &Value, card: &Value, yes: &Yes) -> ApiResult<()> {
    check(yes.sent.as_deref(), &plan(conn, session, card, &yes.picked, yes.disk.as_ref())?.0, PLAN)
}

/// `GET /api/sessions/{id}/plan/{planId}/card` → `PlanCardShown`: what the card of a plan that waits for the
/// user has to tell beside the plan itself, and the digest an approval of it brings back. `chosen`: what the
/// user chose on the card, named as the approval names it.
pub async fn plan_card(state: &Shared, session_id: &str, plan_id: &str, message_id: Option<&str>, chosen: &Value) -> ApiResult<Value> {
    let picked = picked(chosen);
    let (sid, pid, mid) = (session_id.to_string(), plan_id.to_string(), message_id.map(str::to_string));
    let session = state.db.call(move |conn| repo::get_session(conn, &sid)).await?.ok_or_else(ApiError::session_not_found)?;
    let disk = disk(state, session["workspacePath"].as_str().unwrap_or_default()).await?;
    let sid = session_id.to_string();
    let (digest, folder, cost) = state
        .db
        .call(move |conn| {
            let session = repo::get_session(conn, &sid)?.ok_or_else(ApiError::session_not_found)?;
            let card = store::plan_card(conn, &sid, &pid, mid.as_deref())?;
            if !store::is_pending_card(&card) {
                return Err(ApiError::conflict("方案不再待确认。", None));
            }
            plan(conn, &session, &card, &picked, disk.as_ref())
        })
        .await?;
    Ok(json!({"digest": digest, "kind": folder["kind"], "project": folder["project"], "volume": folder["volume"],
        "cost": cost, "limits": null}))
}

/// The digest of what the recovery list shows of a result that waits to be written into the user's folder.
pub fn write_back(conn: &Connection, run: &Value) -> ApiResult<String> {
    let workspace = run["workspaceKey"].as_str().unwrap_or_default();
    let project = match classify(conn, Path::new(workspace))? {
        ProjectKind::LocalFolder(row) => json!([row.id, row.root_path.to_string_lossy()]),
        ProjectKind::Git { .. } | ProjectKind::Unregistered => Value::Null,
    };
    let record = if run["writeBack"].is_object() { publish::shown(&run["writeBack"]) } else { Value::Null };
    let result = json!([run["sessionId"], run["runId"], run["revision"], run["goal"], run["candidateBranch"], run["candidateSha"]]);
    Ok(digest(&[result, record, json!([workspace, project])]))
}

/// Refuses a click on "write back" that was given to anything but what holds for `run` now.
pub fn check_write_back(conn: &Connection, run: &Value, sent: Option<&str>) -> ApiResult<()> {
    check(sent, &write_back(conn, run)?, WRITE_BACK)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_refusal_names_the_parts_that_changed() {
        let was = digest(&[json!(1), Value::Null, json!("a"), Value::Null, Value::Null]);
        assert!(check(Some(&was), &was, PLAN).is_ok());
        let said = |sent: Option<&str>, parts: &[Value]| {
            let refused = check(sent, &digest(parts), PLAN).unwrap_err();
            assert_eq!(refused.status, axum::http::StatusCode::CONFLICT);
            (refused.code.unwrap(), refused.message)
        };
        let (code, message) = said(Some(&was), &[json!(1), Value::Null, json!("b"), json!(2), Value::Null]);
        assert_eq!(code, CHANGED);
        assert!(message.contains("（文件夹和写回的说明、派工的费用和并行设置）"), "{message}");
        // Something that is no digest at all changes nothing about the answer.
        assert_eq!(said(Some("x"), &[json!(1)]).0, CHANGED);
        for nothing in [None, Some("")] {
            assert_eq!(said(nothing, &[json!(1)]).0, MISSING);
        }
    }
}
