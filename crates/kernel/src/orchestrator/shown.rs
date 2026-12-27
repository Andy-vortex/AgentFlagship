//! What a card showed the user, as a digest. The kernel makes it, the UI sends it back untouched with the
//! user's yes, and the kernel makes it again in the transaction that takes the yes: a yes to something else
//! than what holds now is none, and one that does not say what it was given to is none either.
//!
//! A digest has one part for each thing the card tells, so that a refusal can name what changed. To
//! everybody but this file it is a text without a meaning.

use std::path::{Path, PathBuf};

use rusqlite::Connection;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use super::lineup::{self, Crew, Next};
use super::{approve, store};
use crate::error::{ApiError, ApiResult};
use crate::local::volume::{self, Volume};
use crate::local::work;
use crate::local::{ProjectKind, classify, kind_name, publish};
use crate::server::{AppState, Shared};
use crate::{repo, util};

/// The yes was given to something that is not so any more.
pub const CHANGED: &str = "SHOWN_CHANGED";
/// The yes does not say what the user was shown.
pub const MISSING: &str = "SHOWN_MISSING";

const PLAN: &[&str] =
    &["方案和派给谁", "你在卡片上选的成员", "文件夹和写回的说明", "派工的费用和并行设置", "职位限制", "谁来做、用什么模型和后备"];
const RESUME: &[&str] = &["接着做的这一轮", "谁来做、用什么模型和后备"];
const REASSIGN: &[&str] = &["要换人的任务", "换成谁、用什么模型"];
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

/// What a plan card tells of the folder: `kind`, `project` and `volume` as the inspection of a local folder
/// answers them. `unsupported`: it is not there or cannot be read, and may still be the user's own.
fn folder(conn: &Connection, workspace: &str, disk: Option<&Volume>) -> ApiResult<Value> {
    let path = Path::new(workspace);
    let (kind, project) = if !std::fs::metadata(path).is_ok_and(|m| m.is_dir()) {
        ("unsupported", Value::Null)
    } else {
        let found = classify(conn, path)?;
        let project = match &found {
            ProjectKind::LocalFolder(row) => json!({"id": row.id, "path": row.root_path.to_string_lossy()}),
            ProjectKind::Git { .. } | ProjectKind::Unregistered => Value::Null,
        };
        (kind_name(&found), project)
    };
    let unknown = Volume { file_system: None, write_back: volume::WriteBack::Unknown, free_bytes: None };
    let disk = disk.filter(|_| !project.is_null()).unwrap_or(&unknown);
    Ok(json!({"kind": kind, "project": project, "volume": {"writeBack": disk.write_back.as_str(), "fileSystem": disk.file_system}}))
}

/// What a plan card tells beside the plan, and the digest of all of it.
struct Told {
    digest: String,
    folder: Value,
    cost: Value,
    /// Who may do each task, in order (`lineup.rs`); `null` while what was chosen on the card does not hold.
    routes: Value,
}

/// What the plan card `card` tells as it stands now with `yes` chosen on it.
fn plan(state: &AppState, conn: &Connection, session: &Value, card: &Value, yes: &Yes) -> ApiResult<Told> {
    let (picked, disk) = (&yes.picked, yes.disk.as_ref());
    let workspace = session["workspacePath"].as_str().unwrap_or_default();
    let folder = folder(conn, workspace, disk)?;
    let policy = store::read_policy(conn)?;
    let cost: Vec<&Value> = COST.iter().map(|key| &policy[key]).collect();
    let supervisor = session["supervisorAgentId"].as_str().unwrap_or("claude");
    let routes = match &yes.tasks {
        Some((tasks, locked)) => {
            Crew::read(state, conn, supervisor, Some(&policy), lineup::asked_by(&card["planPayload"]))?.routes(tasks, locked)
        }
        None => Value::Null,
    };
    let parts = [
        json!([session["id"], card["id"], card["senderId"], session["supervisorAgentId"], card["content"], card["planPayload"]]),
        picked.clone(),
        json!([workspace, folder]),
        json!(cost),
        // What positions keep a member from is not on the card yet. Its place here is for the card that
        // tells it; while the limits are off it tells nothing and this stays `null`.
        Value::Null,
        routes.clone(),
    ];
    Ok(Told { digest: digest(&parts), folder, cost: json!({"workerConcurrency": policy["workerConcurrency"]}), routes })
}

/// The user's yes to a plan: the digest that came with it, what it chooses, and the disk of the folder now.
pub struct Yes {
    pub sent: Option<String>,
    pub picked: Value,
    pub disk: Option<Volume>,
    /// The tasks with whom the user named for them, as the choice comes out; `None` when it does not hold.
    pub tasks: Option<(Vec<Value>, Map<String, Value>)>,
}

/// Refuses an approval of `card` that was given to anything but what the card says now. Answers who may do
/// each task by it.
pub fn check_plan(state: &AppState, conn: &Connection, session: &Value, card: &Value, yes: &Yes) -> ApiResult<Value> {
    let now = plan(state, conn, session, card, yes)?;
    check(yes.sent.as_deref(), &now.digest, PLAN)?;
    // A yes to nobody would leave the task waiting for ever.
    let tasks = yes.tasks.as_ref().map_or(&[][..], |(tasks, _)| tasks.as_slice());
    if let Some(task) = lineup::nobody_for(tasks, &now.routes) {
        let title = task["title"].as_str().unwrap_or_default();
        let why = format!("没有派工：现在没有能做“{title}”的成员和模型。请换一个成员，或检查成员、额度和设置后再确认。");
        return Err(ApiError::conflict(why, None));
    }
    Ok(now.routes)
}

/// `GET /api/sessions/{id}/plan/{planId}/card` → `PlanCardShown`: what the card of a plan that waits for the
/// user has to tell beside the plan itself, and the digest an approval of it brings back. `chosen`: what the
/// user chose on the card, named as the approval names it.
pub async fn plan_card(state: &Shared, session_id: &str, plan_id: &str, message_id: Option<&str>, chosen: &Value) -> ApiResult<Value> {
    let picked = picked(chosen);
    let tasks = chosen_tasks(state, session_id, plan_id, message_id, chosen).await;
    let (sid, pid, mid) = (session_id.to_string(), plan_id.to_string(), message_id.map(str::to_string));
    let session = state.db.call(move |conn| repo::get_session(conn, &sid)).await?.ok_or_else(ApiError::session_not_found)?;
    let disk = disk(state, session["workspacePath"].as_str().unwrap_or_default()).await?;
    let (sid, st) = (session_id.to_string(), state.clone());
    let yes = Yes { sent: None, picked, disk, tasks };
    let told = state
        .db
        .call(move |conn| {
            let session = repo::get_session(conn, &sid)?.ok_or_else(ApiError::session_not_found)?;
            let card = store::plan_card(conn, &sid, &pid, mid.as_deref())?;
            if !store::is_pending_card(&card) {
                return Err(ApiError::conflict("方案不再待确认。", None));
            }
            plan(&st, conn, &session, &card, &yes)
        })
        .await?;
    let folder = &told.folder;
    Ok(json!({"digest": told.digest, "kind": folder["kind"], "project": folder["project"], "volume": folder["volume"],
        "cost": told.cost, "limits": null, "routes": told.routes}))
}

/// The tasks of the card with what the user chose on it; `None` when that does not hold (any more).
async fn chosen_tasks(
    state: &Shared,
    session_id: &str,
    plan_id: &str,
    message_id: Option<&str>,
    chosen: &Value,
) -> Option<(Vec<Value>, Map<String, Value>)> {
    let (sid, pid, mid) = (session_id.to_string(), plan_id.to_string(), message_id.map(str::to_string));
    let card = state.db.call(move |conn| store::plan_card(conn, &sid, &pid, mid.as_deref())).await.ok()?;
    let made = approve::choice(state, session_id, &card["planPayload"], chosen, true).await.ok()?;
    Some((made.tasks, made.locked))
}

fn resume_parts(run: &Value, lists: &[(String, Next)]) -> [Value; 2] {
    let lists: Vec<Value> = lists.iter().map(|(id, next)| json!([id, next.changed, next.entries])).collect();
    [json!([run["sessionId"], run["runId"], run["goal"], run["candidateSha"]]), json!(lists)]
}

/// The digest of what the recovery list shows of a run that can go on: who would do what.
pub fn resume(run: &Value, lists: &[(String, Next)]) -> String {
    digest(&resume_parts(run, lists))
}

/// Refuses "go on" that was given to anything but what `run` would go on with now.
pub fn check_resume(run: &Value, lists: &[(String, Next)], sent: Option<&str>) -> ApiResult<()> {
    check(sent, &resume(run, lists), RESUME)
}

/// The digest of one member the recovery list offers for `task`.
pub fn reassign(run: &Value, task: &str, member: &str, entries: &[Value]) -> String {
    digest(&[json!([run["sessionId"], run["runId"], task]), json!([member, entries])])
}

pub fn check_reassign(run: &Value, task: &str, member: &str, entries: &[Value], sent: Option<&str>) -> ApiResult<()> {
    check(sent, &reassign(run, task, member, entries), REASSIGN)
}

/// The digest of what the recovery list shows of a result that waits to be written into the user's folder.
pub fn write_back(conn: &Connection, run: &Value) -> ApiResult<String> {
    let workspace = run["workspaceKey"].as_str().unwrap_or_default();
    let project = match classify(conn, Path::new(workspace))? {
        ProjectKind::LocalFolder(row) => json!([row.id, row.root_path.to_string_lossy()]),
        ProjectKind::Git { .. } | ProjectKind::Unregistered => Value::Null,
    };
    let record = if run["writeBack"].is_object() { publish::shown(&run["writeBack"]) } else { Value::Null };
    let mut result = json!([run["sessionId"], run["runId"], run["goal"], run["candidateBranch"], run["candidateSha"]]);
    if let (Some(told), Some(parts)) = (super::delivery::unfinished_of(run), result.as_array_mut()) {
        parts.push(json!(told));
    }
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
