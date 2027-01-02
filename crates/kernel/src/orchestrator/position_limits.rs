//! What a position says of the work itself (R7): the files a delivery may change (P3, P10), the time an attempt gets
//! (P11), and how many attempts a task gets (P13). `worker` asks before an attempt, after it and when a delivery is
//! collected, `finish` before a rework, `recovery` for what was delivered before.
//!
//! While nothing is enforced every answer is what was asked with. While it is, and it cannot be read what a position
//! allows, nothing is collected and nothing is tried again.
//!
//! A task's own limit of attempts goes into the run's record ([`KEY`]) as soon as a position makes it smaller on the
//! thread. From there every member's limit is worked out anew: the smallest one so far does not stay.

use std::collections::HashMap;
use std::path::PathBuf;

use rusqlite::Connection;
use serde_json::{Value, json};

use super::adjustment::{affected, can_resume_with};
use super::carry_on;
use super::git_run::{Answers, GitError, RunIntegration, Staged, normalize_scope, outside};
use super::lineup::{self, Crew, told_unread};
use super::managed::{Run, RunRef, attempt_limit, emit_thread, role_matches, update_thread};
use super::runs;
use super::text::js_head;
use super::worker::Job;
use crate::error::{ApiError, ApiResult};
use crate::org::effective::{Applied, Way};
use crate::server::{AppState, Shared};
use crate::worktree::Context;

/// The key of the run record: task id to how often it may be tried whatever the position of who does it. Absent for a
/// task no position has narrowed.
pub const KEY: &str = "attemptLimits";
/// The key of an attempt record: present when a delivery was refused by position at stage time, keeping its worktree.
pub const REFUSED: &str = "positionRefused";
/// `blockReason` when a merge is stopped by the pre-merge position scope re-check (Fix B).
pub const SCOPE_REFUSED: &str = "ORG_SCOPE_REFUSED";
/// How the line of a task begins that positions stopped after its member had begun.
pub const HELD: &str = "按组织架构没有继续：";
/// How many files a text names.
const NAMED: usize = 5;

fn s<'a>(v: &'a Value, key: &str) -> &'a str {
    v[key].as_str().unwrap_or_default()
}

fn unreadable(what: &str) -> ApiError {
    ApiError::conflict(format!("{what}，不知道职位允许什么。请到“设置 → 团队 → 组织架构”里检查，或重新发起这项任务。"), None)
}

/// How often `task` may be tried, positions aside. `saved`: of its thread, where they may have made it smaller.
fn original(run: &Value, task: &str, saved: Option<i64>) -> ApiResult<i64> {
    let kept = match &run[KEY] {
        Value::Null => None,
        Value::Object(limits) => limits.get(task),
        _ => return Err(unreadable("这一轮记下的尝试次数读不出来")),
    };
    match kept {
        None => Ok(attempt_limit(saved)),
        Some(n) => match n.as_i64().filter(|n| *n > 0) {
            Some(n) => Ok(attempt_limit(Some(n))),
            None => Err(unreadable("这一轮记下的尝试次数读不出来")),
        },
    }
}

/// The limit of `task` for a new thread of it. What is damaged gives one attempt, not all of them.
pub fn renewed(run: &Value, task: &str, saved: Option<i64>) -> i64 {
    original(run, task, saved).unwrap_or(1)
}

/// [`original`] of every task of a stored run.
pub fn limits_of(conn: &Connection, run: &Value) -> ApiResult<Vec<(String, i64)>> {
    let threads = run["taskThreads"].as_object().into_iter().flatten();
    threads
        .map(|(task, thread)| {
            let saved = runs::get_thread(conn, thread.as_str().unwrap_or_default())?.and_then(|t| t["maxAttempts"].as_i64());
            Ok((task.clone(), original(run, task, saved)?))
        })
        .collect()
}

/// The positions for a run at work. Off, only the switch is read.
fn applied(conn: &Connection, run_id: &str, member: &str) -> ApiResult<Applied> {
    let now = Applied::now(conn)?;
    if !now.in_force() {
        return Ok(now);
    }
    let applied = Applied::for_run(conn, &runs::get_run(conn, run_id)?.unwrap_or(Value::Null))?;
    if applied.lost_position(member) { Err(unreadable("成员的职位已经不在了")) } else { Ok(applied) }
}

/// The limits an attempt is held to.
pub struct Kept {
    pub applied: Applied,
    /// The thread, its `maxAttempts` as this member has it.
    pub thread: Value,
    /// Why there is no further attempt, when that is for the position only.
    pub spent: Option<String>,
}

/// Works out the limit of attempts of a thread's task for `member` (id and name) and stores it with the thread, after
/// `made` attempts. No less than those is stored: "5/2" is no limit but a riddle.
async fn keep_to(state: &Shared, run_id: &str, task: &str, thread: &Value, member: (&str, &str), made: i64) -> Result<Kept, String> {
    let (rid, task, mut thread) = (run_id.to_string(), task.to_string(), thread.clone());
    let (id, name) = (member.0.to_string(), member.1.to_string());
    let kept = state
        .db
        .call(move |conn| {
            let applied = applied(conn, &rid, &id)?;
            if !applied.in_force() {
                // What was made smaller while they were enforced is free again. Nothing else is touched.
                let run = runs::get_run(conn, &rid).ok().flatten().unwrap_or(Value::Null);
                if run[KEY][&task].as_i64().is_none() {
                    return Ok((Kept { applied, thread, spent: None }, None));
                }
            }
            let mut run = runs::get_run(conn, &rid)?.unwrap_or(Value::Null);
            let limit = original(&run, &task, thread["maxAttempts"].as_i64())?;
            let shown = applied.attempt_limit(&id, limit).max(made);
            let spent = applied.tries_used_up(&id, &name, limit, made);
            let mut changed = None;
            if thread["maxAttempts"].as_i64() != Some(shown) {
                let tx = conn.transaction()?;
                if run[KEY][&task].is_null() {
                    run[KEY][&task] = json!(limit);
                    runs::save_run(&tx, &rid, &run)?;
                }
                changed = runs::update_thread(&tx, s(&thread, "id"), &json!({"maxAttempts": shown}))?;
                tx.commit()?;
                thread["maxAttempts"] = json!(shown);
            }
            Ok((Kept { applied, thread, spent }, changed))
        })
        .await;
    let (kept, changed) = kept.map_err(|e| told_unread(&e))?;
    if changed.is_some() {
        emit_thread(state, changed);
    }
    Ok(kept)
}

/// Before an attempt, and before anything is prepared for it: the limits it goes under. `Err`: there is none.
pub async fn begin(state: &Shared, run_ref: &RunRef, job: &Job, thread: &Value) -> Result<Kept, String> {
    let (run_id, made) = {
        let run = run_ref.lock().await;
        (run.run_id.clone(), run.attempts().iter().filter(|a| a["taskId"] == job.task["id"]).count() as i64)
    };
    let made = made.max(thread["attempt"].as_i64().unwrap_or(1) - 1);
    let member = (s(&job.agent, "id"), s(&job.agent, "displayName"));
    let kept = keep_to(state, &run_id, s(&job.task, "id"), thread, member, made).await;
    let why = match kept {
        Ok(Kept { spent: None, .. }) => return kept,
        Ok(Kept { spent: Some(why), .. }) => why,
        Err(why) => why,
    };
    // The number of an attempt that is not made is not shown either.
    update_thread(state, &job.thread_id, json!({"attempt": made.max(1)})).await;
    Err(format!("{HELD}{why}成员没有启动。"))
}

/// After attempt `made`, as long as nothing is told of it: the limits as they are by now.
pub async fn after(state: &Shared, run_ref: &RunRef, job: &Job, thread: &Value, made: i64) -> Result<Kept, String> {
    let run_id = run_ref.lock().await.run_id.clone();
    keep_to(state, &run_id, s(&job.task, "id"), thread, (s(&job.agent, "id"), s(&job.agent, "displayName")), made).await
}

/// The same for a task that is to be done once more after the review. `None`: that cannot be read, and it is not.
pub async fn before_rework(state: &Shared, run_id: &str, task: &str, thread: &Value) -> Option<Kept> {
    let made = thread["attempt"].as_i64().unwrap_or(1);
    keep_to(state, run_id, task, thread, (s(thread, "agentId"), s(thread, "agentName")), made).await.ok()
}

/// Says in a receipt why nothing is tried again, where the position is the reason.
pub fn explain(receipt: &mut Value, kept: &Result<Kept, String>) {
    let summary = s(receipt, "summary").to_string();
    let why = match kept {
        Ok(Kept { spent: Some(why), .. })
            if receipt["status"] == "FAILED" && (summary.starts_with("交付核验未通过：") || summary.contains("（已尝试 ")) =>
        {
            why
        }
        Err(why) if receipt["status"] == "NEEDS_REWORK" => why,
        _ => return,
    };
    receipt["summary"] = json!(format!("{why}没有再重试。{summary}"));
}

/// The names of `files` for a text: a few of them, on one line.
fn named(files: &[String]) -> String {
    let one = |f: &String| js_head(&f.chars().map(|c| if c.is_control() { ' ' } else { c }).collect::<String>(), 120).to_string();
    let first: Vec<String> = files.iter().take(NAMED).map(one).collect();
    let rest = if files.len() > NAMED { format!(" 等 {} 个文件", files.len()) } else { String::new() };
    format!("{}{rest}", first.join("、"))
}

fn scope_of(task: &Value) -> Option<Vec<String>> {
    task["writeScope"].as_array().map(|w| w.iter().filter_map(Value::as_str).map(str::to_string).collect())
}

/// Those of `files` that the task lets its member change and the member's position does not, with the reason.
fn against(applied: &Applied, task: &Value, member: (&str, &str), files: &[String]) -> Option<(Vec<String>, String)> {
    let own = outside(files, normalize_scope(scope_of(task).as_deref()).ok()?.as_deref());
    let theirs: Vec<String> = files.iter().filter(|f| !own.contains(f)).cloned().collect();
    let why = applied.delivery_refused(member.0, member.1, &theirs)?;
    Some((theirs, why))
}

/// Collects a delivery that passed its check, held to what the task and the position of its member allow. `Err`: why
/// not. Then nothing of it is in the candidate, and the member's folder stays.
#[allow(clippy::too_many_arguments)]
pub async fn stage(
    state: &Shared,
    run_ref: &RunRef,
    job: &Job,
    attempt_id: &str,
    receipt: &Value,
    integration: &RunIntegration,
    ctx: &Context,
    _going_on: bool,
) -> Result<Staged, String> {
    let blobs = super::readback::take_blobs(&job.thread_id);
    let member = (s(&job.agent, "id"), s(&job.agent, "displayName"));
    let (rid, id) = (run_ref.lock().await.run_id.clone(), member.0.to_string());
    let record_refused = async |error: &GitError| {
        let why = carry_on::why_refused(integration, error).await;
        let mut run = run_ref.lock().await;
        if let Some(a) = run.attempts_mut().iter_mut().find(|a| a["id"] == attempt_id) {
            a[carry_on::REFUSED] = json!(why);
        }
    };
    let (why, refused_info) = match state
        .db
        .call(move |conn| {
            let planned = runs::get_run(conn, &rid)?.is_some_and(|r| runs::truthy(&r["planId"]));
            Ok((applied(conn, &rid, &id)?, planned))
        })
        .await
    {
        Err(e) => {
            let unread = told_unread(&e);
            let mut info = json!({"files": [], "why": unread, "relaxable": true});
            if let Some(ref map) = blobs {
                info["blobs"] = json!(map);
            }
            (format!("{unread}成员交回的改动没有收下。"), info)
        }
        Ok((applied, planned)) => {
            let scope = applied.delivery_scope(member.0, scope_of(&job.task));
            let error = match integration.stage(ctx, &job.base, scope.as_deref(), blobs.clone()).await {
                Ok(staged) => return Ok(staged),
                Err(error) => error,
            };
            let GitError::OutOfScope { files, .. } = &error else {
                record_refused(&error).await;
                return Err(error.to_string());
            };
            // The check stops at the first place where it finds some. The receipt knows of the others.
            let told = receipt["files"].as_array().into_iter().flatten().filter_map(|f| f["path"].as_str().map(str::to_string));
            let all: Vec<String> = files.iter().cloned().chain(told).collect();
            let all = outside(&all, normalize_scope(scope.as_deref()).ok().flatten().as_deref());
            let Some((files, why)) = against(&applied, &job.task, member, &all) else {
                record_refused(&error).await;
                return Err(error.to_string());
            };
            let why = if planned { why } else { planless_why(&why) };
            let relaxable = planned && !applied.start_forbids_delivery(member.0, &files);
            let mut info = json!({"files": files, "why": why, "relaxable": relaxable});
            if let Some(ref map) = blobs {
                info["blobs"] = json!(map);
            }
            (format!("成员改了职位不许改的文件，没有收下：{}。{why}", named(&files)), info)
        }
    };
    let why = format!("{HELD}{why}项目没有因此改动，也不会自动重做；成员做的内容还留在它的工作目录里。");
    if let Some(a) = run_ref.lock().await.attempts_mut().iter_mut().find(|a| a["id"] == attempt_id) {
        a["receipt"] = json!("FAILED");
        a[REFUSED] = refused_info;
    }
    let mut receipt = receipt.clone();
    (receipt["status"], receipt["summary"]) = (json!("FAILED"), json!(why));
    update_thread(state, &job.thread_id, json!({"receipt": receipt})).await;
    Err(why)
}

/// Why the thread of a failed task ended, when it was a position that stopped it.
pub fn told(thread: &Value) -> Option<&str> {
    s(thread, "latestLine").strip_prefix(HELD)
}

/// The order for `member` with the files its position lets it change, where the task names none of its own.
pub fn tell(order: String, crew: &Crew, member: &str, task: &Value) -> String {
    let scope = match crew.positions.read() {
        Ok(applied) if !task["writeScope"].is_array() => applied.delivery_scope(member, None),
        _ => None,
    };
    let Some(scope) = scope else { return order };
    let folders: Vec<String> = scope.iter().map(|f| format!("{f}/")).collect();
    let may = if folders.is_empty() {
        "只读，不修改文件".into()
    } else {
        format!("只能修改 {}，别处的改动不会被收下", folders.join("、"))
    };
    format!("{order}\n[写入范围] {may}")
}

// ---------------------------------------------------------------------------------------------
// What was delivered before, on a recovery card

/// Who is next at a task: whom the user named, else who did it last.
fn next_at<'a>(lock: Option<&'a str>, last: Option<&'a Value>) -> Option<&'a str> {
    lock.or_else(|| last.and_then(|a| a["agentId"].as_str()))
}

/// The limit of attempts of `task` for whoever would go on with it; `saved` as its thread has it. Without a named
/// member that is the most any of those agreed to has left.
pub fn limit_for(crew: &Crew, run: &Value, task: &Value, saved: Option<i64>, lock: Option<&str>, last: Option<&Value>) -> Option<i64> {
    let id = s(task, "id");
    let Ok(applied) = crew.positions.read() else { return saved };
    if !applied.in_force() {
        return run[KEY][id].as_i64().or(saved);
    }
    let limit = crew.positions.tries_of(id).unwrap_or_else(|| attempt_limit(saved));
    if lock.is_none() {
        let agreed = lineup::kept(run, id);
        let able = lineup::shown(&crew.usable(task, None));
        let most =
            able.iter().filter(|e| agreed.iter().any(|a| lineup::same(a, e))).map(|e| applied.attempt_limit(s(e, "agentId"), limit)).max();
        if most.is_some() {
            return most;
        }
    }
    Some(next_at(lock, last).map_or(limit, |member| applied.attempt_limit(member, limit)))
}

/// Returns task IDs whose latest attempt was refused by position at stage time and not yet handled.
/// Unified judgment used by `finish.rs`, `recovery.rs`, and `report`:
/// - latest attempt for the task carries `positionRefused` object,
/// - has no `after` commit yet (not re-collected),
/// - is not `invalidated`,
/// - matches the task's current `taskThreads[id]` when `taskThreads` is present on `run`.
pub fn refused_tasks(run: &Value) -> Vec<String> {
    let attempts = run["attempts"].as_array().map(Vec::as_slice).unwrap_or_default();
    let threads = run["taskThreads"].as_object();
    let check_task = |id: &str| {
        let expected_thread = threads.and_then(|m| m.get(id)).and_then(Value::as_str).filter(|t| !t.is_empty());
        attempts.iter().rev().find(|a| a["taskId"] == id).is_some_and(|last| {
            last[REFUSED].is_object()
                && last.get("after").is_none_or(Value::is_null)
                && last["invalidated"] != true
                && expected_thread.is_none_or(|tid| last["threadId"].as_str() == Some(tid))
        })
    };
    let mut ids: Vec<String> = Vec::new();
    if let Some(tasks) = run["tasks"].as_array() {
        for t in tasks {
            let id = s(t, "id");
            if !id.is_empty() && !ids.iter().any(|x| x == id) && check_task(id) {
                ids.push(id.to_string());
            }
        }
    } else {
        for a in attempts {
            if let Some(id) = a["taskId"].as_str().filter(|id| !id.is_empty())
                && !ids.iter().any(|x| x == id)
                && check_task(id)
            {
                ids.push(id.to_string());
            }
        }
    }
    ids
}

/// Whether `run` has any task whose latest attempt was refused by position at stage time and not yet handled.
pub fn has_refused(run: &Value) -> bool {
    !refused_tasks(run).is_empty()
}

/// Whether reassignment is allowed on this run (`Disallowed` for runs without a plan card, such as `@member` or MCP).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reassign {
    Allowed(Option<bool>),
    Disallowed,
}

/// The one place that formats what the user can do next when a position holds a delivery or task,
/// shared by `finish.rs`, `recovery.rs`, and `way_out`. Never promises "放宽" when `can_relax` is false
/// (e.g. `start` forbade it or the run was stopped), never mentions "重收" when `can_recollect` is false,
/// and never mentions "改派" when `reassign` is `Reassign::Disallowed`.
pub fn way_out_text(reassign: Reassign, can_relax: bool, can_recollect: bool, files_held: bool, in_recovery: bool) -> &'static str {
    let can_recollect = can_relax && can_recollect && files_held;
    match (in_recovery, reassign, can_relax, can_recollect, files_held) {
        (true, Reassign::Disallowed, true, true, _) => {
            "可以在恢复区放宽职位后重新核对并重收，或结束这一轮。结束后，被拦下的这些改动不会被收下，成果目录仍保留在原处。"
        }
        (true, Reassign::Disallowed, _, _, _) => "可以在恢复区结束这一轮。结束后，被拦下的这些改动不会被收下，成果目录仍保留在原处。",
        (false, Reassign::Disallowed, true, true, _) => {
            "可以放宽职位后重新核对并重收，或结束这一轮。结束后，被拦下的这些改动不会被收下，成果目录仍保留在原处。"
        }
        (false, Reassign::Disallowed, _, _, _) => "可以结束这一轮。结束后，被拦下的这些改动不会被收下，成果目录仍保留在原处。",
        (true, Reassign::Allowed(None), true, true, _) => {
            "可以在恢复区改派给允许改这些文件的成员，或放宽职位后重新核对并重收，或结束这一轮。"
        }
        (true, Reassign::Allowed(None), true, false, _) => "可以在恢复区改派给别的成员，或放宽职位后重新核对，或结束这一轮。",
        (true, Reassign::Allowed(None), false, _, true) => "可以在恢复区改派给允许改这些文件的成员，或结束这一轮。",
        (true, Reassign::Allowed(None), false, _, false) => "可以在恢复区结束这一轮，成果会保留在原处。",
        (false, Reassign::Allowed(Some(true)), true, true, _) => {
            "可以改派给允许改这些文件的成员，或放宽职位后重新核对并重收，或结束这一轮。"
        }
        (false, Reassign::Allowed(Some(true)), true, false, _) => "可以改派给别的成员，或放宽职位后重新核对，或结束这一轮。",
        (false, Reassign::Allowed(Some(true)), false, _, true) => "可以改派给允许改这些文件的成员，或结束这一轮。",
        (false, Reassign::Allowed(Some(true)), false, _, false) => "可以改派给别的成员，或结束这一轮。",
        (false, Reassign::Allowed(Some(false)), true, true, _) => {
            "现在没有可以改派的成员。可以放宽职位后重新核对并重收，或结束这一轮，成果会保留在原处。"
        }
        (false, Reassign::Allowed(Some(false)), true, false, _) => {
            "现在没有可以改派的成员。可以放宽职位后重新核对，或结束这一轮，成果会保留在原处。"
        }
        (false, Reassign::Allowed(Some(false)), false, _, _) => "现在没有可以改派的成员。可以结束这一轮，成果会保留在原处。",
        (_, _, true, true, _) => "可以放宽职位后重新核对并重收，或结束这一轮，成果会保留在原处。",
        (_, _, true, false, _) => "可以放宽职位后重新核对，或结束这一轮，成果会保留在原处。",
        (_, _, false, _, _) => "可以结束这一轮，成果会保留在原处。",
    }
}

/// A task that is held for the position of its member, and why.
pub struct Held {
    pub task: String,
    /// What was delivered and may not be any more.
    pub files: Vec<String>,
    why: String,
    /// True when the delivery was refused at stage time (not in the candidate; member's worktree is kept).
    unstaged: bool,
    /// True when the organization at run start (`start`) already forbids this; relaxing `now` cannot clear it.
    blocked_by_start: bool,
}

impl Held {
    /// The task was tried as often as the position of who is next at it says; `None` where that is not the reason.
    pub fn spent(crew: &Crew, task: &Value, lock: Option<&str>, last: Option<&Value>, made: i64) -> Option<Held> {
        let member = next_at(lock, last)?;
        let why = crew.tried_out(task, member)?;
        let blocked_by_start = crew.positions.read().ok().is_some_and(|a| a.start_forbids_tries(member, made));
        Some(Held { task: s(task, "id").into(), files: vec![], why, unstaged: false, blocked_by_start })
    }

    /// Reconstructs an unstaged refusal record from the stored attempt when the position was later relaxed
    /// on a run that cannot recollect (e.g. a planless run), so its row still formats with [`Held::reason`].
    pub fn recorded(task: String, files: Vec<String>, why: String) -> Held {
        Held { task, files, why, unstaged: true, blocked_by_start: true }
    }

    /// What its row says.
    pub fn reason(&self) -> String {
        if self.files.is_empty() {
            self.why.clone()
        } else if self.unstaged {
            format!("成员改了职位不许改的文件，没有收下：{}。{}", named(&self.files), self.why)
        } else {
            format!("现在的职位不许改这些文件：{}。{}", named(&self.files), self.why)
        }
    }
}

/// Rewrites a refusal reason for a run without a plan card (`@member` / MCP): since it cannot
/// be re-collected, any hint that the user can change the organization in Settings must clarify
/// that changing it requires starting a new run.
pub fn planless_why(why: &str) -> String {
    if why.contains("要重新发起才算数") {
        return why.to_string();
    }
    why.replace("可以在“设置 → 团队 → 组织架构”里改。", "可以在“设置 → 团队 → 组织架构”里改，改了之后要重新发起才算数。")
}

/// Checks whether a delivery that was refused by position at stage time is still refused now.
/// `None` when the position was relaxed (or enforcement turned off) and the kept worktree can now be re-collected.
pub fn verify_refused(crew: &Crew, attempt: &Value, task: &Value, files: &[String]) -> Option<Held> {
    let task_id = s(task, "id").to_string();
    let member = s(attempt, "agentId");
    let applied = match crew.positions.read() {
        Ok(applied) if !applied.in_force() => return None,
        Ok(applied) if applied.lost_position(member) => {
            let blocked_by_start = applied.start_forbids_delivery(member, files);
            return Some(Held {
                task: task_id,
                files: files.to_vec(),
                why: unreadable("成员的职位已经不在了").message,
                unstaged: true,
                blocked_by_start,
            });
        }
        Ok(applied) => applied,
        Err(why) => return Some(Held { task: task_id, files: files.to_vec(), why, unstaged: true, blocked_by_start: false }),
    };
    let scope = applied.delivery_scope(member, scope_of(task));
    let Ok(norm) = normalize_scope(scope.as_deref()) else {
        return Some(Held {
            task: task_id,
            files: files.to_vec(),
            why: unreadable("职位写入范围读不出来").message,
            unstaged: true,
            blocked_by_start: false,
        });
    };
    let bad = outside(files, norm.as_deref());
    if bad.is_empty() {
        return None;
    }
    let (held_files, why) = against(applied, task, (member, crew.name_of(member)), &bad)?;
    let blocked_by_start = applied.start_forbids_delivery(member, &held_files);
    Some(Held { task: task_id, files: held_files, why, unstaged: true, blocked_by_start })
}

/// Re-collects a delivery that was previously refused by position at stage time, once the position allows it.
/// Does NOT remove the member worktree: the caller MUST commit the updated attempt & `candidateSha` to the
/// database first, and only then call [`cleanup_recollected`].
pub async fn recollect(
    state: &Shared,
    run: &Value,
    integration: &RunIntegration,
    task: &Value,
    attempt: &Value,
) -> Result<(Staged, Context), String> {
    let run_id = s(run, "runId").to_string();
    let member = s(attempt, "agentId").to_string();
    let (rid, id) = (run_id.clone(), member.clone());
    let applied = state.db.call(move |conn| applied(conn, &rid, &id)).await.map_err(|e| told_unread(&e))?;
    let scope = applied.delivery_scope(&member, scope_of(task));
    let blobs: Option<super::readback::Blobs> = match attempt[REFUSED].get("blobs") {
        None | Some(Value::Null) => None,
        Some(v) => {
            let map: super::readback::Blobs = serde_json::from_value(v.clone())
                .map_err(|_| "记录的文件指纹读不出来，没有重收。可以改派给别的成员重新做，或结束这一轮。".to_string())?;
            Some(map)
        }
    };
    let ctx = Context {
        execution_path: std::path::PathBuf::from(s(attempt, "path")),
        workspace_path: std::path::PathBuf::from(s(run, "workspace")),
        is_git_worktree: true,
        branch_name: Some(s(attempt, "branch").to_string()),
        base_commit: Some(s(attempt, "input").to_string()),
        shared_links: vec![],
        setup_notes: vec![],
    };
    let staged = integration.stage(&ctx, s(attempt, "input"), scope.as_deref(), blobs).await.map_err(|e| match e {
        GitError::DeliveryChanged(_) => "成果目录在被拦下之后变过，没有重收。可以改派给别的成员重新做，或结束这一轮。".to_string(),
        other => other.to_string(),
    })?;
    Ok((staged, ctx))
}

/// Removes a member worktree after its re-collected delivery has been committed to the database.
pub async fn cleanup_recollected(state: &Shared, ctx: &Context) {
    crate::worktree::Worktrees::new(&state.data_dir).cleanup_collected(ctx).await;
}

async fn check(
    integration: &RunIntegration,
    answers: &Answers,
    attempt: &Value,
    scope: Option<&[String]>,
) -> Result<Vec<String>, GitError> {
    integration.verify_delivery(answers, s(attempt, "input"), s(attempt, "before"), s(attempt, "after"), scope).await
}

/// Checks a delivery like `RunIntegration::verify_delivery`, held to what the position of its member allows by now too.
/// `merging`: what waits is the user's own merge, which positions do not stop.
pub async fn verify(
    crew: &Crew,
    integration: &RunIntegration,
    answers: &Answers,
    attempt: &Value,
    task: &Value,
    merging: bool,
) -> Result<(Vec<String>, Option<Held>), String> {
    let (scope, member) = (scope_of(task), s(attempt, "agentId"));
    let applied = match crew.positions.read() {
        Ok(applied) if !applied.lost_position(member) => applied,
        _ if merging => {
            return check(integration, answers, attempt, scope.as_deref()).await.map(|files| (files, None)).map_err(|e| e.to_string());
        }
        Ok(_) => return Err(unreadable("成员的职位已经不在了").message),
        Err(why) => return Err(why),
    };
    let error = match check(integration, answers, attempt, applied.delivery_scope(member, scope.clone()).as_deref()).await {
        Ok(files) => return Ok((files, None)),
        Err(error) => error,
    };
    let GitError::OutOfScope { files: outside, .. } = &error else { return Err(error.to_string()) };
    let Some((held, why)) = against(applied, task, (member, crew.name_of(member)), outside) else { return Err(error.to_string()) };
    let files = check(integration, answers, attempt, scope.as_deref()).await.map_err(|e| e.to_string())?;
    let blocked_by_start = applied.start_forbids_delivery(member, &held);
    Ok((files, Some(Held { task: s(task, "id").into(), files: held, why, unstaged: false, blocked_by_start })))
}

/// Whether `member` may answer for the files another one delivered: it goes on from them.
pub fn takes_on(crew: &Crew, task: &Value, held: &Held, member: &str) -> bool {
    let Ok(applied) = crew.positions.read() else { return false };
    let Ok(scope) = normalize_scope(applied.delivery_scope(member, scope_of(task)).as_deref()) else { return false };
    !applied.lost_position(member) && outside(&held.files, scope.as_deref()).is_empty() && crew.tried_out(task, member).is_none()
}

/// Why a candidate member cannot take over `held` due to position limits; `None` if not refused by position.
fn refusal_reason(crew: &Crew, run: &Value, task: &Value, held: &Held, member: &str) -> Option<String> {
    if let Some(why) = crew.against_member(task, member, Way::Recovery) {
        return Some(why);
    }
    let applied = crew.positions.read().ok()?;
    let attempts = run["attempts"].as_array().map(Vec::as_slice).unwrap_or_default();
    if let Err(refused) = crate::org::supervise::may_start_member(applied, &crew.agents, &crew.supervisor, attempts, &[member]) {
        return Some(refused.message);
    }
    if applied.lost_position(member) {
        return Some(unreadable("成员的职位已经不在了").message);
    }
    if !held.files.is_empty() {
        let scope = normalize_scope(applied.delivery_scope(member, scope_of(task)).as_deref()).ok()?;
        let bad = outside(&held.files, scope.as_deref());
        if !bad.is_empty() {
            return applied.delivery_refused(member, crew.name_of(member), &bad);
        }
    }
    crew.tried_out(task, member)
}

/// The suggestion for `held`: whom else the task can be given to, else that there is only the end. `rows` as they are
/// shown; `may_offer`: whether the run can go on once somebody else has the task.
pub fn way_out(
    crew: &Crew,
    run: &Value,
    agents: &[Value],
    rows: &[Value],
    exit_models: &HashMap<String, String>,
    held: &Held,
    may_offer: bool,
) -> Value {
    let none = vec![];
    let tasks = run["tasks"].as_array().unwrap_or(&none);
    let task = tasks.iter().find(|t| t["id"] == held.task.as_str()).unwrap_or(&Value::Null);
    let row = |id: &str| rows.iter().find(|r| r["id"] == id).unwrap_or(&Value::Null);
    let task_attempts: Vec<Value> =
        run["attempts"].as_array().into_iter().flatten().filter(|a| a["taskId"] == held.task.as_str()).cloned().collect();
    let made = row(&held.task)["attempts"].as_i64().unwrap_or(0);
    let limit = crew.positions.tries_of(&held.task).unwrap_or_else(|| attempt_limit(None));
    let current_member = s(row(&held.task), "agentId");
    let mut offers: Vec<Value> = Vec::new();
    for entry in lineup::shown(&crew.takeover(task, None)).iter().filter(|_| may_offer && made < limit) {
        let member = s(entry, "agentId");
        let agent = agents.iter().find(|a| a["id"] == member);
        // A task whose member broke off goes to nobody dearer.
        let fits = exit_models.get(&held.task).is_none_or(|model| can_resume_with(task, agent, model));
        let known = current_member == member || offers.iter().any(|o| o["id"] == member);
        if known || !fits || !takes_on(crew, task, held, member) {
            continue;
        }
        let all_attempts = run["attempts"].as_array().map(Vec::as_slice).unwrap_or_default();
        if let Ok(applied) = crew.positions.read()
            && crate::org::supervise::may_start_member(applied, &crew.agents, &crew.supervisor, all_attempts, &[member]).is_err()
        {
            continue;
        }
        let routes = lineup::shown(&crew.takeover(task, Some(member)));
        if routes.is_empty() {
            continue;
        }
        let member_limit = crew.positions.read().map_or(limit, |applied| applied.attempt_limit(member, limit));
        let left = super::recovery::retries_left(&task_attempts, Some(member_limit));
        if left <= 0 {
            continue;
        }
        offers.push(json!({"id": member, "name": crew.name_of(member), "routes": routes, "remaining": left,
            "shown": super::shown::reassign(run, &held.task, member, &routes)}));
    }
    let mut refused: Vec<Value> = Vec::new();
    if may_offer && crew.positions.in_force() && crew.positions.unread_info().is_none() {
        for agent in agents {
            let member = s(agent, "id");
            if member == current_member
                || member == s(run, "supervisorId")
                || offers.iter().any(|o| o["id"] == member)
                || agent["installed"] != true
                || agent["status"] == "OFFLINE"
                || !role_matches(task, member)
            {
                continue;
            }
            let fits = exit_models.get(&held.task).is_none_or(|model| can_resume_with(task, Some(agent), model));
            if !fits {
                continue;
            }
            if let Some(why) = refusal_reason(crew, run, task, held, member) {
                refused.push(json!({"id": member, "name": crew.name_of(member), "message": why}));
            }
        }
    }
    let reached = affected(tasks, std::slice::from_ref(&held.task));
    let ids = || tasks.iter().map(|t| s(t, "id").to_string());
    let reached_ids: Vec<String> = ids().filter(|id| reached.contains(id)).collect();
    let preserved: Vec<String> = ids().filter(|id| !reached.contains(id) && row(id)["status"] == "reuse").collect();
    let title = s(task, "title");
    let what = if held.unstaged {
        if held.files.is_empty() {
            format!("“{title}”交回的改动没有收下（成果目录仍保留）。{}", held.why)
        } else {
            format!("“{title}”交回的改动被职位拦下，没有收下（成果目录仍保留）：{}。{}", named(&held.files), held.why)
        }
    } else if held.files.is_empty() {
        format!("“{title}”不能再由原来的成员重试。{}", held.why)
    } else {
        format!("“{title}”以前交回的改动，现在的职位不许改了：{}。{}", named(&held.files), held.why)
    };
    let can_relax = !held.blocked_by_start && may_offer;
    let can_recollect = can_relax && held.unstaged && !held.files.is_empty();
    let next = way_out_text(Reassign::Allowed(Some(!offers.is_empty())), can_relax, can_recollect, !held.files.is_empty(), false);
    let mut sg = json!({"kind": if offers.is_empty() { "evidence" } else { "offline" }, "taskId": held.task, "affected": reached_ids,
        "preserved": preserved, "alternatives": offers, "reason": format!("{what}{next}")});
    if !refused.is_empty() {
        sg["refused"] = json!(refused);
    }
    sg
}

/// What a card says besides, on which the user can merge what positions would not take any more.
/// Entries with the same member and reason (`why`) are merged into one sentence listing all files together.
pub fn notice(held: &[Held]) -> String {
    let mut groups: Vec<(&str, Vec<String>)> = Vec::new();
    for h in held {
        if let Some((_, files)) = groups.iter_mut().find(|(why, _)| *why == h.why.as_str()) {
            for f in &h.files {
                if !files.contains(f) {
                    files.push(f.clone());
                }
            }
        } else {
            groups.push((h.why.as_str(), h.files.clone()));
        }
    }
    groups.into_iter().map(|(why, files)| format!("请留意，现在的职位已经不许改其中的文件：{}。{why}", named(&files))).collect()
}

/// Structured position notices for `preview["positionNotice"]` and `shown` digest:
/// full list of out-of-scope files (never truncated) + reason per task.
pub fn notices(held: &[Held]) -> Vec<Value> {
    held.iter().map(|h| json!({"taskId": h.task, "files": h.files, "reason": h.why})).collect()
}

/// Recomputes `positionNotice` inside the publish claim transaction against the current org in `conn`
/// and the verified delivered `(task_id, member_id, files)` from `inspect`.
pub fn notices_for_publish(
    state: &AppState,
    conn: &Connection,
    run: &Value,
    delivered: &[(String, String, Vec<String>)],
) -> ApiResult<Vec<Value>> {
    let now = Applied::now(conn)?;
    if !now.in_force() {
        return Ok(vec![]);
    }
    let applied = Applied::for_run(conn, run)?;
    let agents = state.agents_in(conn, None)?;
    let name_of =
        |member: &str| agents.iter().find(|a| a["id"] == member).and_then(|a| a["displayName"].as_str()).unwrap_or(member).to_string();
    let none = vec![];
    let tasks = run["tasks"].as_array().unwrap_or(&none);
    let mut out = Vec::new();
    for (task_id, member, files) in delivered {
        if files.is_empty() || applied.lost_position(member) {
            continue;
        }
        let Some(task) = tasks.iter().find(|t| t["id"] == task_id.as_str()) else { continue };
        let scope = applied.delivery_scope(member, scope_of(task));
        let norm = normalize_scope(scope.as_deref()).map_err(|_| unreadable("职位写入范围读不出来"))?;
        let bad = outside(files, norm.as_deref());
        if bad.is_empty() {
            continue;
        }
        let name = name_of(member);
        if let Some((held_files, why)) = against(&applied, task, (member, &name), &bad) {
            out.push(json!({"taskId": task_id, "files": held_files, "reason": why}));
        }
    }
    Ok(out)
}

/// Re-checks every delivered task of `run` against the current position write scope, called after taking the merge
/// lock and before touching the user's Git branch (Fix B).
pub async fn before_merge(state: &Shared, run: &Run, candidate_path: PathBuf, answers: Answers) -> Result<(), String> {
    let (st, rid) = (state.clone(), run.run_id.clone());
    let (applied, agents) = state
        .db
        .call(move |conn| {
            let now = Applied::now(conn)?;
            if !now.in_force() {
                return Ok((now, vec![]));
            }
            let stored = runs::get_run(conn, &rid)?.unwrap_or(Value::Null);
            let applied = Applied::for_run(conn, &stored)?;
            let agents = st.agents_in(conn, None)?;
            Ok((applied, agents))
        })
        .await
        .map_err(|e| told_unread(&e))?;
    if !applied.in_force() {
        return Ok(());
    }
    let name_of =
        |member: &str| agents.iter().find(|a| a["id"] == member).and_then(|a| a["displayName"].as_str()).unwrap_or(member).to_string();
    let attempts = run.attempts();
    for task in &run.tasks {
        let task_id = s(task, "id");
        let passed: Vec<&Value> = attempts
            .iter()
            .filter(|a| {
                a["taskId"] == task_id
                    && a["receipt"] == "PASSED"
                    && a["invalidated"] != true
                    && a["after"].is_string()
                    && a["before"].is_string()
            })
            .collect();
        let Some(mut attempt) = passed.last().copied() else { continue };
        if attempt["before"] == attempt["after"]
            && let Some(earlier) = passed.iter().rev().find(|a| a["before"] != a["after"]).copied()
        {
            attempt = earlier;
        }
        let (before, after, member) = (s(attempt, "before"), s(attempt, "after"), s(attempt, "agentId"));
        if applied.lost_position(member) {
            return Err(unreadable("成员的职位已经不在了").message);
        }
        if before == after {
            continue;
        }
        let scope = applied.delivery_scope(member, scope_of(task));
        let mut files = answers.changed(&candidate_path, before, after).await.map_err(|e| e.to_string())?;
        if scope.is_some() {
            for f in answers.changed_on_the_way(&candidate_path, before, after).await.map_err(|e| e.to_string())? {
                if !files.contains(&f) {
                    files.push(f);
                }
            }
        }
        let bad = outside(&files, normalize_scope(scope.as_deref()).map_err(|e| e.to_string())?.as_deref());
        if !bad.is_empty() {
            let name = name_of(member);
            return Err(match against(&applied, task, (member, &name), &bad) {
                Some((held_files, why)) => format!("现在的职位不许改这些文件：{}。{why}", named(&held_files)),
                None => format!("改动超出了写入范围：{}", named(&bad)),
            });
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refused_tasks_excludes_invalidated_mismatched_thread_and_staged() {
        // 1. Valid unhandled refused attempt -> included.
        let valid_run = json!({
            "tasks": [{"id": "a1"}],
            "taskThreads": {"a1": "t1"},
            "attempts": [{
                "taskId": "a1", "threadId": "t1", "invalidated": false,
                "positionRefused": {"files": ["a1.txt"], "why": "w", "relaxable": true}
            }]
        });
        assert_eq!(refused_tasks(&valid_run), vec!["a1"]);
        assert!(has_refused(&valid_run));

        // 2. Invalidated refused attempt -> excluded.
        let invalidated_run = json!({
            "tasks": [{"id": "a1"}],
            "taskThreads": {"a1": "t1"},
            "attempts": [{
                "taskId": "a1", "threadId": "t1", "invalidated": true,
                "positionRefused": {"files": ["a1.txt"], "why": "w", "relaxable": true}
            }]
        });
        assert!(refused_tasks(&invalidated_run).is_empty(), "invalidated attempt must be excluded");
        assert!(!has_refused(&invalidated_run));

        // 3. Thread mismatch refused attempt -> excluded.
        let wrong_thread_run = json!({
            "tasks": [{"id": "a1"}],
            "taskThreads": {"a1": "t_new"},
            "attempts": [{
                "taskId": "a1", "threadId": "t_old", "invalidated": false,
                "positionRefused": {"files": ["a1.txt"], "why": "w", "relaxable": true}
            }]
        });
        assert!(refused_tasks(&wrong_thread_run).is_empty(), "mismatched threadId must be excluded");
        assert!(!has_refused(&wrong_thread_run));

        // 4. Already re-collected (has `after`) -> excluded.
        let staged_run = json!({
            "tasks": [{"id": "a1"}],
            "taskThreads": {"a1": "t1"},
            "attempts": [{
                "taskId": "a1", "threadId": "t1", "invalidated": false, "after": "deadbeef",
                "positionRefused": {"files": ["a1.txt"], "why": "w", "relaxable": true}
            }]
        });
        assert!(refused_tasks(&staged_run).is_empty(), "attempt with `after` must be excluded");
        assert!(!has_refused(&staged_run));
    }

    #[test]
    fn way_out_text_never_mentions_reassign_when_disallowed() {
        for (can_relax, can_recollect, files_held, in_recovery) in [
            (false, false, true, true),
            (false, false, true, false),
            (false, false, false, true),
            (false, false, false, false),
            (true, true, true, true),
            (true, true, true, false),
        ] {
            let text = way_out_text(Reassign::Disallowed, can_relax, can_recollect, files_held, in_recovery);
            assert!(!text.contains("改派"), "disallowed reassign must not mention 改派: {text}");
            assert!(text.contains("不会被收下"), "must explain refused changes will not be accepted after end: {text}");
        }
    }
}
