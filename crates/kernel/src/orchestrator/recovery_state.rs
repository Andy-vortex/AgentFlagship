//! Single source of truth for whether a stored run is still undecided (holds a potential
//! landing action such as publish/overwrite/resume/prepare/reassign) versus view/end-only.

use std::path::Path;

use serde_json::{Value, json};

use super::carry_on;
use super::delivery::has_review;
use super::git_run::{self, Answers, Base, RunIntegration};
use super::lineup::Crew;
use super::plans::display_name;
use super::position_limits;
use super::runs;
use super::stopping::has_ended_task;
use super::take_back;

/// Recovery card actions that can still land changes onto the user's folder or Git branch.
#[cfg(test)]
pub const LANDING_ACTIONS: [&str; 5] = ["publish", "overwrite", "resume", "prepare", "reassign"];

/// Whether `action` can lead to landing changes on the user's folder or Git branch.
#[cfg(test)]
pub fn is_landing_action(action: &str) -> bool {
    LANDING_ACTIONS.contains(&action)
}

/// Whether a recovery preview's `actions` array contains any landing action.
#[cfg(test)]
pub fn has_landing_action(preview: &Value) -> bool {
    preview["actions"].as_array().is_some_and(|actions| actions.iter().filter_map(Value::as_str).any(is_landing_action))
}

/// Structural decision class of a stored run (from the stored run record alone, before live Git /
/// agent availability checks in `recovery::inspect`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunDecision {
    /// Not a stopped run waiting in recovery (already settled/ended/cancelled/not-begun).
    None,
    /// Visible in recovery for viewing and closing only (`end` / `dismiss`); never lands on target.
    ViewOrEndOnly,
    /// Still holds a potential landing action (`publish`, `overwrite`, `resume`, `prepare`, `reassign`)
    /// or a review-rejected (`sent_back`) decision that keeps a local folder copy pinned.
    CanLand,
}

fn s<'a>(v: &'a Value, key: &str) -> &'a str {
    v[key].as_str().unwrap_or_default()
}

/// Whether a run that ended without a merge still has a review-rejection or carry-on decision.
pub(super) fn sent_back(run: &Value) -> bool {
    let reviewed = run["review"].is_object() && run["review"]["passed"] != true;
    carry_on::open(run) || run["dismissed"] != true && reviewed && !has_ended_task(run)
}

/// The review of `run` passed, its plan was the user's yes to the result, and the candidate is where it was. A plan
/// is needed: without one there is nothing to compare a click with (`approved`). Only a folder that is known to be
/// gone counts as gone.
fn passed_and_kept(run: &Value) -> bool {
    let path = s(run, "candidatePath");
    run["cancelled"] != true
        && runs::truthy(&run["planId"])
        && run["allowAutoPublish"] == true
        && has_review(run)
        && !has_ended_task(run)
        && !s(run, "candidateBranch").is_empty()
        && !path.is_empty()
        && !matches!(Path::new(path).try_exists(), Ok(false))
}

/// A click of the user's on "merge" that was refused after it had been stored (`recovery_ops::confirm`): it can be
/// made again, and nothing else leads to the result.
pub(super) fn merge_refused(run: &Value) -> bool {
    run["publishIntent"] == run["candidateSha"] && passed_and_kept(run)
}

/// Whether a `BLOCKED` run already passed review and still holds its reviewed candidate
/// (blocked only at landing by grant revocation, unreadable policy/org, or reviewer position).
/// Such a run enters recovery so the user can land the paid, verified result once ready,
/// without re-running workers. `finish::report` keeps the candidate of exactly these.
pub(super) fn blocked_after_review(run: &Value) -> bool {
    s(run, "phase") == "BLOCKED"
        && passed_and_kept(run)
        && matches!(s(run, "blockReason"), "CHECK_PERMISSION" | "INSUFFICIENT_EVIDENCE" | "REVIEW_NOT_PERMITTED" | "REVIEW_RANK")
}

/// Whether a `BLOCKED` run has a delivered candidate that stopped before passing review because of
/// reviewer position / permission / availability (`REVIEW_NOT_PERMITTED`, `REVIEW_RANK`, `REVIEW_UNAVAILABLE`).
/// `finish::report` keeps the candidate worktree when planned, and recovery lists these so the user
/// can re-review without re-running workers once restored, or view and end them.
pub(super) fn blocked_before_review(run: &Value) -> bool {
    s(run, "phase") == "BLOCKED"
        && run["cancelled"] != true
        && run["dismissed"] != true
        && !has_review(run)
        && !has_ended_task(run)
        && !s(run, "candidateBranch").is_empty()
        && !s(run, "candidateSha").is_empty()
        && run["candidateSha"] != run["originalSha"]
        && matches!(s(run, "blockReason"), "REVIEW_NOT_PERMITTED" | "REVIEW_RANK" | "REVIEW_UNAVAILABLE")
}

/// A `blocked_before_review` run that has an approved plan and its candidate worktree still on disk,
/// so it can be re-reviewed without re-running workers once permission/supervisor is restored.
pub(super) fn can_re_review(run: &Value) -> bool {
    let path = s(run, "candidatePath");
    blocked_before_review(run) && runs::truthy(&run["planId"]) && !path.is_empty() && !matches!(Path::new(path).try_exists(), Ok(false))
}

/// The review that was given in the end passed, but by another one than the run is recorded for: a run of an earlier
/// version, which began with the plan of the supervisor before. Nothing merges it, as the record does not agree with
/// itself. What its members made was paid for: it is kept, and the recovery list says where it is.
pub(super) fn reviewed_by_another(run: &Value) -> bool {
    let (reviewer, recorded) = (s(&run["quality"], "reviewer"), s(run, "supervisorId"));
    s(run, "phase") == "BLOCKED"
        && run["cancelled"] != true
        && run["dismissed"] != true
        && run["review"]["passed"] == true
        && run["quality"]["state"] == "passed"
        && !reviewer.is_empty()
        && !recorded.is_empty()
        && reviewer != recorded
        && !s(run, "candidateBranch").is_empty()
}

/// The review of `run` passed, and no plan stands behind it: a member was sent straight away (`@member`, the MCP tool).
/// Nobody said yes to its result, so nothing writes or merges it; it stays on its candidate branch. Both fields are on
/// record as what they are: a run that lost its plan id, or one that goes on by a click, is none of these.
pub(super) fn passed_without_plan(run: &Value) -> bool {
    s(run, "phase") == "REVIEWED"
        && run["cancelled"] != true
        && run["resumed"] != true
        && !runs::truthy(&run["planId"])
        && run["allowAutoPublish"] == false
        && has_review(run)
        && !s(run, "candidateBranch").is_empty()
}

/// Why nothing of such a run is in the project. Of what the program did: its user may have taken the result meanwhile.
pub(super) fn told_without_plan(local: bool) -> String {
    let what = if local { "写回你的文件夹" } else { "合入" };
    format!("这一轮的任务是直接派给成员的，没有经过方案批准，结果不会自动{what}，程序没有{what}。")
}

/// Why such a run was not merged, and where its result is.
pub(super) fn told_of_another(run: &Value, agents: &[Value]) -> String {
    let name = |id: &str| display_name(agents, id);
    let (path, branch) = (s(run, "candidatePath"), s(run, "candidateBranch"));
    let place = match Path::new(path).is_dir() {
        true => format!("成果还在 `{path}`（分支 `{branch}`）"),
        false => format!("工作目录已经不在了，成果在候选分支 `{branch}` 上"),
    };
    format!(
        "这一轮的方案是 {} 写的，做完以后是 {} 复核的，复核通过了。但记录和复核不是同一位主控，没法核对，所以没有合入，也不能在这里合入。{place}。",
        name(s(run, "supervisorId")),
        name(s(&run["quality"], "reviewer")),
    )
}

/// Task IDs whose latest attempt completed delivery (`PASSED`) but failed to stage into the candidate
/// (non-position refusal): of a run that ended `BLOCKED`, or that was cut off after the refusal.
pub(super) fn stage_refused_tasks(run: &Value) -> Vec<String> {
    let stopped = match s(run, "phase") {
        "BLOCKED" => run["settled"] == true,
        // A restart settles nothing.
        "INTERRUPTED" => true,
        _ => false,
    };
    if !stopped || run["cancelled"] == true || run["dismissed"] == true || has_ended_task(run) {
        return vec![];
    }
    refused_in(run["attempts"].as_array().map(Vec::as_slice).unwrap_or_default())
}

/// The tasks whose last attempt the candidate did not take. Nothing starts such a task again, so nothing of its run
/// is ever merged or gone on with.
pub(super) fn refused_in(attempts: &[Value]) -> Vec<String> {
    let mut ids: Vec<String> = Vec::new();
    for a in attempts {
        let task_id = s(a, "taskId").to_string();
        if task_id.is_empty() || ids.contains(&task_id) {
            continue;
        }
        if let Some(last) = attempts.iter().rfind(|x| x["taskId"] == task_id.as_str())
            && last["invalidated"] != true
            && carry_on::stage_refused_note(last).is_some()
        {
            ids.push(task_id);
        }
    }
    ids
}

pub(super) fn has_stage_refused(run: &Value) -> bool {
    !stage_refused_tasks(run).is_empty()
}

/// Single-source-of-truth structural decision for a stored run.
///
/// Invariant T: a run is undecided (`CanLand`) iff it still holds a potential landing action
/// (or a `sent_back` review/carry-on decision). A run whose card only offers viewing and `end`
/// is `ViewOrEndOnly` and must NOT block subsequent runs: one with a delivery the candidate did not
/// take (whatever else it has: a review that sent it back before, work cut short, a restart), one with
/// a task the user ended, a `positionRefused` one that was cancelled or has no plan card, and one that passed its review
/// without a plan.
/// Any other run without a plan card counts as waiting, though its card offers nothing: it holds no folder, as
/// `local::work` asks for the approval too, and the removal of a copy (`local::check`) rather names one too many.
pub fn decision_of(run: &Value) -> RunDecision {
    if run[take_back::NOT_BEGUN] == true {
        return RunDecision::None;
    }
    let phase = s(run, "phase");
    if run["cancelled"] == true {
        return if phase == "INTERRUPTED" && position_limits::has_refused(run) { RunDecision::ViewOrEndOnly } else { RunDecision::None };
    }
    let refused_unplanned = || !runs::truthy(&run["planId"]) && position_limits::has_refused(run);
    match phase {
        "REVIEWED" if passed_without_plan(run) => RunDecision::ViewOrEndOnly,
        "REVIEWED" | "INTERRUPTED" if has_ended_task(run) || has_stage_refused(run) || refused_unplanned() => RunDecision::ViewOrEndOnly,
        "REVIEWED" | "INTERRUPTED" => RunDecision::CanLand,
        "BLOCKED" | "NEEDS_REWORK" if has_stage_refused(run) => RunDecision::ViewOrEndOnly,
        "BLOCKED" if reviewed_by_another(run) => RunDecision::ViewOrEndOnly,
        "BLOCKED" | "NEEDS_REWORK" if sent_back(run) => RunDecision::CanLand,
        // Its review passed, and only the merge was stopped: the user's click lands it.
        "BLOCKED" if blocked_after_review(run) => RunDecision::CanLand,
        // Delivered candidate blocked before review by position/permission/availability: can re-review when planned.
        "BLOCKED" if can_re_review(run) => RunDecision::CanLand,
        "BLOCKED" if blocked_before_review(run) => RunDecision::ViewOrEndOnly,
        _ => RunDecision::None,
    }
}

/// Names the work tree of a try in its row, when it is there: a clean-up may have taken it away.
fn name_folder(row: &mut Value, attempt: &Value) {
    if Path::new(s(attempt, "path")).is_dir() {
        row["worktree"] = attempt["path"].clone();
    }
}

/// Fills the row of a task on a card that is only for looking: what the candidate did not take, what it did, or that
/// there is nothing. Asks nothing of the target branch, which the next run may have moved. The note of the refusal.
pub(super) async fn view_row(
    run: &Value,
    crew: &Crew,
    answers: &Answers,
    base: Option<&Base>,
    candidate: &Result<RunIntegration, String>,
    row: &mut Value,
) -> Option<String> {
    let id = s(row, "id").to_string();
    let attempts = run["attempts"].as_array().map(Vec::as_slice).unwrap_or_default();
    let last = attempts.iter().rfind(|a| a["taskId"] == id.as_str()).filter(|a| a["invalidated"] != true);
    let mut tell = |status: &str, reason: String| (row["status"], row["reason"]) = (json!(status), json!(reason));
    let Some(attempt) = last else {
        tell("blocked", "未交付，不会继续".into());
        return None;
    };
    if let Some(note) = carry_on::stage_refused_note(attempt) {
        let looked = match base {
            Some(base) => {
                let path = Path::new(s(attempt, "path"));
                let found = git_run::inspect_attempt(answers, base, path, s(attempt, "branch"), s(attempt, "input")).await;
                found.map_err(|error| format!("（工作树核对未完成：{error}）"))
            }
            None => Err("（未核对工作树：缺少 Git 基线信息）".to_string()),
        };
        let missing = looked.as_ref().err().cloned().unwrap_or_default();
        tell("blocked", format!("{note}{missing}"));
        name_folder(row, attempt);
        if let Ok((files, diff)) = looked {
            (row["files"], row["diff"]) = (json!(files), json!(diff));
        }
        return Some(note);
    }
    if attempt["receipt"] != "PASSED" || !attempt["after"].is_string() {
        tell("blocked", "未交付，不会继续".into());
        name_folder(row, attempt);
        return None;
    }
    let branch = s(run, "candidateBranch");
    let task = run["tasks"].as_array().into_iter().flatten().find(|t| t["id"] == id.as_str()).unwrap_or(&Value::Null);
    let looked = match candidate {
        Ok(candidate) => position_limits::verify(crew, candidate, answers, attempt, task, true).await.map(|(files, _)| files),
        Err(why) => Err(why.clone()),
    };
    let sha = attempt["after"].clone();
    match looked {
        Ok(files) => {
            tell("reuse", format!("交付文件已核对，在候选分支 `{branch}` 里；这一轮不会合入"));
            (row["files"], row["sha"]) = (json!(files), sha);
        }
        Err(why) => tell("blocked", format!("已收进候选分支 `{branch}`，这一轮不会合入（这次没能核对文件：{why}）")),
    }
    None
}

/// For a run on a local folder: why nothing can be done with its copy when a removal of the project stopped on its way.
pub(super) async fn stopped_removal(state: &crate::server::Shared, run: &Value) -> Option<String> {
    if run["targetKind"] != crate::local::work::LOCAL_FOLDER {
        return None;
    }
    crate::local::work::stopped_removal(state, s(run, "workspaceKey")).await
}

/// [`PolicyError`] for a result that passed its review and is kept: nothing has to be done again.
pub(super) fn still_there(error: &super::recovery_policy::PolicyError, local: bool) -> String {
    let (what, then) = match error {
        super::recovery_policy::PolicyError::Unreadable(_) => ("授权的记录现在读不出来，没法核对", "等能读出来以后"),
        super::recovery_policy::PolicyError::Revoked(why) => (why.trim_end_matches("，请重新审批"), "把它改回批准这个方案时的样子以后"),
    };
    let button = if local { crate::local::publish::BTN_PUBLISH } else { super::recovery::BTN_MERGE };
    format!("{what}。成果已经通过复核，还在：{then}，在这里点“{button}”就能用上，不用重新派工。")
}

pub(super) fn git_base(run: &Value) -> Result<Base, String> {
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

/// The candidate of a run that is only looked at, when it is still as the run left it; otherwise why it cannot be read.
pub(super) async fn view_candidate(run: &Value, base: Option<&Base>, answers: &Answers) -> Result<RunIntegration, String> {
    let (path, branch, sha) = (s(run, "candidatePath"), s(run, "candidateBranch"), s(run, "candidateSha"));
    let Some(base) = base.filter(|_| !path.is_empty() && !branch.is_empty() && !sha.is_empty()) else {
        return Err("没有候选工作树的完整记录".into());
    };
    RunIntegration::reconnect_in(answers, base, Path::new(path), branch, sha).await.map_err(|error| error.to_string())
}

/// The project's files are still as a merge of `run` left them that broke off in the middle, or nobody can say
/// whether they are; `None` when they are not.
pub(super) async fn left_by_a_merge(run: &Value, base: &Base) -> Option<String> {
    let begun = run[super::batch_review::MERGE_LEFT] == true || run["interruptedPhase"] == "PUBLISHING";
    if !begun || run["targetKind"] == crate::local::work::LOCAL_FOLDER || !Path::new(&base.workspace).is_dir() {
        return None;
    }
    match git_run::left_half(base, s(run, "candidateSha"), s(run, "candidateBranch")).await {
        Ok(left) => left,
        Err(why) => {
            Some(format!("{why}。上次合入没有做完，没能查清项目文件夹里有没有那时留下的半成品。请先不要提交项目里的改动，稍后再核对一次。"))
        }
    }
}

/// Truthful card reason for a planless `blocked_before_review` run (view/end-only).
pub(super) async fn told_planless_blocked(answers: &Answers, run: &Value) -> String {
    let why = s(run, "summary").split("\n\n").next().unwrap_or_default().trim();
    let place = super::kept_refs::candidate_now(answers, run).await;
    format!("{why} {place}取用后可以点“{}”收掉这一轮。", crate::local::publish::BTN_END)
}

/// Why a `blocked_before_review` run still cannot re-review right now (`None` once restored).
pub(super) async fn review_still_blocked(
    state: &crate::server::Shared,
    run: &Value,
    agents: &[Value],
    unread: Option<&str>,
    org_refused: Option<String>,
) -> Option<String> {
    if let Some(why) = unread {
        return Some(format!(
            "这一轮的成员交付已完成、候选已保留，但现在读不到组织架构：{why}等恢复后再点继续，不用重新派工；也可以点“保留现场并结束”。"
        ));
    }
    if let Some(why) = org_refused {
        return Some(format!(
            "这一轮的成员交付已完成、候选已保留，但现在还不能复核：{}。恢复复核权限后，可以在这里只重新复核，不用重新派工；也可以点“保留现场并结束”。",
            why.trim_end_matches('。')
        ));
    }
    if s(run, "blockReason") == "REVIEW_UNAVAILABLE" {
        let sup = super::planner::find_agent(agents, s(run, "supervisorId")).filter(|a| a["id"] == run["supervisorId"]);
        let policy_now = state.db.call(|c| super::store::read_policy(c)).await.unwrap_or(Value::Null);
        let key = s(run, "workspaceKey");
        let cli_ok = run["policy"]["cliReviewByWorkspace"][key] == true && policy_now["cliReviewByWorkspace"][key] == true;
        if super::batch_review::pick_reviewer(state, sup, cli_ok).await.is_none() {
            return Some(
                "这一轮的成员交付已完成、候选已保留，但原主控当前仍不可复核。恢复主控配置或复核授权后，可以在这里只重新复核，不用重新派工；也可以点“保留现场并结束”。"
                    .into(),
            );
        }
    }
    None
}
