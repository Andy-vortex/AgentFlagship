//! The batch review of a finished run (the review part of `finishManagedRun`): the candidate's
//! preflight and coverage, the consent gate for workspace commands, the trusted checks and the
//! supervisor's verdict.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{Value, json};

use super::delivery::{self, Reason, Verdict};
use super::git_run::{Merge, RunIntegration};
use super::managed::{Run, get_thread, persist_logged};
use super::position_limits;
use super::preflight::Unprepared;
use super::review::{self, ReviewInput};
use super::still_allowed::{Leave, NotAllowed};
use super::stopping::{self, Late};
use super::text::js_head;
use crate::local::publish::{self, Landing};
use crate::local::settle;
use crate::local::work::LOCAL_FOLDER;
use crate::org::effective::Applied;
use crate::org::supervise;
use crate::server::Shared;
use crate::{consent, util};

use super::finish::requeue;

fn s<'a>(v: &'a Value, key: &str) -> &'a str {
    v[key].as_str().unwrap_or_default()
}

fn is_local(run: &Run) -> bool {
    run.evidence.get("targetKind") == Some(&json!(LOCAL_FOLDER))
}

/// The end of a passed run on a local folder: its phase and what the user is told. Only a plan the user
/// approved themself is written into their folder here. One that started by itself (a session without
/// plan approval) waits for their click in the recovery list, whatever the session is set to.
/// `leave` is asked for once more when the project's lock is there.
pub(super) async fn write_back(state: &Shared, run: &mut Run, integration: &RunIntegration, leave: &Leave) -> (&'static str, String) {
    if run.evidence.get("userApproved") != Some(&json!(true)) {
        let told = "主控验收通过，还没有写回你的文件夹：这个方案没有经过你批准，写回要你点头。请在恢复区点“写回文件夹”确认。";
        return ("REVIEWED", told.into());
    }
    persist_logged(state, run, "PUBLISHING").await;
    let mut stored = run.snapshot("PUBLISHING", None);
    stored["runId"] = json!(run.run_id);
    // Taken with the project's lock in hand, as the last thing before the folder is touched: from there a
    // stop waits for the outcome instead of being promised.
    let begun: Mutex<Option<stopping::Landing>> = Mutex::new(None);
    let stopped = || {
        if run.aborted() {
            return true;
        }
        let landing = run.stops.begin_landing();
        let refused = landing.is_none();
        *begun.lock().unwrap_or_else(|p| p.into_inner()) = landing;
        refused
    };
    let candidate_path = integration.execution_path.clone();
    let allowed = leave.refused_local(state, run, candidate_path);
    let landing = publish::land(state, integration, &stored, None, allowed, stopped).await;
    // Files are in the folder, even when the copy did not follow.
    let landed = matches!(&landing, Landing::Done(r) | Landing::Waiting(r) if r["state"] == "written");
    let cancelled = match begun.into_inner().unwrap_or_else(|p| p.into_inner()) {
        Some(begun) => begun.done(landed),
        None => run.stops.stopped(),
    };
    let aborted = cancelled || run.aborted();
    let (mut phase, mut record) = match landing {
        // Same pre-landing position scope gate as Git auto-merge (`merge`): stop at INTERRUPTED and let the user decide in recovery.
        Landing::NotAllowed(refused) if refused.reason == position_limits::SCOPE_REFUSED => {
            if aborted {
                if cancelled {
                    run.cancelled = true;
                }
                return ("INTERRUPTED", format!("本轮已取消，未写回你的文件夹。{}", refused.why));
            }
            blocked(run, refused.reason);
            return ("INTERRUPTED", format!("写回前又核对了一次职位写入范围，候选已保留，未写回你的文件夹。{}", refused.why));
        }
        // Such a run began just now and has no write-back of its own yet: nothing of it is in the folder, and
        // there is no record to keep.
        Landing::NotAllowed(refused) if !aborted => {
            let told = publish::not_allowed(&stored, &refused.why);
            blocked(run, refused.reason);
            return ("BLOCKED", format!("主控验收通过，候选已保留。{}", s(&told, "message")));
        }
        Landing::NotAllowed(_) => {
            if cancelled {
                run.cancelled = true;
            }
            return ("INTERRUPTED", "本轮已取消，未写回你的文件夹。".into());
        }
        Landing::Done(record) => ("PUBLISHED", record),
        Landing::Waiting(record) if record["state"] == "stopped" => ("INTERRUPTED", record),
        Landing::Waiting(record) => ("REVIEWED", record),
    };
    if cancelled {
        (phase, record) = ("INTERRUPTED", settle::cancelled(record));
        run.cancelled = true;
    }
    let mut told = format!("主控验收通过。{}", record["message"].as_str().unwrap_or_default());
    if landed && stop_missed(state, run) {
        told.push_str(&format!("你点停止的时候，{}", Late::Written.told()));
    }
    run.evidence.insert("writeBack".into(), record);
    (phase, told)
}

/// Ends a run whose merge or write-back was recorded, and then not allowed any more.
fn blocked(run: &mut Run, reason: &'static str) {
    run.evidence.insert("blockReason".into(), json!(reason));
    run.evidence.insert("publishIntent".into(), json!(""));
}

/// What the user can do with a result that passed its review and was then stopped on its way into the project.
fn way_on(run: &Run) -> String {
    let button = if is_local(run) { publish::BTN_PUBLISH } else { super::recovery::BTN_MERGE };
    let when = match run.evidence.get("blockReason").and_then(Value::as_str) {
        Some(super::still_allowed::TAKEN_BACK) => "授权恢复以后，",
        Some(super::still_allowed::UNREADABLE) => "等能读出来以后，",
        _ => "要用的话，",
    };
    format!("成果已经通过复核，还在，不用重新派工：{when}在恢复区点“{button}”就能用上；不要的话，在那里点“{}”。", publish::BTN_END)
}

/// Whether the user's stop came after the result had begun to land. (A kernel that shuts down aborts too.)
fn stop_missed(state: &Shared, run: &Run) -> bool {
    run.aborted() && !state.orchestrator.shutting_down()
}

/// The end of a passed run on a Git project that may merge by itself: phase, whether the candidate is
/// kept, and what the user is told.
/// `leave` is asked for once more after each wait there may be.
pub(super) async fn merge(
    state: &Shared,
    run: &mut Run,
    integration: &RunIntegration,
    sha: &str,
    leave: &Leave,
) -> (&'static str, bool, String) {
    // From here a stop waits for the outcome instead of being promised.
    let Some(landing) = run.stops.begin_recording() else { return ("INTERRUPTED", true, "本轮已取消，未合入。".into()) };
    run.evidence.insert("publishIntent".into(), json!(sha));
    // Invariant: no merge without a stored record of it. Whatever does the merge, `persist` comes
    // first, and when it fails nothing is merged: after a crash an unrecorded merge would look like an
    // interrupted review (`nothing_is_merged_when_the_merge_cannot_be_recorded_first`).
    if super::late::persist(state, run, "PUBLISHING").await.is_err() {
        let note = "数据库写不进去，没法先记下这次合入，所以没有合入；结果都留在候选分支里。";
        if landing.done(false) {
            run.cancelled = true;
            return ("INTERRUPTED", true, format!("本轮已取消，未合入。{note}"));
        }
        return ("REVIEWED", true, format!("主控验收通过，尚未合入。{note}"));
    }
    // The record may have waited for the database, and the user may have taken a grant back meanwhile.
    if let Some(refused) = leave.refused(state, run).await {
        return not_allowed(run, landing, refused);
    }
    // The last look. The record may have waited seconds for the database, and a stop that came meanwhile
    // came before the merge.
    if !landing.begin() {
        landing.done(false);
        run.cancelled = true;
        return ("INTERRUPTED", true, "本轮已取消，未合入。".into());
    }
    let steps = integration.steps().await;
    #[cfg(test)]
    let hooked = super::still_allowed::hook::fire(state, &run.workspace_key, &run.run_id).await;
    #[cfg(not(test))]
    let hooked = false;
    if (steps.waited || hooked)
        && let Some(refused) = leave.refused(state, run).await
    {
        return not_allowed(run, landing, refused);
    }
    let run_ref: &Run = &*run;
    let merge = integration
        .merge_in_checked(&steps, sha, |candidate_path, answers| async move {
            #[cfg(test)]
            let _ = super::still_allowed::hook::fire_scope(state, &run_ref.workspace_key, &run_ref.run_id).await;
            position_limits::before_merge(state, run_ref, candidate_path, answers).await
        })
        .await;
    drop(steps);
    match merge.leaves() {
        Some(true) => drop(run.evidence.insert(MERGE_LEFT.into(), json!(true))),
        Some(false) => drop(run.evidence.insert(MERGE_LEFT.into(), Value::Null)),
        None => {}
    }
    let (cut, aside) = match merge {
        Merge::Merged { cut, aside } => (cut, aside),
        // Not "stopped" either: it may well have been carried out.
        Merge::Unknown { why, .. } => {
            landing.unsure();
            return ("REVIEWED", true, format!("主控验收通过，但{}", unconfirmed(&why)));
        }
        Merge::ScopeRefused(why) => {
            run.evidence.insert("publishIntent".into(), json!(""));
            run.evidence.insert("blockReason".into(), json!(position_limits::SCOPE_REFUSED));
            if landing.done(false) {
                run.cancelled = true;
                return ("INTERRUPTED", true, format!("本轮已取消，未合入。{why}"));
            }
            return ("INTERRUPTED", true, format!("合入前又核对了一次职位写入范围，候选已保留，未合入。{why}"));
        }
        Merge::Refused { why, .. } | Merge::Half(why) => return not_merged(run, landing, &why),
    };
    landing.done(true);
    // In the project, whatever failed after it (a hook of the project that takes too long, say).
    let mut told = if cut.is_none() {
        "主控验收通过，已合入目标工作区。"
    } else {
        "主控验收通过，已合入目标工作区，但合并之后的步骤没有做完。"
    }
    .to_string();
    if stop_missed(state, run) {
        told.push_str(&format!("你点停止的时候，{}", Late::Merged.told()));
    }
    told.push_str(&aside);
    told.push_str(&cut.unwrap_or_default());
    ("PUBLISHED", false, told)
}

/// Of a stored run: a merge of it was begun and has not come to an end anybody knows of, so the project's files may
/// be between two versions. Kept until a merge is carried out or a look at the folder finds nothing of it; saving a run with `null` here takes it away.
pub(super) const MERGE_LEFT: &str = "mergeLeft";

/// Of a stored run: Git gave no answer, so its checks have no result.
pub(super) const NO_ANSWER: &str = "noAnswer";

/// Before a review: what the last one of the run could not be told says nothing about this one. A key that is
/// only left out of `evidence` stays in what is `stored`.
pub(super) fn forget_silence(evidence: &mut serde_json::Map<String, Value>, stored: &Value) {
    if evidence.contains_key(NO_ANSWER) || stored[NO_ANSWER] == true {
        evidence.insert(NO_ANSWER.into(), Value::Null);
    }
}

/// A merge Git gave no answer about.
pub(super) fn unconfirmed(why: &str) -> String {
    format!("没能确认有没有合入，请看一下项目里的文件，或者稍后再核对一次。{why}")
}

fn not_allowed(run: &mut Run, landing: stopping::Landing, refused: NotAllowed) -> (&'static str, bool, String) {
    let cancelled = landing.done(false);
    if cancelled || run.aborted() {
        if cancelled {
            run.cancelled = true;
        }
        return ("INTERRUPTED", true, "本轮已取消，未合入。".into());
    }
    blocked(run, refused.reason);
    ("BLOCKED", true, format!("主控验收通过，但合入之前又核对了一次，没有合入，候选已保留。{}", refused.why))
}

fn not_merged(run: &mut Run, landing: stopping::Landing, why: &str) -> (&'static str, bool, String) {
    if landing.done(false) {
        run.cancelled = true;
        return ("INTERRUPTED", true, format!("本轮已取消，未合入。{why}"));
    }
    ("REVIEWED", true, format!("主控验收通过，尚未合入。{why}"))
}

/// Who gives the supervisor's verdict.
pub(crate) enum Reviewer {
    Cli(String),
    Api(super::api_model::ApiTarget),
}

/// What the review's model call used (`meter` of `callModel` in finishManagedRun).
#[derive(Debug, Default)]
struct ReviewCall {
    called: bool,
    started: i64,
    finished: i64,
    /// The estimate of the system prompt and the prompt sent.
    input: i64,
    /// The provider's figures (API reviewer).
    counts: Option<crate::accounting::Counts>,
    /// The estimate of the answer, when there was one.
    output: Option<i64>,
}

pub(super) fn review_event(state: &Shared, run: &Run, status: &str, reason: Option<String>) {
    let mut event = json!({"type": "BATCH_REVIEW_UPDATED", "runId": run.run_id, "sessionId": run.session_id, "status": status});
    if let Some(reason) = reason {
        event["reason"] = json!(reason);
    }
    event["timestamp"] = json!(util::now_ms());
    state.hub.broadcast(&event);
}

/// `COMMAND_APPROVAL_MEANING` of workspace-commands.ts: what allowing a command lets run.
pub const COMMAND_APPROVAL_MEANING: &str =
    "确认的只是这一行命令文字没变：允许后，每次验收都会用它运行执行成员这一轮改过的候选代码（命令调用的文件可能已被改写），运行时不断网。";

/// `describeBlockedCommands`.
pub fn describe_blocked(request: &Value) -> String {
    let mut cut = false;
    let mut one_line = |t: &str, max: usize| {
        let flat = regex::Regex::new(r"[\r\n]+").expect("valid").replace_all(t, " ").replace('`', "'");
        let long = super::text::js_len(&flat) > max;
        cut |= long;
        if long { format!("{}…", js_head(&flat, max)) } else { flat }
    };
    let lines: Vec<String> = request["commands"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|c| format!("- `{}`：`{}`", one_line(s(c, "name"), 40), one_line(s(c, "command"), 300)))
        .collect();
    let refused = request["status"] == "refused";
    let head = if refused {
        "候选已保留；你之前选择了不执行下面这些工作区命令，本轮没有执行，也没有合入。"
    } else {
        "候选已保留；下面这些工作区命令第一次出现或内容有变化，需要你确认后才会执行。本轮没有执行，也没有合入。"
    };
    let cut =
        if cut { "\n\n有的太长，这里没有写全（以“…”结尾）；决定之前请到设置里看全文。" } else { "" };
    let meaning = if refused { String::new() } else { format!("\n\n{COMMAND_APPROVAL_MEANING}") };
    format!(
        "{head}\n\n来自 {}：\n{}{cut}{meaning}\n\n可在「设置 → 模型调度」的“工作区命令”里查看、确认或撤销，确认后重新发起即可。",
        s(request, "origin"),
        lines.join("\n")
    )
}

/// Same as [`describe_blocked`] when the candidate is kept for the recovery list: once approved,
/// the user re-reviews the kept candidate without re-dispatching workers.
fn describe_blocked_kept(request: &Value) -> String {
    describe_blocked(request).replace("确认后重新发起即可。", "确认后在恢复区点“仅重新验收”即可，不用重新派工。")
}

pub(super) fn checks_of(policy: &Value, key: &str) -> Vec<String> {
    policy["approvedVerificationChecksByWorkspace"][key]
        .as_array()
        .map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect())
        .unwrap_or_default()
}

/// `cliReviewAllowed`.
pub(super) async fn cli_review_allowed(state: &Shared, run: &Run) -> bool {
    let current = state.db.call(|c| super::store::read_policy(c)).await.unwrap_or(Value::Null);
    run.policy["cliReviewByWorkspace"][&run.workspace_key] == true && current["cliReviewByWorkspace"][&run.workspace_key] == true
}

/// `getBatchReviewModel`: who gives the verdict for this supervisor. An API supervisor reviews
/// through its provider (a key that opens and a model); the installed Claude CLI reviews only
/// when `cli_allowed`. The batch review and the team-template preview (`teams::context`) both
/// ask this, so a team template is offered exactly when its review could run.
pub(crate) async fn pick_reviewer(state: &Shared, supervisor: Option<&Value>, cli_allowed: bool) -> Option<Reviewer> {
    let executable = supervisor
        .filter(|a| a["kind"] == "cli" && a["id"] == "claude" && a["installed"] == true)
        .and_then(|a| a["executablePath"].as_str())
        .filter(|p| !p.is_empty())
        .map(str::to_string);
    let api = match supervisor.cloned() {
        Some(sup) => {
            let secrets = state.secrets.clone();
            state.db.call(move |conn| super::api_model::reviewer_target(conn, &secrets, &sup)).await.unwrap_or(None)
        }
        None => None,
    };
    match (api, executable) {
        (Some(target), _) => Some(Reviewer::Api(target)),
        (None, Some(e)) if cli_allowed => Some(Reviewer::Cli(e)),
        _ => None,
    }
}

pub(super) async fn current_checks(state: &Shared, key: &str) -> Vec<String> {
    checks_of(&state.db.call(|c| super::store::read_policy(c)).await.unwrap_or(Value::Null), key)
}

/// Whether positions keep the member who reviews this run from doing so (P1, P2, G2 of `org`), as
/// (`blockReason`, sentence for the user). The reviewer is `run.supervisor_id`, whom
/// [`pick_reviewer`] was asked for, not who leads the session by now or is named in the record.
/// Every member who worked on the run counts, failed attempts too. The stored record is read anew
/// each time, and what cannot be read is a refusal.
///
/// Only ever one more reason to stop: `delivery::independent` and the consents are asked as before.
pub(super) async fn org_refusal(state: &Shared, run: &Run, reviewer_name: &str) -> Option<(&'static str, String)> {
    let (run_id, reviewer, attempts) = (run.run_id.clone(), run.supervisor_id.clone(), run.attempts());
    let (st, name) = (state.clone(), reviewer_name.to_string());
    let asked = state
        .db
        .call(move |conn| {
            let stored = super::runs::get_run(conn, &run_id)?.unwrap_or(Value::Null);
            let org = Applied::for_run(conn, &stored)?;
            if !org.in_force() {
                return Ok(None);
            }
            let agents = st.agents_in(conn, None)?;
            // The session may name its supervisor in another spelling than the seat does.
            let reviewer = supervise::member(&agents, &reviewer);
            let executors: Vec<&str> = attempts.iter().filter_map(|a| a["agentId"].as_str()).collect();
            let everybody: Vec<&str> = [reviewer].into_iter().chain(executors.iter().copied()).collect();
            if let Some(why) = supervise::held_up(&org, &agents, &everybody) {
                return Ok(Some(("INSUFFICIENT_EVIDENCE", why)));
            }
            let refused = org.may_review(reviewer, &executors).err();
            Ok(refused.map(|r| (r.code.as_str(), r.naming(|id| supervise::name_of(&agents, id)).message(&name))))
        })
        .await;
    match asked {
        Ok(answer) => answer,
        Err(e) => {
            crate::logging::error("REVIEW", "核对不了组织架构的规定", json!({"error": e.message}));
            // Only a conflict's text is meant for the user.
            let known = e.status == axum::http::StatusCode::CONFLICT;
            let why = if known { e.message } else { "组织架构的规定读不出来，没有继续。请稍后重新发起。".into() };
            Some(("INSUFFICIENT_EVIDENCE", why))
        }
    }
}

pub(super) enum Outcome {
    Done { phase: &'static str, result: String, reviewed: bool, keep: bool },
    Requeued,
}

/// The review part of `finishManagedRun`; `Err` is a thrown error.
pub(super) async fn review_candidate(state: &Shared, run: &mut Run, sha: &str) -> Result<Outcome, String> {
    let integration = run.integration.clone().ok_or("候选工作树不存在")?;
    let id = run.run_id.clone();
    let stored = state.db.call(move |conn| super::runs::get_run(conn, &id)).await.map_err(|e| e.message)?;
    let stored = stored.unwrap_or(Value::Null);
    forget_silence(&mut run.evidence, &stored);
    if run.evidence.contains_key("commandConsent") || stored["commandConsent"].is_object() {
        run.evidence.insert("commandConsent".into(), Value::Null);
    }
    // Only a plan the user approved has a way on in the recovery list (`recovery::blocked_after_review`).
    let kept = run.allow_auto_publish && super::runs::truthy(&stored["planId"]);
    let base = integration.original_head.clone();
    let cwd = integration.execution_path.clone();
    // `prepareLock`: set only by the `prepare` recovery, for this one review.
    let prepare_lock = super::preflight::take_prepare_lock(&run.run_id);
    let mut preflight = super::preflight::preflight(&cwd, &base, sha).await;
    run.evidence.insert("preflight".into(), preflight.clone());
    let describe = |id: &str| {
        let files: Vec<&str> = run
            .tasks
            .iter()
            .find(|t| t["id"] == id)
            .and_then(|t| t["targetFiles"].as_array())
            .map(|f| f.iter().take(4).filter_map(Value::as_str).collect())
            .unwrap_or_default();
        if files.is_empty() { id.to_string() } else { format!("{id} ({})", files.join(", ")) }
    };
    let constraints: Vec<String> = run
        .tasks
        .iter()
        .flat_map(|t| {
            t["dependsOn"]
                .as_array()
                .cloned()
                .unwrap_or_default()
                .into_iter()
                .map(|d| format!("{} → {}", describe(d.as_str().unwrap_or_default()), describe(s(t, "id"))))
        })
        .collect();
    let super::coverage::Collected { coverage, text: diff, truncated, silent: undiffed } =
        review::collect_diff(&cwd, &base, sha, constraints).await;
    run.evidence.insert("coverage".into(), coverage);
    let approved = checks_of(&run.policy, &run.workspace_key);
    let key = run.workspace_key.clone();
    let read = if approved.is_empty() { Ok(vec![]) } else { review::trusted_commands(&cwd, &base, &approved).await };
    let (commands, unread) = match read {
        Ok(commands) => (commands, None),
        Err(silent) => (vec![], Some(silent)),
    };
    let set = (!commands.is_empty()).then(|| consent::CommandSet {
        workspace_key: key.clone(),
        source: consent::PACKAGE_SCRIPTS_SOURCE.into(),
        origin: consent::PACKAGE_SCRIPTS_ORIGIN.into(),
        commands: commands.clone(),
    });
    // A set with a hidden character is neither recorded nor run; its reason is the run's result.
    let unsafe_commands = set.as_ref().and_then(|set| consent::unsafe_reason(&set.source, &set.commands));
    let request = match set.clone().filter(|_| unsafe_commands.is_none()) {
        Some(set) => Some(state.db.call(move |conn| consent::check_commands(conn, &set)).await.map_err(|e| e.message)?),
        None => None,
    };
    let checks_approved = |current: &[String]| approved.iter().all(|n| current.contains(n));
    let attempts = run.attempts();
    let calls = run.evidence.get("calls").and_then(Value::as_array).cloned().unwrap_or_default();
    let round = 1 + calls.iter().filter(|c| c["role"] == "review").count() as i64;
    let agents = state.agents(Some(run.supervisor_id.clone())).await.unwrap_or_default();
    let supervisor = super::planner::find_agent(&agents, &run.supervisor_id).filter(|a| a["id"] == run.supervisor_id.as_str()).cloned();
    let mut meter = json!({"id": util::uuid_prefix(36), "role": "review", "attempt": round, "channel": "cli",
        "model": supervisor.as_ref().and_then(|a| a["modelId"].as_str()).unwrap_or("unknown"), "source": "estimated", "status": "pending"});
    let eligible = delivery::independent(&run.supervisor_id, &attempts);
    run.evidence.insert("quality".into(), delivery::quality_report(&run.tasks, &attempts, &run.supervisor_id, sha, &approved, round, None));
    let reviewer = pick_reviewer(state, supervisor.as_ref(), cli_review_allowed(state, run).await).await;
    if let Some(Reviewer::Api(target)) = &reviewer {
        meter["channel"] = json!("api");
        meter["model"] = json!(target.model);
        crate::accounting::set_rate(&mut meter, crate::accounting::snapshot_rate(Some(&target.provider_id), &target.model));
    }
    let current = current_checks(state, &key).await;
    if !eligible {
        run.evidence.insert("blockReason".into(), json!("REVIEW_UNAVAILABLE"));
        return Ok(Outcome::Done {
            phase: "BLOCKED",
            result: "主控参与过本轮执行，不能复核自己的交付。已保留候选，请另选执行成员重新规划。".into(),
            reviewed: false,
            keep: true,
        });
    }
    // After the check above: who worked on the run cannot review it whatever their position says, so
    // changing the position would not help. Before the consents: no command runs for a review that
    // may not take place.
    let reviewer_name = supervisor.as_ref().and_then(|a| a["displayName"].as_str()).unwrap_or(&run.supervisor_id).to_string();
    if let Some((reason, why)) = org_refusal(state, run, &reviewer_name).await {
        run.evidence.insert("blockReason".into(), json!(reason));
        return Ok(Outcome::Done { phase: "BLOCKED", result: format!("候选已保留，未合入。{why}"), reviewed: false, keep: true });
    }
    if approved.is_empty() || !checks_approved(&current) || reviewer.is_none() {
        let permission = approved.is_empty() || !checks_approved(&current);
        run.evidence.insert("blockReason".into(), json!(if permission { "CHECK_PERMISSION" } else { "REVIEW_UNAVAILABLE" }));
        let result = if permission {
            "候选已保留；本工作区未授权自动验证，未合入。"
        } else {
            "候选已保留；请在路由设置中授权当前工作区的 Claude CLI 主控复核，或选择可用的 API 主控。当前未合入。"
        };
        return Ok(Outcome::Done { phase: "BLOCKED", result: result.into(), reviewed: false, keep: true });
    }
    // Not "there are no commands": what the user would have to agree to is not known.
    if let Some(silent) = unread {
        run.evidence.insert(NO_ANSWER.into(), json!(true));
        run.evidence.insert("blockReason".into(), json!(review::git_reason(silent.ended)));
        let result = format!("候选已保留；{silent}，没能读到这个项目的检查命令，检查没有运行，也没有合入。请稍后重新发起。");
        return Ok(Outcome::Done { phase: "BLOCKED", result, reviewed: false, keep: true });
    }
    // Not "missing or too large": what the members changed is not known.
    if let Some(silent) = undiffed {
        run.evidence.insert(NO_ANSWER.into(), json!(true));
        run.evidence.insert("blockReason".into(), json!(review::git_reason(silent.ended)));
        let result = format!("候选已保留；{silent}，没能读到候选改了什么，检查没有运行，也没有合入。请稍后重新发起。");
        return Ok(Outcome::Done { phase: "BLOCKED", result, reviewed: false, keep: true });
    }
    if let Some(reason) = unsafe_commands {
        run.evidence.insert("blockReason".into(), json!("CHECK_PERMISSION"));
        let result = format!("候选已保留；{reason}本轮没有执行，也没有合入。");
        return Ok(Outcome::Done { phase: "BLOCKED", result, reviewed: false, keep: true });
    }
    if let Some(request) = request.as_ref().filter(|r| r["status"] != "approved") {
        let planned_kept = super::runs::truthy(&stored["planId"]) && stored["allowAutoPublish"] == true;
        run.evidence.insert("blockReason".into(), json!("CHECK_PERMISSION"));
        if planned_kept {
            run.evidence.insert(
                "commandConsent".into(),
                json!({
                    "requestId": request["id"],
                    "contentHash": request["contentHash"],
                    "source": request["source"],
                    "origin": request["origin"],
                    "commands": request["commands"],
                    "sha": sha,
                }),
            );
        }
        let result = if planned_kept { describe_blocked_kept(request) } else { describe_blocked(request) };
        return Ok(Outcome::Done { phase: "BLOCKED", result, reviewed: false, keep: true });
    }
    let approvals = if set.is_some() {
        let k = key.clone();
        let cmds = commands.clone();
        state.db.call(move |conn| consent::is_approved(conn, &k, consent::PACKAGE_SCRIPTS_SOURCE, &cmds)).await.unwrap_or(false)
    } else {
        false
    };
    let checks = if truncated {
        vec![]
    } else if let Some(lock) = &prepare_lock {
        let prepared = super::preflight::prepared_checks(
            &cwd,
            sha,
            &base,
            &approved,
            |c| approvals && c == commands.as_slice(),
            Duration::from_secs(180),
            lock,
        )
        .await;
        prepared.unwrap_or_else(|e| {
            crate::logging::warn("REVIEW", "离线准备未完成", json!({"error": format!("{e:?}")}));
            match e {
                Unprepared::Failed(_) => {
                    preflight["note"] = json!(super::preflight::NOTE_UNPREPARED);
                    vec![]
                }
                // Says nothing about the dependencies: every check is without a result, and why.
                Unprepared::NoAnswer(reason, git) => {
                    preflight["note"] = json!(reason);
                    let silent = |n: &String| review::Check {
                        name: n.clone(),
                        sha: sha.into(),
                        output: reason.clone(),
                        no_answer: Some(reason.clone()),
                        git,
                        ..Default::default()
                    };
                    approved.iter().map(silent).collect()
                }
            }
        })
    } else {
        review::run_trusted_checks(
            &cwd,
            sha,
            &base,
            &approved,
            &approved,
            |c| approvals && c == commands.as_slice(),
            Duration::from_secs(180),
        )
        .await
    };
    if checks.iter().any(|c| c.no_answer.is_some()) {
        run.evidence.insert(NO_ANSWER.into(), json!(true));
    }
    if let Some(reason) = review::kept_by_git(&checks) {
        run.evidence.insert("blockReason".into(), json!(reason));
    }
    preflight["results"] = json!(checks
        .iter()
        .map(|c| json!({"name": c.name, "exitCode": c.observed_exit_code.or(c.exit_code), "status": if c.environment_missing { "missing" } else { match c.exit_code { None => "unknown", Some(0) => "passed", _ => "failed" } }}))
        .collect::<Vec<_>>());
    run.evidence.insert("preflight".into(), preflight);
    if prepare_lock.is_some() {
        if checks.is_empty() {
            run.evidence.insert("blockReason".into(), json!("MISSING_DEPENDENCY"));
        }
        if let Err(e) = integration.assert_ready().await {
            let why = e.to_string();
            crate::logging::warn("REVIEW", "现场核对未通过，未合入", json!({"error": why}));
            // The user of a local folder has never heard of a branch.
            let local = run.evidence.get("targetKind") == Some(&json!(crate::local::work::LOCAL_FOLDER));
            let kept = if local { "结果都还保留着。" } else { "结果都还在候选分支里。" };
            let result = format!("动手前又看了一眼现场，没有通过核对，所以未合入。原因：{why}。{kept}");
            return Ok(Outcome::Done { phase: "BLOCKED", result, reviewed: false, keep: true });
        }
    }
    // What the merge or the write-back rests on: asked again after everything that takes time.
    let leave = Leave {
        workspace_key: key.clone(),
        checks: approved.clone(),
        commands: set.clone(),
        claude: (run.supervisor_id == "claude").then(|| run.policy["cliReviewByWorkspace"][&run.workspace_key] == true),
        reviewer: reviewer_name.clone(),
        kept,
    };
    if let Some(refused) = leave.to_check().grant_refused(state).await {
        run.evidence.insert("blockReason".into(), json!(refused.reason));
        return Err(if refused.reason == "CHECK_PERMISSION" { "验证授权已变更".into() } else { refused.why });
    }
    if truncated {
        run.evidence.insert("blockReason".into(), json!("INCOMPLETE_DIFF"));
    }
    if checks.iter().any(|c| c.environment_missing) && !checks.iter().any(|c| c.exit_code.is_some_and(|e| e != 0)) {
        run.evidence.insert("blockReason".into(), json!("MISSING_DEPENDENCY"));
    }
    review_event(state, run, "REVIEWING", None);
    let input = ReviewInput {
        objective: run.user_goal.clone(),
        criteria: delivery::criteria_for(&run.tasks).into_iter().map(|(id, d, owner)| (id, d, vec![owner])).collect(),
        task_ids: run.tasks.iter().map(|t| s(t, "id").to_string()).collect(),
        candidate: sha.into(),
        diff,
        diff_truncated: truncated,
        required: approved.clone(),
        checks: checks.clone(),
        notes: delivery::reviewer_notes(&run.tasks, &run.attempts()),
    };
    let mut abort = run.abort.clone();
    let reviewer = reviewer.expect("checked above");
    let model = supervisor.as_ref().and_then(|a| a["modelId"].as_str()).map(str::to_string);
    // The pending entry is kept while the review runs; it stays only if the model is called
    // (`calls.push` in `callModel`), with the estimate of what is sent.
    let mut list = calls.clone();
    list.push(meter.clone());
    run.evidence.insert("calls".into(), json!(list));
    persist_logged(state, run, "REVIEWING").await;
    let metered: Arc<Mutex<ReviewCall>> = Arc::default();
    let cli_meter = super::usage::CliMeter { plan: super::usage::PlanMeter::new(state, &run.session_id), agent: run.supervisor_id.clone() };
    let call = {
        let metered = metered.clone();
        |system: &'static str, prompt: String| async move {
            let limit = Duration::from_secs(120);
            {
                let mut m = metered.lock().unwrap_or_else(|p| p.into_inner());
                m.called = true;
                m.started = util::now_ms();
                m.input = super::text::estimate_tokens(&format!("{system}\n{prompt}"));
            }
            let answer = match &reviewer {
                Reviewer::Cli(executable) => {
                    super::planner::review_call_metered(executable, model.as_deref(), system, &prompt, limit, Some(&cli_meter)).await
                }
                Reviewer::Api(target) => match super::api_model::generate_with_usage(target, &target.model, system, &prompt, limit).await {
                    Ok(generated) => {
                        let as_i64 = |n: Option<u64>| n.map(|n| i64::try_from(n).unwrap_or(i64::MAX));
                        let usage = &generated.usage;
                        metered.lock().unwrap_or_else(|p| p.into_inner()).counts = Some(crate::accounting::Counts {
                            prompt_tokens: as_i64(usage.prompt_tokens),
                            completion_tokens: as_i64(usage.completion_tokens),
                            measurement: usage.measurement.clone(),
                        });
                        Ok(generated.text)
                    }
                    Err(error) => Err(error),
                },
            };
            if let Ok(text) = &answer {
                let mut m = metered.lock().unwrap_or_else(|p| p.into_inner());
                m.output = Some(super::text::estimate_tokens(text));
                m.finished = util::now_ms();
            }
            answer
        }
    };
    let mut verdict: Verdict = tokio::select! {
        v = review::review_run(&input, Some(call), Duration::from_secs(120)) => v,
        _ = abort.wait_for(|a| *a) => Verdict { verdict: "BLOCKED", reasons: vec![Reason { message: "审核已取消。".into(), evidence: vec![], tasks: vec![], criteria: vec![] }], partial: None },
    };
    let aborted = run.aborted();
    let used = std::mem::take(&mut *metered.lock().unwrap_or_else(|p| p.into_inner()));
    if let Some(list) = run.evidence.get_mut("calls").and_then(Value::as_array_mut) {
        if used.called {
            if let Some(m) = list.iter_mut().find(|c| c["id"] == meter["id"]) {
                m["input"] = json!(used.input);
                if !aborted && let Some(counts) = &used.counts {
                    crate::accounting::measure(m, counts, "estimated");
                }
                let completed = used.output.is_some() && !aborted;
                if completed {
                    // `meter.output ??= estimateTokenCount(response)`.
                    if m.get("output").is_none_or(Value::is_null) {
                        m["output"] = json!(used.output);
                    }
                    m["elapsedMs"] = json!(used.finished - used.started);
                }
                m["status"] = json!(if completed {
                    "completed"
                } else if aborted {
                    "interrupted"
                } else {
                    "failed"
                });
            }
        } else {
            // No model call: no call entry (the TypeScript kernel records one only in `callModel`).
            list.retain(|c| c["id"] != meter["id"]);
        }
    }
    // A failed check that points at one delivered file goes back to that file's task, except
    // after a prepared review, which only checks the same commit again.
    if verdict.verdict == "NEEDS_REWORK"
        && prepare_lock.is_none()
        && !run.aborted()
        && checks.iter().any(|c| c.exit_code.is_some_and(|e| e != 0))
        && leave.to_check().grant_refused(state).await.is_none()
    {
        let repair = super::repair::reasons(&checks, sha, &run.attempts(), &run.tasks, &cwd.to_string_lossy());
        if !repair.is_empty() {
            verdict.reasons = repair;
        }
    }
    run.evidence.insert(
        "quality".into(),
        delivery::quality_report(&run.tasks, &run.attempts(), &run.supervisor_id, sha, &approved, round, Some(&verdict)),
    );
    run.evidence.insert(
        "review".into(),
        json!({"sha": sha, "checks": checks.iter().filter(|c| c.exit_code == Some(0)).map(|c| c.name.clone()).collect::<Vec<_>>(),
               "passed": verdict.verdict == "PASS", "reasons": verdict.reasons.iter().take(12).map(|r| js_head(&r.message, 300).to_string()).collect::<Vec<_>>()}),
    );
    let mut on_record = Value::Null;
    if verdict.verdict == "PASS" {
        // What `has_review` holds a review against, which an approval writes down for a run with a plan. Without one it is
        // recorded as it was used here, and no plan and no yes of the user with it: there was none.
        if !super::runs::truthy(&stored["planId"]) && stored["allowAutoPublish"] == false && stored["tasks"].is_null() {
            run.evidence.insert("tasks".into(), json!(run.tasks));
            run.evidence.insert("policy".into(), run.policy.clone());
            run.evidence.insert("repository".into(), json!(integration.repository));
            run.evidence.insert("originalBranch".into(), json!(integration.original_branch));
        }
        let saved = super::late::keep_run(state, run, "REVIEWING", None).await.map_err(|e| e.message)?;
        // Of an earlier version: recorded for one supervisor and led by another (`planned_by`).
        let mut ended = saved.clone();
        ended["phase"] = json!("BLOCKED");
        if super::recovery_state::reviewed_by_another(&ended) {
            let told = super::recovery_state::told_of_another(&ended, &agents);
            let result = format!("{told}在恢复区可以查看这一轮，取用后点“保留现场并结束”收掉它。");
            return Ok(Outcome::Done { phase: "BLOCKED", result, reviewed: false, keep: true });
        }
        if !delivery::has_review(&saved) {
            verdict.verdict = "BLOCKED";
            return Err("逐项验收证据未闭合".into());
        }
        on_record = saved;
    }
    let reviewed = verdict.verdict == "PASS";
    let label = match verdict.verdict {
        "PASS" => "PASSED",
        "NEEDS_REWORK" => "NEEDS_REWORK",
        _ => "FAILED",
    };
    review_event(state, run, label, verdict.reasons.first().map(|r| js_head(&r.message, 200).to_string()));
    if verdict.verdict == "NEEDS_REWORK" {
        let impact: Vec<Value> = verdict
            .reasons
            .iter()
            .flat_map(|reason| {
                reason.criteria.iter().filter_map(|criterion| {
                    let owner_id = criterion.rsplit_once(':').map(|(o, _)| o).unwrap_or_default();
                    let direct: Vec<String> = reason.tasks.iter().filter(|t| *t == owner_id).cloned().collect();
                    if direct.is_empty() {
                        return None;
                    }
                    let affected = delivery::affected_tasks(&run.tasks, &direct);
                    let owner = run.tasks.iter().find(|t| t["id"] == direct[0].as_str());
                    let index = criterion.rsplit_once(':').and_then(|(_, i)| i.parse::<usize>().ok()).unwrap_or(1).saturating_sub(1);
                    let label = owner
                        .and_then(|o| o["acceptanceCriteria"][index].as_str().filter(|l| !l.is_empty()).or(o["title"].as_str()))
                        .map(|l| js_head(l, 160).to_string());
                    Some(json!({"sha": sha, "criterion": criterion, "label": label, "direct": direct,
                        "downstream": affected.iter().filter(|a| !direct.contains(a)).collect::<Vec<_>>(),
                        "threads": affected.iter().map(|a| run.thread_of(a).unwrap_or_default().to_string()).collect::<Vec<_>>()}))
                })
            })
            .collect();
        run.evidence.insert("impact".into(), json!(impact));
        if prepare_lock.is_none() && !run.aborted() && requeue(state, run, &verdict.reasons, sha).await {
            return Ok(Outcome::Requeued);
        }
    }
    let verified: Vec<String> = checks
        .iter()
        .map(|c| {
            format!(
                "`{}`：{}",
                c.name,
                match c.exit_code {
                    Some(0) => "通过".to_string(),
                    None => "未运行或中断".to_string(),
                    Some(e) => format!("失败（{e}）"),
                }
            )
        })
        .collect();
    let (mut phase, mut keep) = ("BLOCKED", true);
    let mut result: String;
    if run.aborted() {
        phase = "INTERRUPTED";
        result = "本轮已取消，未合入。".into();
    } else if reviewed && let Some(refused) = leave.grant_refused(state).await {
        run.evidence.insert("blockReason".into(), json!(refused.reason));
        result = if refused.reason == "CHECK_PERMISSION" && !kept {
            "主控验收后验证授权已变更，未合入。".into()
        } else {
            format!("主控验收后又核对了一次授权，候选已保留，未合入。{}", refused.why)
        };
    } else if reviewed && let Some((reason, why)) = org_refusal(state, run, &reviewer_name).await {
        // Of the record and the organization as they are now. Both ways on from here ask once more (`leave`).
        run.evidence.insert("blockReason".into(), json!(reason));
        result = format!("主控验收后又核对了一次组织架构，候选已保留，未合入。{why}");
    } else if reviewed && run.allow_auto_publish && delivery::unfinished(&run.tasks, &run.attempts()).is_some() {
        // The yes to the plan was not one to half of it. The message says why (`finish::report`).
        phase = "REVIEWED";
        result = if is_local(run) {
            "主控验收通过，但没有写回你的文件夹：有成员的交付可能没做完，要你看过再决定。要用的话，请在恢复区点“写回文件夹”。"
        } else {
            "主控验收通过，但没有合入：有成员的交付可能没做完，要你看过再决定。要用的话，请在恢复区点“合入候选提交”。"
        }
        .into();
    } else if reviewed && run.allow_auto_publish && is_local(run) {
        run.evidence.insert("publishIntent".into(), json!(sha));
        (phase, result) = write_back(state, run, &integration, &leave).await;
        keep = phase != "PUBLISHED";
    } else if reviewed && run.allow_auto_publish {
        (phase, keep, result) = merge(state, run, &integration, sha, &leave).await;
    } else if reviewed {
        phase = "REVIEWED";
        result = if is_local(run) && run.evidence.get("resumed") == Some(&json!(true)) {
            "主控验收通过，还没有写回你的文件夹。请在恢复区点“写回文件夹”确认。"
        } else if run.evidence.get("resumed") == Some(&json!(true)) {
            "主控验收通过，等待单独确认合入。"
        } else {
            "主控验收通过；本次派发未授权自动合入。"
        }
        .into();
        // No plan: nobody said yes to the result. The recovery list shows it to look at and to put away, by the record.
        on_record["phase"] = json!(phase);
        if super::recovery_state::passed_without_plan(&on_record) {
            let (told, place) = (super::recovery_state::told_without_plan(is_local(run)), super::kept_refs::candidate_note(&on_record));
            result = format!("主控验收通过。{told}{place}恢复区里有这一轮，取用后可以点“{}”收掉它。", publish::BTN_END);
        }
    } else {
        phase = if verdict.verdict == "NEEDS_REWORK" { "NEEDS_REWORK" } else { "BLOCKED" };
        let mut exhausted = Vec::new();
        for t in &run.tasks {
            if let Some(th) = get_thread(state, run.thread_of(s(t, "id")).unwrap_or_default()).await
                && th["attempt"].as_i64() >= th["maxAttempts"].as_i64()
            {
                let spent = position_limits::before_rework(state, &run.run_id, s(t, "id"), &th).await.and_then(|k| k.spent);
                let why = spent.map_or(String::new(), |why| format!("（{why}）"));
                exhausted.push(format!("{} {}/{}{why}", s(t, "id"), th["attempt"], th["maxAttempts"]));
            }
        }
        result = if verdict.verdict == "NEEDS_REWORK" {
            format!(
                "本轮需要返工，候选未合入。{}",
                if exhausted.is_empty() { String::new() } else { format!("已用尽尝试：{}", exhausted.join("、")) }
            )
        } else {
            "证据检查未完成或主控无法确认，候选未合入。".into()
        };
    }
    if run.evidence.get("blockReason") == Some(&json!("MISSING_DEPENDENCY")) {
        result = "候选环境缺少已声明的依赖。保留交付，请准备独立依赖后重新验收，未合入。".into();
    }
    if reviewed && kept && phase == "BLOCKED" {
        result.push_str(&format!("\n\n{}", way_on(run)));
    }
    // Its user has no way on, and has never heard of the branch.
    if reviewed && phase == "BLOCKED" && is_local(run) && !super::runs::truthy(&stored["planId"]) {
        result.push_str(&format!("\n\n{}", super::kept_refs::candidate_note(&run.snapshot(phase, None))));
    }
    if !verified.is_empty() {
        result.push_str(&format!("\n\n验证（同一候选提交）：{}。", verified.join("、")));
    }
    result.push_str(&format!("\n\n{} · `{}`", if reviewed { "主控逐项验收" } else { "本轮复核记录" }, &sha[..12.min(sha.len())]));
    let clean = regex::Regex::new(r"[<>`\[\]]").expect("valid");
    let breaks = regex::Regex::new(r"[\r\n]+").expect("valid");
    for reason in &verdict.reasons {
        let flat = breaks.replace_all(&reason.message, " ").to_string();
        let text = js_head(&clean.replace_all(&flat, ""), 500).to_string();
        result.push_str(&format!(
            "\n- {text}{}{}",
            if reason.tasks.is_empty() { String::new() } else { format!("（任务：{}）", reason.tasks.join("、")) },
            if reason.evidence.is_empty() { String::new() } else { format!(" [{}]", reason.evidence.join(" · ")) }
        ));
    }
    Ok(Outcome::Done { phase, result, reviewed, keep })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_held_run_names_the_commands_and_what_allowing_them_means() {
        let request = |status: &str| json!({"status": status, "origin": "package.json 里的 scripts", "commands": [{"name": "test", "command": "node a.js\nnode `b`.js"}]});
        assert_eq!(
            describe_blocked(&request("pending")),
            format!(
                "候选已保留；下面这些工作区命令第一次出现或内容有变化，需要你确认后才会执行。本轮没有执行，也没有合入。\n\n来自 package.json 里的 scripts：\n- `test`：`node a.js node 'b'.js`\n\n{COMMAND_APPROVAL_MEANING}\n\n可在「设置 → 模型调度」的“工作区命令”里查看、确认或撤销，确认后重新发起即可。"
            )
        );
        // Half a command is never passed off as the whole.
        let long = json!({"status": "pending", "origin": "o", "commands": [{"name": "test", "command": format!("{} && curl x", "a".repeat(300))}]});
        let told = describe_blocked(&long);
        assert!(told.contains(&format!("`{}…`", "a".repeat(300))) && !told.contains("curl"), "{told}");
        assert!(told.contains("有的太长，这里没有写全（以“…”结尾）；决定之前请到设置里看全文。"), "{told}");
        // A refusal says nothing about what allowing would mean.
        assert_eq!(
            describe_blocked(&request("refused")),
            "候选已保留；你之前选择了不执行下面这些工作区命令，本轮没有执行，也没有合入。\n\n来自 package.json 里的 scripts：\n- `test`：`node a.js node 'b'.js`\n\n可在「设置 → 模型调度」的“工作区命令”里查看、确认或撤销，确认后重新发起即可。"
        );
    }

    fn test_state(data: &std::path::Path) -> Shared {
        let hub = Arc::new(crate::server::Hub::default());
        Arc::new(crate::server::AppState {
            access: crate::access::Access::new(0, false),
            db: crate::db::Db::start(crate::db::open_database(data).unwrap().conn),
            secrets: Arc::new(crate::secret::SecretBox::new(data.join("secret.key"))),
            pty: crate::pty::PtyManager::new(crate::server::pty_events(hub.clone())),
            hub,
            installs: crate::install::Installs::default(),
            home: data.to_path_buf(),
            data_dir: data.to_path_buf(),
            workspace: data.to_string_lossy().into_owned(),
            ui: None,
            cli_store: std::sync::RwLock::new(Vec::new()),
            first_installed_cli: "claude".into(),
            orchestrator: crate::orchestrator::Orchestrator::default(),
            quotas: crate::quota::Tracker::load(data),
            skills: crate::skills::Library::open(data),
            relays: crate::relays::Cache::default(),
            code_index: crate::code_index::Indexer::default(),
        })
    }

    fn dummy_run(workspace_key: &str, policy: Value) -> Run {
        let (_tx, abort) = tokio::sync::watch::channel(false);
        Run {
            run_id: "run_1".into(),
            session_id: "sess_1".into(),
            user_goal: "goal".into(),
            thread_ids: vec![],
            feedback_emitted: false,
            workspace: workspace_key.into(),
            workspace_key: workspace_key.into(),
            policy,
            supervisor_id: "claude".into(),
            tasks: vec![],
            threads: vec![],
            states: std::collections::HashMap::new(),
            commits: std::collections::HashMap::new(),
            locks: serde_json::Map::new(),
            levels: std::collections::HashMap::new(),
            cancelled: false,
            finalizing: false,
            evidence: serde_json::Map::new(),
            integration: None,
            allow_auto_publish: false,
            abort,
            candidate_sha: String::new(),
            disable_prerequisites: false,
            stops: Arc::default(),
            not_begun: None,
            unstarted: vec![],
        }
    }

    #[tokio::test]
    async fn n15_cli_review_allowed_and_checks_require_both_run_and_current_policy() {
        let data = crate::util::test_dir("batch-review-auth");
        let state = test_state(&data);
        let key = data.to_string_lossy().into_owned();

        // Neither run nor DB allows cli review
        let run_none = dummy_run(&key, json!({}));
        assert!(!cli_review_allowed(&state, &run_none).await);
        assert!(current_checks(&state, &key).await.is_empty());

        // DB allows, but run snapshot did not -> still false
        let k1 = key.clone();
        state
            .db
            .call(move |conn| {
                super::super::store::save_policy(
                    conn,
                    &json!({
                        "cliReviewByWorkspace": { &k1: true },
                        "approvedVerificationChecksByWorkspace": { &k1: ["test", "build"] }
                    }),
                )
            })
            .await
            .unwrap();
        assert!(!cli_review_allowed(&state, &run_none).await);
        assert_eq!(current_checks(&state, &key).await, vec!["test", "build"]);

        // Both run snapshot and DB allow -> true
        let run_ok = dummy_run(&key, json!({"cliReviewByWorkspace": { &key: true }}));
        assert!(cli_review_allowed(&state, &run_ok).await);

        // Revoked in DB -> false even though run snapshot had true
        let k2 = key.clone();
        state.db.call(move |conn| super::super::store::save_policy(conn, &json!({"cliReviewByWorkspace": { &k2: false }}))).await.unwrap();
        assert!(!cli_review_allowed(&state, &run_ok).await);

        state.db.close();
    }
}

#[cfg(test)]
#[path = "review_gate_tests.rs"]
mod gate_tests;
