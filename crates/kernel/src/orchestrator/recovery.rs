//! Recovery inspection (run-recovery.ts, run-adjustment.ts, `recoveryVisible`,
//! `recoveryPreviews` of ops-recovery.ts). Inspection runs no model, user script or Git write.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use serde_json::{Value, json};

use super::adjustment::{Adjust, affected, can_resume_with, suggest};
use super::batch_review::{MERGE_LEFT, NO_ANSWER};
use super::carry_on;
use super::claude_quota::QuotaStop;
use super::delivery::{has_review, held, may_check_target, returned, unfinished_of};
use super::git_run::{self, Answers, Base, GitError, Held, RunIntegration};
use super::graph::{self, GraphOptions};
use super::lineup::{self, Crew, Positions};
use super::managed::{MAX_ATTEMPTS, attempt_limit};
use super::position_limits::{self, Held as ByPosition};
#[cfg(test)]
pub use super::recovery_policy::assert_policy_of_landed;
pub(crate) use super::recovery_policy::{PolicyError, check_policy, paused_half_for_policy};
pub use super::recovery_policy::{assert_policy, assert_policy_of_landed_at, policy_stands};
use super::recovery_state::{self, RunDecision, merge_refused, sent_back, stage_refused_tasks};
pub(super) use super::recovery_state::{blocked_after_review, has_stage_refused, passed_without_plan, reviewed_by_another};
use super::runs;
use super::stopping::has_ended_task;
use super::take_back;
use crate::error::ApiResult;
use crate::local::publish;
use crate::local::work::LOCAL_FOLDER;
use crate::org::effective::Way;
use crate::repo;
use crate::server::Shared;
use rusqlite::Connection;

const NOBODY_MAY_TAKE_OVER: &str = "能接手的成员都被职位挡住了，现在改派不了。原因列在下面。";
/// What each reason begins with that says the result is where it was to go.
const LANDED: &str = "原目标已包含验收结果";

/// `MAX_RELAY_ATTEMPTS`.
const MAX_RELAY_ATTEMPTS: i64 = 3;

fn s<'a>(v: &'a Value, key: &str) -> &'a str {
    v[key].as_str().unwrap_or_default()
}

fn arr(v: &Value) -> Vec<Value> {
    v.as_array().cloned().unwrap_or_default()
}

fn present(v: &Value, key: &str) -> bool {
    runs::truthy(&v[key])
}

fn attempts_of(run: &Value, task: &str) -> Vec<Value> {
    arr(&run["attempts"]).into_iter().filter(|a| a["taskId"] == task).collect()
}

fn last_attempt(run: &Value, task: &str) -> Option<Value> {
    attempts_of(run, task).pop()
}

fn exits(attempts: &[Value]) -> i64 {
    attempts.iter().filter(|a| a["checkpoint"]["kind"] == "cli-exit").count() as i64
}

/// `retriesLeft`: whether the task may be started once more, and how often at the least where a member broke off already.
pub fn retries_left(attempts: &[Value], saved: Option<i64>) -> i64 {
    let (exits, len) = (exits(attempts), attempts.len() as i64);
    (attempt_limit(saved) - len).min(if exits > 0 { MAX_RELAY_ATTEMPTS - exits } else { MAX_ATTEMPTS }).max(0)
}

/// How often a task can still be started. A member that breaks off uses up one of `MAX_RELAY_ATTEMPTS` as well, any other
/// end only one of all: until it has ended, only the two ends of the range are known.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Tries {
    /// When every member breaks off from now on.
    pub least: i64,
    /// When none does.
    pub most: i64,
}

impl Tries {
    pub const NONE: Tries = Tries { least: 0, most: 0 };
}

/// The one count of what is told of the tries left; `retries_left` lets a start go ahead exactly while it is not `NONE`.
pub fn tries_of(attempts: &[Value], saved: Option<i64>) -> Tries {
    if retries_left(attempts, saved) == 0 {
        return Tries::NONE;
    }
    let most = attempt_limit(saved) - attempts.len() as i64;
    Tries { least: most.min(MAX_RELAY_ATTEMPTS - exits(attempts)), most }
}

/// `recoveryVisible`: whether a stored run shows in the recovery list.
pub fn visible(state: &Shared, run: &Value) -> bool {
    let has_refused = s(run, "phase") == "INTERRUPTED" && position_limits::has_refused(run);
    // What never began waits on its card, not here.
    if (run["cancelled"] == true && !has_refused) || run[take_back::NOT_BEGUN] == true || s(run, "runId").is_empty() {
        return false;
    }
    let live = state.orchestrator.registry().run(s(run, "runId")).map(|(_, ctl)| ctl);
    let live_cancelled = live.as_ref().is_some_and(|c| *c.abort.borrow());
    let feedback = live.as_ref().is_some_and(|c| c.feedback.load(Ordering::SeqCst));
    let settled = run["settled"] == true;
    match s(run, "phase") {
        "RUNNING" => live.as_ref().is_some_and(|c| !c.is_finalizing()) && !live_cancelled && run["dismissed"] != true,
        "INTERRUPTED" => live.is_none() || (settled && feedback && (!live_cancelled || has_refused)),
        "REVIEWED" => {
            let kept = run["targetKind"] == LOCAL_FOLDER || held(run) || merge_refused(run) || passed_without_plan(run);
            (run["resumed"] == true || kept) && (live.is_none() || settled)
        }
        "PUBLISHED" | "NO_CHANGES" => live.is_none() && !settled && run["schemaVersion"] == 1,
        "BLOCKED" => {
            sent_back(run)
                || has_stage_refused(run)
                || ((blocked_after_review(run) || reviewed_by_another(run)) && (live.is_none() || settled))
        }
        "NEEDS_REWORK" => sent_back(run) || has_stage_refused(run),
        _ => false,
    }
}

/// Whether a stored run still waits for a decision that can land on the user's folder or branch.
/// Single source of truth with `recovery::inspect` via `recovery_state::decision_of`.
pub fn undecided(run: &Value) -> bool {
    recovery_state::decision_of(run) == RunDecision::CanLand
}

/// The tasks and the attachments of an approved plan.
type Approved = (Vec<Value>, Vec<Value>);

/// `assertApproved`: the approved tasks and attachments, refused when the stored card, supervisor
/// or workspace no longer match the run.
pub fn assert_approved(conn: &Connection, run: &Value) -> Result<Approved, String> {
    approved(conn, run).map_err(|e| e.message)?
}

/// [`assert_approved`]; the outer error: it could not be read, which says nothing about the approval.
pub fn approved(conn: &Connection, run: &Value) -> ApiResult<Result<Approved, String>> {
    let refused = || "原方案、主控或工作区无法核对，只能查看原记录".to_string();
    let sid = s(run, "sessionId");
    let session = repo::get_session(conn, sid)?;
    let card =
        repo::list_messages(conn, sid)?.into_iter().find(|m| !s(run, "planId").is_empty() && m["planPayload"]["planId"] == run["planId"]);
    let (Some(session), Some(card)) = (session, card) else { return Ok(Err(refused())) };
    let plan = &card["planPayload"];
    let none = |v: &Value| if v.is_null() { json!([]) } else { v.clone() };
    let goal = if plan["originalGoal"].is_string() { &plan["originalGoal"] } else { &plan["planMarkdown"] };
    if !plan.is_object()
        || run["schemaVersion"] != 1
        || session["workspacePath"] != run["workspaceKey"]
        || run["supervisorId"] != session["supervisorAgentId"]
        || !present(run, "policy")
        || run["allowAutoPublish"] != true
        || plan["status"] != "APPROVED"
        || plan["runId"] != run["runId"]
        || s(run, "runId") != format!("run_{}", s(plan, "planId"))
        || plan["revisionCount"] != run["revisionCount"]
        || plan["proposedTasks"] != run["tasks"]
        || *goal != run["goal"]
        || (present(plan, "previousStageSha") && plan["previousStageSha"] != run["originalSha"])
        || none(&plan["attachmentIds"]) != none(&run["attachmentIds"])
        || plan["disablePrerequisites"] != run["disablePrerequisites"]
    {
        return Ok(Err(refused()));
    }
    let ids: Vec<String> = arr(&run["attachmentIds"]).iter().filter_map(|v| v.as_str().map(str::to_string)).collect();
    let attachments = repo::attachments_by_ids(conn, &ids)?;
    if attachments.len() != ids.len() || attachments.iter().any(|a| a["sessionId"] != run["sessionId"]) {
        return Ok(Err("原始附件缺失或所属会话已变化".into()));
    }
    let tasks = graph::validate(&arr(&plan["proposedTasks"]), GraphOptions { strict: plan["graphVersion"] == 1, full_plan: false });
    Ok(tasks.map(|tasks| (tasks, attachments)).map_err(String::from))
}

/// The button of the recovery list that merges a Git project's result; `publish::BTN_PUBLISH` is that of a local folder.
pub(super) const BTN_MERGE: &str = "合入候选提交";

/// [`PolicyError`] for a result that passed its review and is kept: nothing has to be done again.
fn still_there(error: &PolicyError, local: bool) -> String {
    let (what, then) = match error {
        PolicyError::Unreadable(_) => ("授权的记录现在读不出来，没法核对", "等能读出来以后"),
        PolicyError::Revoked(why) => (why.trim_end_matches("，请重新审批"), "把它改回批准这个方案时的样子以后"),
    };
    let button = if local { publish::BTN_PUBLISH } else { BTN_MERGE };
    format!("{what}。成果已经通过复核，还在：{then}，在这里点“{button}”就能用上，不用重新派工。")
}

fn git_base(run: &Value) -> Result<Base, String> {
    let (repository, original_sha, original_branch) = (s(run, "repository"), s(run, "originalSha"), s(run, "originalBranch"));
    if repository.is_empty() || original_sha.is_empty() || original_branch.is_empty() {
        return Err("缺少审批时的 Git 基线，请重新规划".into());
    }
    Ok(Base {
        repository: repository.into(),
        original_sha: original_sha.into(),
        original_branch: original_branch.into(),
        workspace: s(run, "workspace").into(),
    })
}

// ---------------------------------------------------------------------------------------------
// RunRecovery.inspect

pub struct Inspection {
    pub preview: Value,
    pub integration: Option<Arc<RunIntegration>>,
    /// Why positions let nobody resume this run, when that is why `"resume"` is not offered.
    pub(super) resume_refused: Option<String>,
    /// Per-task position refusal when its resumed route list is empty.
    pub(super) halted_by_task: HashMap<String, String>,
    /// Why positions could not be read (`ORG_UNREADABLE` / `ORG_NOT_READ`), when that is why nobody may take a task.
    pub(super) unread: Option<(String, Option<&'static str>)>,
    /// Verified delivered `(task_id, member_id, files)` for re-computing `positionNotice` inside the publish claim tx.
    pub(super) delivered: Vec<(String, String, Vec<String>)>,
    /// Verified candidate HEAD SHA when an unrecorded recollect commit was detected ahead of `run["candidateSha"]`.
    pub(super) unrecorded_head: Option<String>,
}

/// What `inspect` reads from the database before it touches Git.
struct Facts {
    approved: Result<Vec<Value>, String>,
    policy: Result<(), PolicyError>,
    threads: HashMap<String, Value>,
    /// The base parts of the write-back digest for a local folder run.
    write_back_parts: Option<[Value; 3]>,
    crew: Crew,
}

async fn facts(state: &Shared, run: &Value) -> ApiResult<Facts> {
    let (run, st) = (run.clone(), state.clone());
    state
        .db
        .call(move |conn| {
            let positions = Positions::of_run(conn, s(&run, "runId"), &arr(&run["attempts"]));
            let crew = Crew::read(&st, conn, s(&run, "supervisorId"), Some(&run["policy"]), lineup::asked_of(&run), positions)?;
            let mut ids: Vec<String> = run["taskThreads"]
                .as_object()
                .map(|m| m.values().filter_map(|v| v.as_str().map(str::to_string)).collect())
                .unwrap_or_default();
            ids.extend(arr(&run["attempts"]).iter().filter_map(|a| a["threadId"].as_str().map(str::to_string)));
            let mut threads = HashMap::new();
            for id in ids {
                if let Some(t) = runs::get_thread(conn, &id)? {
                    threads.insert(id, t);
                }
            }
            let write_back_parts = if run["targetKind"] == LOCAL_FOLDER { Some(super::shown::write_back_parts(conn, &run)?) } else { None };
            Ok(Facts {
                approved: assert_approved(conn, &run).map(|(t, _)| t),
                policy: check_policy(conn, &run),
                threads,
                write_back_parts,
                crew,
            })
        })
        .await
}

fn set(row: &mut Value, status: &str, reason: &str) {
    row["status"] = json!(status);
    row["reason"] = json!(reason);
}

/// `RunRecovery.inspect`.
pub async fn inspect(state: &Shared, run: &Value, agents: &[Value], active: bool) -> ApiResult<Inspection> {
    // Of this one check of this one run, and gone with it: the next one asks Git again.
    let answers = Answers::of_one_check(git_run::GIT_TIME_LIMIT);
    let mut found = inspect_with(state, run, agents, active, &answers).await?;
    if active {
        return Ok(found);
    }
    // With a delivery that the candidate did not take there is nothing to go on with, whatever else was cut short.
    let spent = carry_on::open(run) && (has_stage_refused(run) || offer_to_go_on(state, run, agents, &answers, &mut found).await?);
    let mut actions = arr(&found.preview["actions"]).to_vec();
    actions.retain(|a| a == "end" || a == "dismiss");
    // The buttons by the names they have on the card.
    let way_out = match actions.iter().any(|a| a == "end") {
        true => "可以点“保留现场并结束”来收掉这一轮。",
        false if !actions.is_empty() => "可以点“不采纳建议”来收起这张卡片，这一轮保持原样。",
        false => "",
    };
    if let Some(told) = carry_on::left_behind(run, false) {
        found.preview["reason"] = json!(format!("{}\n{told}", s(&found.preview, "reason")));
    }
    super::kept_refs::append_kept_refs(state, run, &mut found.preview).await;
    if let Some(why) = super::late::held_up(state, s(run, "runId"), way_out).await {
        found.preview["actions"] = json!(actions);
        found.preview["reason"] = json!(why);
    }
    // Wherever the user decides about it, whatever else there is to say.
    if let Some(told) = unfinished_of(run) {
        let told = if spent { QuotaStop::without_going_on(&told) } else { told };
        found.preview["reason"] = json!(format!("{}\n{told}", s(&found.preview, "reason")));
        found.preview["unfinished"] = json!(told);
    }
    Ok(found)
}

/// Adds "续做" to what the user can do with a run that waits with work cut short, or says why it cannot go on.
/// Whether that is since the tries are used up.
async fn offer_to_go_on(state: &Shared, run: &Value, agents: &[Value], answers: &Answers, found: &mut Inspection) -> ApiResult<bool> {
    if arr(&found.preview["actions"]).iter().any(|a| a == "prepare") {
        return Ok(false); // the check of it comes first
    }
    if s(&found.preview, "reason").starts_with(LANDED) {
        return Ok(false); // it is where it was to go
    }
    let other = inspect_with(state, &carry_on::as_interrupted(run), agents, false, answers).await?;
    let redo = carry_on::tasks(run);
    let mut rows = arr(&other.preview["tasks"]);
    let again = |row: &Value| row["status"] != "reuse" || redo.iter().any(|id| row["id"] == id.as_str());
    let to_do: Vec<&Value> = rows.iter().filter(|r| again(r)).collect();
    let waiting = found.preview["phase"] != "REVIEWED" && found.preview["phase"] != "INTERRUPTED";
    let can = arr(&other.preview["actions"]).iter().any(|a| a == "resume");
    let spent = to_do.iter().find(|r| r["remaining"].as_i64().unwrap_or(0) == 0);
    let nobody = to_do.iter().find(|r| arr(&r["routes"]).is_empty());
    let refused = match (can, spent, nobody) {
        // The same finding stops all of it, and was told.
        (false, ..) if s(&found.preview, "reason").contains(s(&other.preview, "reason")) => {
            if found.resume_refused.is_none() {
                found.resume_refused = other.resume_refused.clone();
            }
            if found.unread.is_none() {
                found.unread = other.unread.clone();
            }
            Some(String::new())
        }
        (false, ..) => {
            if found.resume_refused.is_none() {
                found.resume_refused = other.resume_refused.clone();
            }
            if found.unread.is_none() {
                found.unread = other.unread.clone();
            }
            Some(format!("\n现在不能续做：{}", s(&other.preview, "reason")))
        }
        (true, Some(row), _) => {
            Some(format!("\n“{}”已用尽 {} 次尝试。{}", s(row, "title"), row["attempts"], carry_on::what_now(run, Tries::NONE)))
        }
        (true, None, Some(row)) => match other.halted_by_task.get(s(row, "id")) {
            Some(why) => {
                let msg = if other.unread.is_some() {
                    format!("现在不能续做。{why}")
                } else {
                    format!("现在不能续做：“{}”按组织架构不能派工。{why}", s(row, "title"))
                };
                found.resume_refused = Some(msg.clone());
                if found.unread.is_none() {
                    found.unread = other.unread.clone();
                }
                Some(format!("\n{msg}"))
            }
            None => Some(format!("\n现在不能续做：没有能做“{}”的成员和模型，请检查成员、额度和设置后重新核对。", s(row, "title"))),
        },
        (true, None, None) => None,
    };
    if waiting {
        found.preview["reason"] = json!(match s(run, "phase") {
            "NEEDS_REWORK" => "复核要求返工，没有合入。因为有成员的交付可能没做完，软件没有自动重做，等你决定。",
            _ => "这一轮没有通过验收，没有合入。因为有成员的交付可能没做完，软件没有自动重做，等你决定。",
        });
        // Its advice is not to start again for now: this is the user's to say.
        found.preview.as_object_mut().map(|m| m.remove("suggestion"));
        let mut actions = arr(&found.preview["actions"]);
        if !actions.iter().any(|a| a == "dismiss") {
            actions.push(json!("dismiss"));
            found.preview["actions"] = json!(actions);
        }
    }
    if let Some(why) = refused {
        found.preview["reason"] = json!(format!("{}{why}", s(&found.preview, "reason")));
        return Ok(can && spent.is_some());
    }
    let ids: Vec<Value> = to_do.iter().map(|r| r["id"].clone()).collect();
    for row in rows.iter_mut().filter(|r| r["status"] == "reuse" && ids.contains(&r["id"])) {
        row["reason"] = json!("交付文件已核对。点“续做”会从这份交付往下重做这个任务");
    }
    let mut actions = arr(&found.preview["actions"]);
    let at = actions.iter().position(|a| a == "end" || a == "dismiss").unwrap_or(actions.len());
    actions.insert(at, json!("resume"));
    if waiting {
        found.integration = other.integration;
    }
    found.preview["tasks"] = json!(rows);
    found.preview["actions"] = json!(actions);
    found.preview["continues"] = json!({"tasks": ids, "shown": other.preview["shown"]});
    Ok(false)
}

/// Nothing below may change a repository: what Git answered once is taken to hold until the end.
pub(super) async fn inspect_with(state: &Shared, run: &Value, agents: &[Value], active: bool, answers: &Answers) -> ApiResult<Inspection> {
    let facts = facts(state, run).await?;
    let thread = |id: &str| facts.threads.get(id);
    let prepare = run["settled"] == true && carry_on::prepares(run);
    let tasks = arr(&run["tasks"]);
    let locks = run["lockedAgentIds"].as_object().cloned().unwrap_or_default();
    let mut rows: Vec<Value> = tasks
        .iter()
        .map(|task| {
            let id = s(task, "id");
            let attempts = attempts_of(run, id);
            let last = attempts.last();
            let th = thread(s(&run["taskThreads"], id));
            let status = if active && th.is_none_or(|t| t["status"] != "PENDING") {
                if th.is_some_and(|t| t["status"] == "DONE") { "reuse" } else { "running" }
            } else {
                "pending"
            };
            let saved = th.and_then(|t| t["maxAttempts"].as_i64());
            let limit = position_limits::limit_for(&facts.crew, run, task, saved, lineup::lock_of(&locks, id), last);
            let agent = locks.get(id).cloned().or_else(|| last.map(|l| l["agentId"].clone())).unwrap_or_else(|| task["agentId"].clone());
            let reason = if active { th.and_then(|t| t["latestLine"].as_str()).unwrap_or("等待派发") } else { "尚未启动" };
            let mut row = json!({"id": id, "title": task["title"], "status": status, "agentId": agent, "attempts": attempts.len(),
                "remaining": retries_left(&attempts, limit), "files": [], "reason": reason});
            let tries = tries_of(&attempts, limit);
            if tries.least < tries.most {
                row["remainingRange"] = json!([tries.least, tries.most]);
            }
            row
        })
        .collect();
    let expected = run["candidateSha"].as_str().or(run["originalSha"].as_str()).unwrap_or_default();
    let mut preview = json!({"sessionId": run["sessionId"], "runId": run["runId"],
        "workspace": if run["workspaceKey"].is_string() { &run["workspaceKey"] } else { &run["workspace"] },
        "goal": run["goal"], "phase": run["phase"], "revision": run["revision"].as_i64().unwrap_or(0), "expectedSha": expected,
        "candidateBranch": run["candidateBranch"], "tasks": [], "reason": "缺少完整审批或执行记录，仅可查看", "actions": []});
    let local = run["targetKind"] == LOCAL_FOLDER;
    if local {
        preview["targetKind"] = json!(LOCAL_FOLDER);
        if run["writeBack"].is_object() {
            preview["writeBack"] = publish::shown(&run["writeBack"]);
        }
    }
    if preview["candidateBranch"].is_null() {
        preview.as_object_mut().map(|m| m.remove("candidateBranch"));
    }
    let mut actions: Vec<&str> = vec![];
    let mut integration: Option<Arc<RunIntegration>> = None;
    let mut unrecorded_head: Option<String> = None;
    let unread = facts.crew.positions.unread_info().map(|(why, code)| (why.to_string(), code));
    let finish = |mut preview: Value,
                  rows: Vec<Value>,
                  actions: Vec<&str>,
                  integration,
                  resume_refused: Option<String>,
                  halted_by_task: HashMap<String, String>,
                  unread: Option<(String, Option<&'static str>)>,
                  delivered: Vec<(String, String, Vec<String>)>,
                  unrecorded_head: Option<String>| {
        preview["tasks"] = json!(rows);
        preview["actions"] = json!(actions);
        Ok(Inspection { preview, integration, resume_refused, halted_by_task, unread, delivered, unrecorded_head })
    };
    let has_refused = s(run, "phase") == "INTERRUPTED" && position_limits::has_refused(run);
    if (run["cancelled"] == true && !has_refused) || run["schemaVersion"] != 1 {
        for row in &mut rows {
            set(row, "blocked", "仅有历史记录");
        }
        return finish(preview, rows, actions, None, None, HashMap::new(), None, vec![], None);
    }
    let has_stage_refusal = !has_refused && !active && has_stage_refused(run);
    if has_stage_refusal {
        return inspect_stage_refused(run, &facts, answers, preview, rows, unread).await;
    }
    if reviewed_by_another(run) && !active {
        for row in &mut rows {
            set(row, "blocked", "做完了，这一轮不会合入");
        }
        preview["reason"] = json!(format!("{}取用后可以点“保留现场并结束”收掉这一轮。", recovery_state::told_of_another(run, agents)));
        return finish(preview, rows, vec!["end"], None, None, HashMap::new(), unread, vec![], None);
    }
    if passed_without_plan(run) && !active {
        rows.iter_mut().for_each(|row| set(row, "blocked", "做完了，复核通过，不会自动放进你的项目"));
        preview["reason"] = json!(super::kept_refs::card_without_plan(answers, run).await);
        return finish(preview, rows, vec!["end"], None, None, HashMap::new(), unread, vec![], None);
    }
    if !present(run, "planId") {
        if !has_refused || active {
            for row in &mut rows {
                set(row, "blocked", "仅有历史记录");
            }
            return finish(preview, rows, actions, None, None, HashMap::new(), None, vec![], None);
        }
        return inspect_planless_refused(run, &facts, answers, preview, rows, unread).await;
    }
    if run[take_back::NOT_BEGUN] == true {
        for row in &mut rows {
            set(row, "blocked", "没有开始");
        }
        preview["reason"] = json!(format!("这一轮没有开始，没有交给任何成员，项目没有任何改动。原因：{}", s(run, "summary")));
        return finish(preview, rows, vec![], None, None, HashMap::new(), None, vec![], None);
    }
    let phase = s(run, "phase");
    let blocked_passed = blocked_after_review(run);
    let reviewing = (phase == "BLOCKED" && !blocked_passed) || phase == "NEEDS_REWORK";
    // A run on a local folder can always be ended: until then it keeps the copy where it is.
    if !active && (!reviewing || local) {
        actions.push("end");
    }
    // The user ended one of its tasks: that is not offered again, and without it nothing is merged.
    if has_ended_task(run) {
        for row in rows.iter_mut().filter(|r| arr(&run["endedTasks"]).contains(&r["id"])) {
            set(row, "blocked", "你已经中止了这个任务，不会重做");
        }
        if !active && !has_refused {
            preview["reason"] = json!("你中止了其中的任务，这一轮不会再继续，也不会合入。可以结束这一轮。");
            return finish(preview, rows, actions, None, None, HashMap::new(), None, vec![], None);
        }
    }
    let mut invalidated: Vec<String> = vec![];
    // Tasks their member's position holds, those another member has by now, and what only has to be said.
    let (mut held, mut moved, mut to_tell): (Vec<ByPosition>, Vec<String>, Vec<ByPosition>) = (vec![], vec![], vec![]);
    let mut delivered: Vec<(String, String, Vec<String>)> = vec![];
    let mut stage_refused_notes: Vec<String> = vec![];
    let mut exit_models: HashMap<String, String> = HashMap::new();
    // The first task positions let nobody go on with, and why.
    let mut halted: Option<(String, String)> = None;
    let mut halted_by_task: HashMap<String, String> = HashMap::new();
    if active {
        for row in &rows {
            if let Some(last) = last_attempt(run, s(row, "id"))
                && row["status"] == "pending"
                && last["checkpoint"].is_object()
            {
                exit_models.insert(s(row, "id").into(), s(&last["checkpoint"], "model").into());
            }
        }
    }
    let checked: Result<Option<&str>, String> = async {
        let approved = facts.approved.clone()?;
        let base = git_base(run)?;
        if !active && (prepare || !reviewing) {
            crate::git_version::need(&state.data_dir).await?;
            let (head, unclean) = match git_run::check_target_in(answers, &base).await {
                Ok(head) => (head, None),
                Err(e) => match e.clone() {
                    GitError::Unclean { head } => (head, Some(e.to_string())),
                    _ => return Err(e.to_string()),
                },
            };
            if head == base.original_sha
                && let Some(why) = unclean
            {
                return Err(left_by_a_merge(run, &base).await.unwrap_or(why));
            }
            facts.policy.clone().map_err(|e| if blocked_passed { still_there(&e, local) } else { e.message().to_string() })?;
            if head != base.original_sha {
                let candidate = s(run, "candidateSha");
                let reviewed = has_review(run) && run["review"]["sha"] == candidate && !candidate.is_empty();
                let stands = if reviewed {
                    let workspace = Path::new(&base.workspace);
                    git_run::holds(answers, workspace, &base.original_sha, candidate, &head).await.map_err(|e| e.to_string())?
                } else {
                    false
                };
                return match stands {
                    true if s(run, "publishIntent") == candidate && (run["interruptedPhase"] == "PUBLISHING" || phase == "PUBLISHED") => {
                        Ok(Some("published"))
                    }
                    true if may_check_target(run) && run["allowAutoPublish"] == true => {
                        Err("原目标已包含验收结果。在交付记录里点“只核对目标”就能补记。".into())
                    }
                    true => Err("原目标已包含验收结果，不用再合入，可以结束这一轮。".into()),
                    false => Err(unclean.unwrap_or("原目标已前进，请保留候选并人工核对".into())),
                };
            }
            if phase == "PUBLISHED" {
                return Err("当前目标与已记录合入结果不一致".into());
            }
            if run["creatingCandidate"] == true {
                return Err("候选创建结果未知，请人工核对".into());
            }
            let (branch, path, sha) = (s(run, "candidateBranch"), s(run, "candidatePath"), s(run, "candidateSha"));
            if !branch.is_empty() && !path.is_empty() && !sha.is_empty() {
                let reconnected = match RunIntegration::reconnect_in(answers, &base, Path::new(path), branch, sha).await {
                    Ok(r) => Ok(r),
                    Err(e @ GitError::NoAnswer(_)) => Err(e),
                    Err(first_err) if has_refused => {
                        let pending: Vec<(std::path::PathBuf, String, String, Option<super::readback::Blobs>)> =
                            position_limits::refused_tasks(run)
                                .into_iter()
                                .filter_map(|id| last_attempt(run, &id))
                                .filter_map(|a| {
                                    let blobs = match a[position_limits::REFUSED].get("blobs") {
                                        None | Some(Value::Null) => None,
                                        Some(v) => Some(serde_json::from_value(v.clone()).ok()?),
                                    };
                                    Some((
                                        std::path::PathBuf::from(s(&a, "path")),
                                        s(&a, "branch").to_string(),
                                        s(&a, "input").to_string(),
                                        blobs,
                                    ))
                                })
                                .collect();
                        match git_run::unrecorded_recollect_head(answers, &base, Path::new(path), branch, sha, &pending).await {
                            Ok(Some(actual_sha)) => {
                                unrecorded_head = Some(actual_sha.clone());
                                RunIntegration::reconnect_in(answers, &base, Path::new(path), branch, &actual_sha).await
                            }
                            Ok(None) => Err(first_err),
                            Err(e @ GitError::NoAnswer(_)) => Err(e),
                            Err(GitError::Failed(_))
                            | Err(GitError::NoStart(_))
                            | Err(GitError::DeliveryChanged(_))
                            | Err(GitError::OutOfScope { .. })
                            | Err(GitError::Unclean { .. }) => Err(first_err),
                        }
                    }
                    Err(first_err) => Err(first_err),
                };
                integration = Some(Arc::new(reconnected.map_err(|e| e.to_string())?));
            } else if run["interruptedPhase"] != "PREPARING"
                || !branch.is_empty()
                || !path.is_empty()
                || !sha.is_empty()
                || !arr(&run["attempts"]).is_empty()
            {
                return Err("缺少候选工作树记录".into());
            }
            let mapped: Vec<String> = run["taskThreads"]
                .as_object()
                .map(|m| m.values().map(|v| v.as_str().unwrap_or_default().to_string()).collect())
                .unwrap_or_default();
            let thread_ids = arr(&run["threadIds"]);
            if mapped.iter().collect::<HashSet<_>>().len() != mapped.len()
                || thread_ids.len() != mapped.len()
                || mapped.iter().any(|t| !thread_ids.contains(&json!(t)))
                || arr(&run["attempts"]).iter().any(|a| !tasks.iter().any(|t| t["id"] == a["taskId"]))
            {
                return Err("任务和线程映射不完整".into());
            }
            for row in rows.iter_mut() {
                let id = s(row, "id").to_string();
                if has_ended_task(run) && arr(&run["endedTasks"]).contains(&row["id"]) {
                    continue;
                }
                let task = approved.iter().find(|t| t["id"] == id.as_str()).cloned().unwrap_or(Value::Null);
                let tid = s(&run["taskThreads"], &id).to_string();
                let th = thread(&tid);
                if (!tid.is_empty() && th.is_none_or(|t| t["sessionId"] != run["sessionId"])) || (tid.is_empty() && integration.is_some()) {
                    return Err("原执行线程缺失".into());
                }
                let Some(attempt) = last_attempt(run, &id) else { continue };
                if attempt["invalidated"] == true && present(&attempt, "exitedAt") {
                    invalidated.push(id);
                    continue;
                }
                let attempts = row["attempts"].as_i64().unwrap_or(0);
                let queued = !tid.is_empty()
                    && th.is_some_and(|t| {
                        attempt["checkpoint"]["pendingThreadId"] == tid.as_str()
                            && run["resumed"] == true
                            && !present(t, "worktreePath")
                            && !present(t, "receipt")
                            && t["attempt"].as_i64() == Some(attempts + 1)
                    })
                    && !arr(&run["attempts"]).iter().any(|a| a["threadId"] == tid.as_str());
                let source = if queued { thread(s(&attempt, "threadId")) } else { th };
                let Some(integ) = integration
                    .clone()
                    .filter(|_| present(&attempt, "exitedAt") && th.is_some() && (queued || attempt["threadId"] == tid.as_str()))
                else {
                    set(row, "blocked", "尚不能确认旧执行器已退出或交付记录不完整");
                    row["worktree"] = attempt["path"].clone();
                    if !present(&attempt, "after") && present(&attempt, "path") {
                        match git_run::inspect_attempt(
                            answers,
                            &base,
                            Path::new(s(&attempt, "path")),
                            s(&attempt, "branch"),
                            s(&attempt, "input"),
                        )
                        .await
                        {
                            Ok((files, diff)) => {
                                row["files"] = json!(files);
                                row["diff"] = json!(diff);
                            }
                            Err(_) => row["reason"] = json!("尚不能确认旧执行器已退出或交付记录不完整，旧工作树不可核对"),
                        }
                    }
                    continue;
                };
                if attempt["invalidated"] == true {
                    invalidated.push(id);
                    continue;
                }
                let th = th.cloned().unwrap_or(Value::Null);
                if present(&attempt, "after")
                    && present(&attempt, "before")
                    && attempt["receipt"] == "PASSED"
                    && th["receipt"]["status"] == "PASSED"
                    && attempt["exitCode"] == 0
                {
                    let merging = phase == "REVIEWED"
                        || blocked_passed
                        || run["interruptedPhase"] == "PUBLISHING"
                        || (phase == "INTERRUPTED" && run["blockReason"] == position_limits::SCOPE_REFUSED);
                    let (mut files, mut refused) = position_limits::verify(&facts.crew, &integ, answers, &attempt, &task, merging).await?;
                    let mut delivered_member = s(&attempt, "agentId").to_string();
                    // Left as it was by the member that went on with it: what it stands for is the delivery before.
                    let earlier = |a: &Value| a["receipt"] == "PASSED" && present(a, "after") && a["before"] != a["after"];
                    if refused.is_none()
                        && files.is_empty()
                        && attempt["before"] == attempt["after"]
                        && let Some(a) = attempts_of(run, &id).into_iter().rfind(earlier)
                    {
                        delivered_member = s(&a, "agentId").to_string();
                        (files, refused) = position_limits::verify(&facts.crew, &integ, answers, &a, &task, merging).await?;
                    }
                    if merging {
                        let mut all = files.clone();
                        if let Some(ref r) = refused {
                            for f in &r.files {
                                if !all.contains(f) {
                                    all.push(f.clone());
                                }
                            }
                        }
                        delivered.push((id.clone(), delivered_member, all));
                    }
                    match refused {
                        Some(refused) if merging => to_tell.push(refused),
                        Some(refused) => {
                            let lock = lineup::lock_of(&locks, &id).filter(|lock| attempt["agentId"] != *lock);
                            if lock.is_some_and(|lock| position_limits::takes_on(&facts.crew, &task, &refused, lock)) {
                                moved.push(id.clone());
                                invalidated.push(id);
                            } else {
                                set(row, "blocked", &refused.reason());
                                row["files"] = json!(files);
                                held.push(refused);
                            }
                            continue;
                        }
                        None => {}
                    }
                    let stale = arr(&task["dependsOn"]).iter().any(|dep| {
                        let dep = dep.as_str().unwrap_or_default();
                        last_attempt(run, dep).is_none_or(|src| {
                            !present(&src, "after") || src["invalidated"] == true || src["after"] != attempt["dependencies"][dep]
                        })
                    });
                    if stale || (task["role"] == "verify" && attempt["input"] != run["candidateSha"]) {
                        invalidated.push(id);
                        continue;
                    }
                    if files.is_empty() && (task["role"] == "implement" || task["role"] == "docs") {
                        return Err("写入任务缺少可核对的文件变更".into());
                    }
                    row["status"] = json!("reuse");
                    row["sha"] = attempt["after"].clone();
                    row["reason"] = json!(if files.is_empty() { "复用原输入上的只读回执" } else { "交付文件已核对" });
                    row["files"] = json!(files);
                } else if !present(&attempt, "after") && !present(&attempt, "before") && attempt["receipt"] != "PASSED" {
                    row["worktree"] = attempt["path"].clone();
                    let (files, diff) = git_run::inspect_attempt(
                        answers,
                        &base,
                        Path::new(s(&attempt, "path")),
                        s(&attempt, "branch"),
                        s(&attempt, "input"),
                    )
                    .await
                    .map_err(|e| e.to_string())?;
                    row["files"] = json!(files);
                    row["diff"] = json!(diff);
                    if attempt[position_limits::REFUSED].is_object() {
                        match position_limits::verify_refused(&facts.crew, &attempt, &task, &files) {
                            Some(refused) => {
                                let lock = lineup::lock_of(&locks, &id).filter(|lock| attempt["agentId"] != *lock);
                                if run["cancelled"] != true
                                    && !has_ended_task(run)
                                    && lock.is_some_and(|lock| position_limits::takes_on(&facts.crew, &task, &refused, lock))
                                {
                                    moved.push(id.clone());
                                    invalidated.push(id);
                                } else {
                                    set(row, "blocked", &refused.reason());
                                    held.push(refused);
                                }
                            }
                            None if run["cancelled"] == true || has_ended_task(run) => {
                                set(row, "blocked", "这一轮已被中止，不会重收；成果目录仍保留");
                            }
                            None => set(row, "retry", "职位限制已放宽，可以继续重新收下保留的工作目录内容"),
                        }
                        continue;
                    }
                    set(row, "retry", "已退出，保留旧工作树并另开一次尝试");
                    let cp = &attempt["checkpoint"];
                    if cp.is_object() {
                        let src = source.cloned().unwrap_or(Value::Null);
                        let code = attempt["exitCode"].as_i64().unwrap_or(0);
                        if cp["kind"] != "cli-exit"
                            || !cp["model"].is_string()
                            || code == 0
                            || !locks.get(&id).is_some_and(runs::truthy)
                            || attempt["receipt"] != "FAILED"
                            || src["sessionId"] != run["sessionId"]
                            || src["receipt"]["status"] != "FAILED"
                            || src["agentId"] != attempt["agentId"]
                            || src["worktreePath"] != attempt["path"]
                            || src["status"] != "FAILED"
                        {
                            return Err("CLI 退出记录与原任务不一致".into());
                        }
                        row["checkpoint"] = json!({"agentId": attempt["agentId"], "exitCode": code});
                        exit_models.insert(id.clone(), s(cp, "model").into());
                        row["reason"] = json!("未交付，旧工作树仅供核对。续做从已核对的候选开始。");
                    }
                } else if let Some(note) = carry_on::stage_refused_note(&attempt) {
                    row["worktree"] = attempt["path"].clone();
                    let inspect_note = match git_run::inspect_attempt(
                        answers,
                        &base,
                        Path::new(s(&attempt, "path")),
                        s(&attempt, "branch"),
                        s(&attempt, "input"),
                    )
                    .await
                    {
                        Ok((files, diff)) => {
                            row["files"] = json!(files);
                            row["diff"] = json!(diff);
                            None
                        }
                        Err(error) => Some(format!("（工作树核对未完成：{error}）")),
                    };
                    let row_reason = match inspect_note {
                        Some(extra) => format!("{note}{extra}"),
                        None => note.clone(),
                    };
                    set(row, "blocked", &row_reason);
                    let title = s(&task, "title");
                    let label = if title.is_empty() { id.as_str() } else { title };
                    stage_refused_notes.push(format!("“{label}”：{note}"));
                } else {
                    return Err("交付记录不完整，不能判定是否已集成".into());
                }
            }
            let mut roots = invalidated.clone();
            roots.extend(exit_models.keys().cloned());
            let hit = affected(&tasks, &roots);
            let statuses: HashMap<String, String> = rows.iter().map(|r| (s(r, "id").to_string(), s(r, "status").to_string())).collect();
            let mut statuses = statuses;
            for row in rows.iter_mut() {
                let id = s(row, "id").to_string();
                if row["status"] == "blocked" {
                    continue;
                }
                if hit.contains(&id) && !row["checkpoint"].is_object() {
                    let status = if row["attempts"].as_i64().unwrap_or(0) > 0 { "retry" } else { "waiting" };
                    let changed = "前置或验收输入已变化，需重新执行";
                    set(row, status, if moved.contains(&id) { "已改派，由新的成员在现有内容上重做" } else { changed });
                    row.as_object_mut().map(|m| m.remove("sha"));
                }
                if row["status"] != "reuse" && row["remaining"].as_i64().unwrap_or(0) == 0 {
                    let task = tasks.iter().find(|t| t["id"] == id.as_str()).unwrap_or(&Value::Null);
                    let last = last_attempt(run, &id);
                    let made = row["attempts"].as_i64().unwrap_or(0);
                    let reason = match ByPosition::spent(&facts.crew, task, lineup::lock_of(&locks, &id), last.as_ref(), made) {
                        Some(spent) => {
                            let reason = spent.reason();
                            held.push(spent);
                            reason
                        }
                        None => format!("已用尽 {} 次尝试", row["attempts"]),
                    };
                    set(row, "blocked", &reason);
                }
                let task = tasks.iter().find(|t| t["id"] == id.as_str());
                if row["status"] == "pending"
                    && task.is_some_and(|t| {
                        arr(&t["dependsOn"]).iter().any(|d| statuses.get(d.as_str().unwrap_or_default()).is_none_or(|st| st != "reuse"))
                    })
                {
                    set(row, "waiting", "等待前置交付");
                }
                statuses.insert(id, s(row, "status").to_string());
            }
            let all_reuse = rows.iter().all(|r| r["status"] == "reuse");
            let stopped = run["cancelled"] == true || has_ended_task(run);
            if let Some(first) = held.first() {
                // Its own reason and its own way out. With another task in the way nobody can go on after that either.
                let alone = !stopped && rows.iter().all(|r| r["status"] != "blocked" || held.iter().any(|h| r["id"] == h.task.as_str()));
                let suggestion = position_limits::way_out(&facts.crew, run, agents, &rows, &exit_models, first, alone && !prepare);
                if !actions.contains(&"end") {
                    actions.push("end");
                }
                if !arr(&suggestion["alternatives"]).is_empty() {
                    actions.push("reassign");
                }
                // A task that waits for these and that nobody may take either is told as it is without them.
                let waits = |id: &str| rows.iter().any(|r| r["id"] == id && r["status"] != "reuse" && r["status"] != "blocked");
                let next = lineup::resumed(&facts.crew, run).into_iter().find(|(id, next)| next.entries.is_empty() && waits(id));
                let barred = if stopped {
                    None
                } else {
                    next.and_then(|(id, _)| {
                        let task = tasks.iter().find(|t| t["id"] == id.as_str())?;
                        let why = facts.crew.barred(task, lineup::lock_of(&locks, &id))?;
                        Some(format!("现在继续不了：“{}”按组织架构不能派工。{why}", s(task, "title")))
                    })
                };
                preview["reason"] = json!(format!("{}{}", barred.unwrap_or_default(), s(&suggestion, "reason")));
                preview["suggestion"] = suggestion;
            } else if stopped {
                if !actions.contains(&"end") {
                    actions.push("end");
                }
                preview["reason"] = json!("这一轮已被中止，不会再继续，也不会合入。可以结束这一轮。");
            } else if !stage_refused_notes.is_empty() {
                if !actions.contains(&"end") {
                    actions.push("end");
                }
                preview["reason"] =
                    json!(format!("{}。确认处理或取用后，可以在恢复区点“保留现场并结束”收掉这一轮。", stage_refused_notes.join("；")));
            } else if rows.iter().any(|r| r["status"] == "blocked") {
                preview["reason"] = json!("有任务无法安全续做，请核对现场");
            } else if tasks.iter().any(|t| {
                exit_models.get(s(t, "id")).is_some_and(|m| {
                    let lock = locks.get(s(t, "id")).cloned().unwrap_or(Value::Null);
                    !can_resume_with(t, agents.iter().find(|a| a["id"] == lock), m)
                })
            }) {
                preview["reason"] = json!("接手成员不可用或模型费用档已升高，请重新核对成员。");
            } else if prepare {
                if rows.is_empty() || !all_reuse || integration.is_none() {
                    return Err("无法复用全部交付".into());
                }
                actions.push("prepare");
                preview["reason"] = json!("离线准备并只重验原提交，不重新派工、不自动合入");
            } else if phase == "REVIEWED"
                || blocked_passed
                || (phase == "INTERRUPTED"
                    && (run["interruptedPhase"] == "PUBLISHING" || run["blockReason"] == position_limits::SCOPE_REFUSED))
            {
                if !all_reuse
                    || !has_review(run)
                    || (!blocked_passed
                        && run["resumed"] != true
                        && !super::delivery::held(run)
                        && run["publishIntent"] != run["candidateSha"]
                        && run["blockReason"] != position_limits::SCOPE_REFUSED)
                {
                    return Err("缺少与候选一致的验收记录".into());
                }
                actions.push("publish");
                let blocked_summary =
                    blocked_passed.then(|| s(run, "summary").split("\n\n").next().unwrap_or_default().trim()).filter(|m| !m.is_empty());
                // What was in the way then need not be there any more: a click asks anew.
                let blocked_summary = blocked_summary.map(|why| {
                    let what = if local { "写回你的文件夹" } else { "合入" };
                    format!("已通过复核，成果还在，等你决定。上次没有自动{what}，当时的情况：{why}")
                });
                preview["reason"] = json!(blocked_summary.as_deref().unwrap_or("已通过复核，等待确认合入"));
                let notices = position_limits::notices(&to_tell);
                if local {
                    if let Some(parts) = &facts.write_back_parts {
                        preview["shown"] = json!(super::shown::write_back_from_parts(parts, &notices));
                    }
                    let record = &run["writeBack"];
                    preview["reason"] = json!(
                        record["message"]
                            .as_str()
                            .filter(|m| !m.is_empty())
                            .or(blocked_summary.as_deref())
                            .unwrap_or("已通过复核，等你确认写回文件夹")
                    );
                    if record["state"] == "conflict" && record["conflicts"].as_array().is_some_and(|c| !c.is_empty()) {
                        actions.push("overwrite");
                    }
                } else if !notices.is_empty() {
                    preview["shown"] = json!(super::shown::publish_git(run, &notices));
                }
                if !notices.is_empty() {
                    preview["positionNotice"] = json!(notices);
                    preview["reason"] =
                        json!(format!("{}。{}", s(&preview, "reason").trim_end_matches('。'), position_limits::notice(&to_tell)));
                }
            } else {
                // Who would go on, and with what: agreed to with the click.
                let lists = lineup::resumed(&facts.crew, run);
                let open = |id: &str| rows.iter().any(|r| r["id"] == id && r["status"] != "reuse");
                let nobody = lists.iter().find(|(id, next)| next.entries.is_empty() && open(id)).map(|(id, _)| id.clone());
                // With nobody there is nothing to agree to: going on would only stop again.
                if nobody.is_none() {
                    actions.push("resume");
                }
                preview["shown"] = json!(super::shown::resume(run, &lists));
                for (id, next) in lists {
                    if next.entries.is_empty()
                        && let Some(task) = tasks.iter().find(|t| t["id"] == id.as_str())
                        && let Some(why) = lineup::halted(&facts.crew, run, task)
                    {
                        halted_by_task.insert(id.clone(), why);
                    }
                    if let Some(row) = rows.iter_mut().find(|r| r["id"] == id.as_str()) {
                        if next.changed {
                            row["agreed"] = json!(lineup::kept(run, &id));
                        }
                        row["routes"] = json!(next.entries);
                    }
                }
                let barred = nobody.as_ref().and_then(|id| {
                    let task = tasks.iter().find(|t| t["id"] == id.as_str())?;
                    Some((s(task, "title"), halted_by_task.get(id)?.clone()))
                });
                halted = nobody.clone().zip(barred.map(|(title, why)| {
                    if facts.crew.positions.is_unread() {
                        format!("现在继续不了。{why}")
                    } else {
                        format!("现在继续不了：“{title}”按组织架构不能派工。{why}")
                    }
                }));
                preview["reason"] = json!(match nobody {
                    _ if let Some((_, why)) = &halted => why.clone(),
                    Some(id) => format!("现在没有能做 {id} 的成员和模型，继续不了。请检查成员、额度和设置后重新核对。"),
                    None if all_reuse => "只重新验收当前候选，不重做实现".into(),
                    None => "继续剩余任务，合入前另行确认".into(),
                });
            }
        }
        if run["dismissed"] != true && run["blockReason"] != "MISSING_DEPENDENCY" && !rows.iter().any(|r| r["status"] == "blocked") {
            let failure = reviewing
                .then(|| {
                    let reasons: Vec<String> =
                        arr(&run["review"]["reasons"]).iter().filter_map(|r| r.as_str().map(str::to_string)).collect();
                    let joined = reasons.join("、");
                    if joined.is_empty() { super::text::js_head(s(run, "summary"), 200).to_string() } else { joined }
                })
                .filter(|f| !f.is_empty());
            let has_failure = failure.is_some();
            // Before it goes on, a run shows all of this at once (`resume`).
            let stuck = tasks
                .iter()
                .filter(|t| active && rows.iter().any(|r| r["id"] == t["id"] && r["status"] == "pending"))
                .find_map(|t| Some((s(t, "id").to_string(), lineup::stuck(&facts.crew, run, t)?)));
            let suggestion = suggest(Adjust {
                tasks: &tasks,
                rows: &rows,
                locks: &locks,
                agents,
                invalidated: &invalidated,
                failure,
                unanswered: run[NO_ANSWER] == true,
                exit_models: &exit_models,
                stuck,
            });
            if let Some(mut sg) = suggestion {
                // Each offer says with which model, and brings its own digest.
                if let Some((why, _)) = facts.crew.positions.unread_info() {
                    sg["alternatives"] = json!([]);
                    sg["reason"] = json!(format!("现在改派不了。{why}"));
                } else if let Some(task) = tasks.iter().find(|t| t["id"] == sg["taskId"]) {
                    // Whom a position keeps from taking over is no offer, but is named with the reason.
                    let against = |a: &Value| facts.crew.against_member(task, s(a, "id"), Way::Recovery);
                    let refused: Vec<Value> = arr(&sg["alternatives"])
                        .into_iter()
                        .filter_map(|a| against(&a).map(|why| json!({"id": a["id"], "name": a["name"], "message": why})))
                        .collect();
                    let offer = |mut a: Value| {
                        let entries = lineup::shown(&facts.crew.takeover(task, a["id"].as_str()));
                        a["shown"] = json!(super::shown::reassign(run, s(task, "id"), s(&a, "id"), &entries));
                        a["routes"] = json!(entries);
                        a
                    };
                    let offers: Vec<Value> = arr(&sg["alternatives"]).into_iter().map(offer).collect();
                    let offers: Vec<Value> = offers.into_iter().filter(|a| !arr(&a["routes"]).is_empty()).collect();
                    if !refused.is_empty() {
                        sg["refused"] = json!(refused);
                        if offers.is_empty() {
                            let own = if sg["kind"] == "exit" { "可确认由原成员重试。" } else { "" };
                            sg["reason"] = json!(format!("{own}{NOBODY_MAY_TAKE_OVER}"));
                        }
                    }
                    sg["alternatives"] = json!(offers);
                }
                // That the run cannot go on as it is comes first: the original member cannot try again then either.
                if let Some((id, why)) = &halted {
                    let then = if facts.crew.positions.is_unread() {
                        ""
                    } else {
                        match sg["alternatives"].as_array() {
                            _ if sg["taskId"] != id.as_str() => s(&sg, "reason"),
                            Some(offers) if !offers.is_empty() => "要继续，请先改派给下面的成员。",
                            _ if sg["refused"].is_array() => NOBODY_MAY_TAKE_OVER,
                            _ => "",
                        }
                    };
                    sg["reason"] = json!(format!("{why}{then}"));
                }
                preview["reason"] = sg["reason"].clone();
                if exit_models.is_empty() {
                    actions.push("dismiss");
                }
                if !has_failure && sg["alternatives"].as_array().is_some_and(|a| !a.is_empty()) {
                    actions.push("reassign");
                }
                preview["suggestion"] = sg;
            }
        }
        Ok(None)
    }
    .await;
    match checked {
        Ok(Some(_)) => {
            preview["reason"] = json!(format!("{LANDED}，只需补记"));
            return finish(preview, rows, vec![], integration, None, HashMap::new(), None, vec![], None);
        }
        Ok(None) => {}
        // Only there to be looked at: what the next run did to the target takes nothing from it.
        Err(_) if !active && has_refused && recovery_state::decision_of(run) == RunDecision::ViewOrEndOnly => {
            return inspect_planless_refused(run, &facts, answers, preview, rows, unread).await;
        }
        Err(message) => {
            preview["reason"] = json!(format!("现场需核对，已暂停操作。{message}"));
            actions.retain(|a| *a == "end");
            // When a half-written local write-back cannot proceed because grants are revoked or unreadable,
            // replace the stale writeBack.message so it never tells the user to click an unavailable button.
            if local
                && publish::is_half(run)
                && let Err(ref policy_err) = facts.policy
                && let Some(wb) = preview.get_mut("writeBack").and_then(Value::as_object_mut)
            {
                let unread = run["writeBack"]["endedAs"] == "unknown";
                let said = if unread { publish::paused_half("", false) } else { paused_half_for_policy(policy_err) };
                wb.insert("message".into(), json!(said));
            }
            for row in rows.iter_mut().filter(|r| r["status"] != "reuse") {
                set(row, "blocked", "等待核对");
            }
        }
    }
    finish(preview, rows, actions, integration, halted.map(|(_, why)| why), halted_by_task, unread, delivered, unrecorded_head)
}

/// The candidate of a run that is only looked at, when it is still as the run left it; otherwise why it cannot be read.
async fn view_candidate(run: &Value, base: Option<&Base>, answers: &Answers) -> Result<RunIntegration, String> {
    let (path, branch, sha) = (s(run, "candidatePath"), s(run, "candidateBranch"), s(run, "candidateSha"));
    let Some(base) = base.filter(|_| !path.is_empty() && !branch.is_empty() && !sha.is_empty()) else {
        return Err("没有候选工作树的完整记录".into());
    };
    RunIntegration::reconnect_in(answers, base, Path::new(path), branch, sha).await.map_err(|error| error.to_string())
}

/// Inspects an ordinary run (planned or planless) whose completed delivery failed to stage into the
/// candidate: shows the retained worktree folder, branch, refusal reason, and offers `end` only.
/// Does not require the target branch head to stay unmoved so subsequent runs do not break this card.
async fn inspect_stage_refused(
    run: &Value,
    facts: &Facts,
    answers: &Answers,
    mut preview: Value,
    mut rows: Vec<Value>,
    unread: Option<(String, Option<&'static str>)>,
) -> ApiResult<Inspection> {
    let refused_ids = stage_refused_tasks(run);
    let mut tasks = arr(&run["tasks"]);
    if rows.is_empty() {
        let mut ids: Vec<String> = Vec::new();
        if let Some(map) = run["taskThreads"].as_object() {
            for k in map.keys() {
                if !ids.contains(k) {
                    ids.push(k.clone());
                }
            }
        }
        for id in &refused_ids {
            if !ids.contains(id) {
                ids.push(id.clone());
            }
        }
        for id in ids {
            let tid = s(&run["taskThreads"], &id);
            let th = facts.threads.get(tid);
            let attempts = attempts_of(run, &id);
            let last = attempts.last();
            let title = th
                .and_then(|t| t["title"].as_str())
                .filter(|t| !t.is_empty())
                .or_else(|| run["goal"].as_str().filter(|g| !g.is_empty()))
                .unwrap_or(&id)
                .to_string();
            let agent = last
                .map(|l| l["agentId"].clone())
                .or_else(|| th.map(|t| t["agentId"].clone()))
                .filter(|v| v.is_string())
                .unwrap_or_else(|| json!(""));
            tasks.push(json!({"id": id, "title": title, "agentId": agent}));
            rows.push(json!({
                "id": id, "title": title, "status": "blocked", "agentId": agent,
                "attempts": attempts.len(), "remaining": 0, "files": [], "reason": ""
            }));
        }
    }
    let base = git_base(run).ok();
    let candidate = view_candidate(run, base.as_ref(), answers).await;
    let mut notes: Vec<String> = Vec::new();
    for row in rows.iter_mut() {
        if let Some(note) = recovery_state::view_row(run, &facts.crew, answers, base.as_ref(), &candidate, row).await {
            let title = tasks.iter().find(|t| t["id"] == row["id"]).map_or(s(row, "id"), |t| s(t, "title"));
            notes.push(format!("“{title}”：{note}"));
        }
    }
    preview["reason"] = json!(format!("{}。确认处理或取用后，可以在恢复区点“保留现场并结束”收掉这一轮。", notes.join("；")));
    preview["tasks"] = json!(rows);
    preview["actions"] = json!(["end"]);
    Ok(Inspection {
        preview,
        integration: None,
        resume_refused: None,
        halted_by_task: HashMap::new(),
        unread,
        delivered: vec![],
        unrecorded_head: None,
    })
}

/// Inspects a run without a `planId` (e.g. `@member` direct dispatch or MCP `dispatch_worker`), or one that is over for
/// good and whose target has moved on, that has unhandled position-refused deliveries: shows real refusal
/// reasons/files/worktree and offers `end` only (no `reassign`, no `resume`, and no mention of "改派").
async fn inspect_planless_refused(
    run: &Value,
    facts: &Facts,
    answers: &Answers,
    mut preview: Value,
    mut rows: Vec<Value>,
    unread: Option<(String, Option<&'static str>)>,
) -> ApiResult<Inspection> {
    let mut tasks = arr(&run["tasks"]);
    let refused_ids = position_limits::refused_tasks(run);
    // Planless runs (`@member` / MCP) do not persist `run["tasks"]` (which `approve.rs` writes);
    // reconstruct task rows from `taskThreads` + `thread_nodes` + `refused_ids` so every refused task is shown.
    if rows.is_empty() {
        let mut ids: Vec<String> = Vec::new();
        if let Some(map) = run["taskThreads"].as_object() {
            for k in map.keys() {
                if !ids.contains(k) {
                    ids.push(k.clone());
                }
            }
        }
        for id in &refused_ids {
            if !ids.contains(id) {
                ids.push(id.clone());
            }
        }
        let locks = run["lockedAgentIds"].as_object().cloned().unwrap_or_default();
        for id in ids {
            let tid = s(&run["taskThreads"], &id);
            let th = facts.threads.get(tid);
            let attempts = attempts_of(run, &id);
            let last = attempts.last();
            let title = th
                .and_then(|t| t["title"].as_str())
                .filter(|t| !t.is_empty())
                .or_else(|| run["goal"].as_str().filter(|g| !g.is_empty()))
                .unwrap_or(&id)
                .to_string();
            let agent = locks
                .get(&id)
                .cloned()
                .or_else(|| last.map(|l| l["agentId"].clone()))
                .or_else(|| th.map(|t| t["agentId"].clone()))
                .filter(|v| v.is_string())
                .unwrap_or_else(|| json!(""));
            let target_files = th.and_then(|t| t.get("targetFiles")).cloned().unwrap_or_else(|| json!([]));
            tasks.push(json!({"id": id, "title": title, "agentId": agent, "targetFiles": target_files}));
            rows.push(json!({
                "id": id, "title": title, "status": "blocked", "agentId": agent,
                "attempts": attempts.len(), "remaining": 0, "files": [], "reason": ""
            }));
        }
    }
    let base = git_base(run).ok();
    let candidate = view_candidate(run, base.as_ref(), answers).await;
    let mut held: Vec<ByPosition> = Vec::new();
    let mut notes: Vec<String> = Vec::new();
    for row in rows.iter_mut() {
        let id = s(row, "id").to_string();
        if has_ended_task(run) && arr(&run["endedTasks"]).contains(&row["id"]) {
            set(row, "blocked", "你已经中止了这个任务，不会重做");
            continue;
        }
        if refused_ids.contains(&id)
            && let Some(attempt) = last_attempt(run, &id)
        {
            row["worktree"] = attempt["path"].clone();
            let recorded_files: Vec<String> =
                arr(&attempt[position_limits::REFUSED]["files"]).into_iter().filter_map(|v| v.as_str().map(str::to_string)).collect();
            let (files, inspect_note) = if let Some(ref base) = base {
                match git_run::inspect_attempt(answers, base, Path::new(s(&attempt, "path")), s(&attempt, "branch"), s(&attempt, "input"))
                    .await
                {
                    Ok((files, diff)) => {
                        row["diff"] = json!(diff);
                        (if files.is_empty() { recorded_files } else { files }, None)
                    }
                    Err(error) => (recorded_files, Some(format!("（工作树核对未完成：{error}）"))),
                }
            } else {
                (recorded_files, Some("（未核对工作树：缺少 Git 基线信息）".to_string()))
            };
            row["files"] = json!(files);
            let by_pos = ByPosition::recorded(
                id.clone(),
                files.clone(),
                position_limits::planless_why(s(&attempt[position_limits::REFUSED], "why")),
            );
            let row_reason = match inspect_note {
                Some(note) => format!("{}{note}", by_pos.reason()),
                None => by_pos.reason(),
            };
            set(row, "blocked", &row_reason);
            held.push(by_pos);
        } else if let Some(note) = recovery_state::view_row(run, &facts.crew, answers, base.as_ref(), &candidate, row).await {
            let title = tasks.iter().find(|t| t["id"] == row["id"]).map_or(s(row, "id"), |t| s(t, "title"));
            notes.push(format!("“{title}”：{note}。"));
        }
    }
    let reasons: Vec<String> = held
        .iter()
        .map(|h| {
            let title = tasks.iter().find(|t| t["id"] == h.task.as_str()).map_or(h.task.as_str(), |t| s(t, "title"));
            format!("“{title}”：{}", h.reason())
        })
        .collect();
    let way = position_limits::way_out_text(position_limits::Reassign::Disallowed, false, false, !held.is_empty(), false);
    let lead = if run["cancelled"] == true { "你中止了这一轮，但有交付被职位限制拦下，未合入。" } else { "" };
    preview["reason"] = json!(format!("{lead}{}{}{way}", notes.concat(), reasons.join("；")));
    preview["tasks"] = json!(rows);
    preview["actions"] = json!(["end"]);
    Ok(Inspection {
        preview,
        integration: None,
        resume_refused: None,
        halted_by_task: HashMap::new(),
        unread,
        delivered: vec![],
        unrecorded_head: None,
    })
}

/// `recoveryAgents`: busy members show as running.
pub async fn agents(state: &Shared, supervisor: &str) -> Vec<Value> {
    let registry = state.orchestrator.registry();
    state
        .agents(Some(supervisor.to_string()))
        .await
        .unwrap_or_default()
        .into_iter()
        .map(|mut a| {
            if registry.busy(s(&a, "id")) {
                a["status"] = json!("RUNNING");
            }
            a
        })
        .collect()
}

/// For a run on a local folder: why nothing can be done with its copy when a removal of the project stopped on its way.
pub(super) async fn stopped_removal(state: &Shared, run: &Value) -> Option<String> {
    if run["targetKind"] != LOCAL_FOLDER {
        return None;
    }
    crate::local::work::stopped_removal(state, s(run, "workspaceKey")).await
}

/// `recoveryPreviews`.
pub async fn previews(state: &Shared, session: &Value, runs_of_session: &[Value]) -> ApiResult<Vec<Value>> {
    let workspace = &session["workspacePath"];
    let agents = agents(state, s(session, "supervisorAgentId")).await;
    let mut out = vec![];
    for run in runs_of_session {
        let key = if run["workspaceKey"].is_string() { &run["workspaceKey"] } else { &run["workspace"] };
        if key != workspace || !visible(state, run) {
            continue;
        }
        let active = run["phase"] == "RUNNING";
        let inspection = inspect(state, run, &agents, active).await?;
        let mut preview = inspection.preview;
        if let Some(why) = stopped_removal(state, run).await {
            preview["reason"] = json!(why);
            if let Some(actions) = preview["actions"].as_array_mut() {
                actions.retain(|one| one == "end" || one == "dismiss");
            }
        }
        let has_prepare = preview["actions"].as_array().is_some_and(|a| a.iter().any(|x| x == "prepare")) || carry_on::open(run);
        let stage_refused = has_stage_refused(run);
        // A run on a local folder that waits for its user, or can only be looked at and ended: always shown.
        let kept = run["targetKind"] == LOCAL_FOLDER && recovery_state::decision_of(run) != RunDecision::None;
        if !kept
            && !blocked_after_review(run)
            && !reviewed_by_another(run)
            && !stage_refused
            && !preview["suggestion"].is_object()
            && !has_prepare
            && (active || run["phase"] == "BLOCKED" || run["phase"] == "NEEDS_REWORK")
        {
            continue;
        }
        out.push(preview);
    }
    Ok(out)
}

/// The project's files are still as a merge of `run` left them that broke off in the middle, or nobody can say
/// whether they are; `None` when they are not.
async fn left_by_a_merge(run: &Value, base: &Base) -> Option<String> {
    let begun = run[MERGE_LEFT] == true || run["interruptedPhase"] == "PUBLISHING";
    // A folder that is not there is told as that.
    if !begun || run["targetKind"] == LOCAL_FOLDER || !Path::new(&base.workspace).is_dir() {
        return None;
    }
    match git_run::left_half(base, s(run, "candidateSha"), s(run, "candidateBranch")).await {
        Ok(left) => left,
        // Taken for the user's own changes, half a result would be committed.
        Err(why) => {
            Some(format!("{why}。上次合入没有做完，没能查清项目文件夹里有没有那时留下的半成品。请先不要提交项目里的改动，稍后再核对一次。"))
        }
    }
}

/// `verifyLanded`: the stored approval and receipts hold, and the target has the commit; read-only.
pub async fn verify_landed(state: &Shared, run: &Value) -> Result<Held, String> {
    let (r, data_dir) = (run.clone(), state.data_dir.clone());
    let checked: Result<Vec<Value>, String> = state
        .db
        .call(move |conn| {
            let check = || -> Result<Vec<Value>, String> {
                let (tasks, _) = assert_approved(conn, &r)?;
                assert_policy_of_landed_at(&data_dir, conn, &r)?;
                let mapped: HashSet<String> = r["taskThreads"]
                    .as_object()
                    .map(|m| m.values().filter_map(|v| v.as_str().map(str::to_string)).collect())
                    .unwrap_or_default();
                let candidate = s(&r, "candidateSha");
                if !has_review(&r)
                    || r["cancelled"] == true
                    || ["repository", "originalBranch", "originalSha", "candidateSha"].iter().any(|k| !present(&r, k))
                    || tasks.is_empty()
                    || returned(&r).len() != tasks.len()
                    || !may_check_target(&r)
                    || mapped.len() != tasks.len()
                    || !arr(&r["attempts"]).iter().any(|a| a["invalidated"] != true && a["after"] == candidate)
                {
                    return Err("候选与审批、检查或验收证据不一致，请重新验收。".into());
                }
                for task in &tasks {
                    let id = s(&r["taskThreads"], s(task, "id")).to_string();
                    let last = last_attempt(&r, s(task, "id")).unwrap_or(Value::Null);
                    if !present(&last, "before")
                        || !present(&last, "input")
                        || arr(&task["dependsOn"]).iter().any(|dep| {
                            let dep = dep.as_str().unwrap_or_default();
                            last_attempt(&r, dep).is_none_or(|p| !present(&p, "after") || last["dependencies"][dep] != p["after"])
                        })
                    {
                        return Err("依赖或提交依据已变化，请重新验收。".into());
                    }
                    let thread = runs::get_thread(conn, &id).map_err(|e| e.message)?.unwrap_or(Value::Null);
                    if !arr(&r["threadIds"]).contains(&json!(id))
                        || thread["sessionId"] != r["sessionId"]
                        || (present(&thread, "runId") && thread["runId"] != r["runId"])
                        || thread["receipt"]["status"] != "PASSED"
                    {
                        return Err("成员交付回执不完整，请重新验收。".into());
                    }
                }
                Ok(tasks)
            };
            Ok(check())
        })
        .await
        .map_err(|e| e.message)?;
    checked?;
    let base = Base {
        workspace: s(run, "workspace").into(),
        repository: s(run, "repository").into(),
        original_branch: s(run, "originalBranch").into(),
        original_sha: s(run, "originalSha").into(),
    };
    match git_run::verify_landing(&base, s(run, "candidateSha")).await {
        Ok(held) => Ok(held),
        Err(e) => Err(left_by_a_merge(run, &base).await.unwrap_or(match e {
            GitError::Unclean { .. } => "原目录有草稿，请先自行保存并清理。".into(),
            GitError::NoAnswer(silent) => format!("{silent}，没能核对目标分支。这次核对没有改动任何东西，请再试一次。"),
            e => e.to_string(),
        })),
    }
}
