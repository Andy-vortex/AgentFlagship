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

use rusqlite::Connection;
use serde_json::{Value, json};

use super::adjustment::{affected, can_resume_with};
use super::carry_on;
use super::git_run::{Answers, GitError, RunIntegration, Staged, normalize_scope, outside};
use super::lineup::{self, Crew, told_unread};
use super::managed::{RunRef, attempt_limit, emit_thread, update_thread};
use super::runs;
use super::text::js_head;
use super::worker::Job;
use crate::error::{ApiError, ApiResult};
use crate::org::effective::Applied;
use crate::server::Shared;
use crate::worktree::Context;

/// The key of the run record: task id to how often it may be tried whatever the position of who does it. Absent for a
/// task no position has narrowed.
pub const KEY: &str = "attemptLimits";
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
    going_on: bool,
) -> Result<Staged, String> {
    let blobs = super::readback::take_blobs(&job.thread_id);
    let member = (s(&job.agent, "id"), s(&job.agent, "displayName"));
    let (rid, id) = (run_ref.lock().await.run_id.clone(), member.0.to_string());
    let record_refused = async |error: &GitError| {
        if going_on {
            let why = carry_on::why_refused(integration, error).await;
            let mut run = run_ref.lock().await;
            if let Some(a) = run.attempts_mut().iter_mut().find(|a| a["id"] == attempt_id) {
                a[carry_on::REFUSED] = json!(why);
            }
        }
    };
    let why = match state.db.call(move |conn| applied(conn, &rid, &id)).await {
        Err(e) => format!("{}成员交回的改动没有收下。", told_unread(&e)),
        Ok(applied) => {
            let scope = applied.delivery_scope(member.0, scope_of(&job.task));
            let error = match integration.stage(ctx, &job.base, scope.as_deref(), blobs).await {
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
            format!("成员改了职位不许改的文件，没有收下：{}。{why}", named(&files))
        }
    };
    let why = format!("{HELD}{why}项目没有因此改动，也不会自动重做；成员做的内容还留在它的工作目录里。");
    if let Some(a) = run_ref.lock().await.attempts_mut().iter_mut().find(|a| a["id"] == attempt_id) {
        a["receipt"] = json!("FAILED");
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

/// A task that is held for the position of its member, and why.
pub struct Held {
    pub task: String,
    /// What was delivered and may not be any more.
    files: Vec<String>,
    why: String,
}

impl Held {
    /// The task was tried as often as the position of who is next at it says; `None` where that is not the reason.
    pub fn spent(crew: &Crew, task: &Value, lock: Option<&str>, last: Option<&Value>) -> Option<Held> {
        let member = next_at(lock, last)?;
        let why = crew.tried_out(task, member)?;
        Some(Held { task: s(task, "id").into(), files: vec![], why })
    }

    /// What its row says.
    pub fn reason(&self) -> String {
        if self.files.is_empty() {
            self.why.clone()
        } else {
            format!("现在的职位不许改这些文件：{}。{}", named(&self.files), self.why)
        }
    }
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
    Ok((files, Some(Held { task: s(task, "id").into(), files: held, why })))
}

/// Whether `member` may answer for the files another one delivered: it goes on from them.
pub fn takes_on(crew: &Crew, task: &Value, held: &Held, member: &str) -> bool {
    let Ok(applied) = crew.positions.read() else { return false };
    let Ok(scope) = normalize_scope(applied.delivery_scope(member, scope_of(task)).as_deref()) else { return false };
    !applied.lost_position(member) && outside(&held.files, scope.as_deref()).is_empty() && crew.tried_out(task, member).is_none()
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
    let made = row(&held.task)["attempts"].as_i64().unwrap_or(0);
    let limit = crew.positions.tries_of(&held.task).unwrap_or_else(|| attempt_limit(None));
    let mut offers: Vec<Value> = Vec::new();
    for entry in lineup::shown(&crew.takeover(task, None)).iter().filter(|_| may_offer && made < limit) {
        let member = s(entry, "agentId");
        let agent = agents.iter().find(|a| a["id"] == member);
        // A task whose member broke off goes to nobody dearer.
        let fits = exit_models.get(&held.task).is_none_or(|model| can_resume_with(task, agent, model));
        let known = row(&held.task)["agentId"] == member || offers.iter().any(|o| o["id"] == member);
        if known || !fits || !takes_on(crew, task, held, member) {
            continue;
        }
        let routes = lineup::shown(&crew.takeover(task, Some(member)));
        if routes.is_empty() {
            continue;
        }
        let left = crew.positions.read().map_or(0, |applied| applied.attempt_limit(member, limit) - made);
        offers.push(json!({"id": member, "name": crew.name_of(member), "routes": routes, "remaining": left,
            "shown": super::shown::reassign(run, &held.task, member, &routes)}));
    }
    let reached = affected(tasks, std::slice::from_ref(&held.task));
    let ids = || tasks.iter().map(|t| s(t, "id").to_string());
    let reached_ids: Vec<String> = ids().filter(|id| reached.contains(id)).collect();
    let preserved: Vec<String> = ids().filter(|id| !reached.contains(id) && row(id)["status"] == "reuse").collect();
    let title = s(task, "title");
    let what = if held.files.is_empty() {
        format!("“{title}”不能再由原来的成员重试。{}", held.why)
    } else {
        format!("“{title}”以前交回的改动，现在的职位不许改了：{}。{}", named(&held.files), held.why)
    };
    let next = match (offers.is_empty(), held.files.is_empty()) {
        (false, true) => "可以改派给别的成员，或结束这一轮。",
        (false, false) => "可以改派给允许改这些文件的成员，由他在现有内容上接着核对和修改，或结束这一轮。",
        (true, _) => "现在没有可以改派的成员。可以结束这一轮，成果会保留在原处。",
    };
    json!({"kind": if offers.is_empty() { "evidence" } else { "offline" }, "taskId": held.task, "affected": reached_ids,
        "preserved": preserved, "alternatives": offers, "reason": format!("{what}{next}")})
}

/// What a card says besides, on which the user can merge what positions would not take any more.
pub fn notice(held: &[Held]) -> String {
    held.iter().map(|h| format!("请留意，现在的职位已经不许改其中的文件：{}。{}", named(&h.files), h.why)).collect()
}
