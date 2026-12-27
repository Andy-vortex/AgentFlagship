//! "续做" (O3-F2-R2): work that stopped at its account's usage limit goes on from what it delivered, by the user's
//! click only. The click is a `resume` whose rows are done again (`tasks`); the candidate stays as it is, so the
//! next member starts from it. `claim` puts the delivery aside in the run's `continued`; when nothing new comes of
//! it, `put_back` makes the run what it was, and the user can still use what was paid for.

use serde_json::{Map, Value, json};

use super::delivery::{affected_tasks, held};
use super::managed::Run;
use super::stopping::has_ended_task;
use crate::local::publish::said_of_theirs;

/// What a review sent back while a delivery was cut short: `{sha, tasks: {id: feedback}}`.
pub const SENT_BACK: &str = "sentBack";
/// The run as it was before the user's click.
pub const CONTINUED: &str = "continued";

/// What describes one candidate: put aside by a click, and brought back with it.
const OF_CANDIDATE: [&str; 9] =
    ["review", "quality", "coverage", "preflight", "impact", "blockReason", "publishIntent", "writeBack", SENT_BACK];

const CUT: &str = "上一次因为账号的用量或付款问题停下了，可能没做完。它交付的改动已经在当前工作树里：请先核对，再接着做完，不要从头重写。";

fn s<'a>(v: &'a Value, key: &str) -> &'a str {
    v[key].as_str().unwrap_or_default()
}

fn arr(v: &Value) -> &[Value] {
    v.as_array().map(Vec::as_slice).unwrap_or_default()
}

fn last<'a>(attempts: &'a [Value], task: &str) -> Option<&'a Value> {
    attempts.iter().rfind(|a| a["taskId"] == task)
}

fn cut(run: &Value, task: &str) -> bool {
    last(arr(&run["attempts"]), task).is_some_and(|a| a["invalidated"] != true && a["unfinished"].is_string())
}

/// What the review said of `task`, when it was sent back with this candidate.
fn feedback<'a>(run: &'a Value, task: &str) -> Option<&'a str> {
    let sent = &run[SENT_BACK];
    sent["tasks"][task].as_str().filter(|_| sent["sha"].is_string() && sent["sha"] == run["candidateSha"])
}

/// The tasks a click does again: those cut short, those the review sent back, and what rests on them.
pub fn tasks(run: &Value) -> Vec<String> {
    let all = arr(&run["tasks"]);
    let roots: Vec<String> =
        all.iter().map(|t| s(t, "id")).filter(|id| cut(run, id) || feedback(run, id).is_some()).map(Into::into).collect();
    let hit = affected_tasks(all, &roots);
    all.iter().map(|t| s(t, "id").to_string()).filter(|id| hit.contains(id)).collect()
}

/// Whether a stored run waits with a delivery that can be gone on with. What stands against it in its folder or
/// repository is for the inspection to find.
pub fn open(run: &Value) -> bool {
    let over = match s(run, "phase") {
        "REVIEWED" | "BLOCKED" | "NEEDS_REWORK" => run["settled"] == true,
        "INTERRUPTED" => run["interruptedPhase"] == "PUBLISHING",
        _ => false,
    };
    // Something of the last write-back may still have to be put in order or told: that comes first.
    let record = &run["writeBack"];
    let folder_as_it_was =
        record.is_null() || matches!(s(record, "state"), "conflict" | "busy" | "refused" | "failed") && said_of_theirs(record).is_none();
    over && held(run) && folder_as_it_was && run["cancelled"] != true && run["dismissed"] != true && !has_ended_task(run)
}

/// `run` as the inspection of a run that can go on reads it.
pub fn as_interrupted(run: &Value) -> Value {
    let mut other = run.clone();
    other["phase"] = json!("INTERRUPTED");
    other["interruptedPhase"] = json!("RUNNING");
    other["publishIntent"] = json!("");
    other
}

/// What the member of `task` is told of why it is asked again.
pub fn why(run: &Value, task: &str) -> Option<String> {
    let said = feedback(run, task);
    match (cut(run, task), said) {
        (true, Some(said)) => Some(format!("{CUT}复核意见：{said}")),
        (true, None) => Some(CUT.into()),
        (false, Some(said)) => Some(said.into()),
        (false, None) => tasks(run).iter().any(|id| id == task).then(|| "前置任务重新交付，原验证结果作废".into()),
    }
}

/// The user's click: puts the deliveries that are done again aside, with all that was found of this candidate.
pub fn claim(run: &mut Value) {
    let again = tasks(run);
    let reworked: Vec<(String, bool)> = again
        .iter()
        .filter(|id| !cut(run, id) || feedback(run, id).is_some())
        .map(|id| (id.clone(), feedback(run, id).is_some()))
        .collect();
    let attempts = arr(&run["attempts"]).to_vec();
    let of_run: Vec<&Value> = again.iter().filter_map(|id| last(&attempts, id)).filter(|a| a["invalidated"] != true).collect();
    let deliveries: Vec<Value> = of_run.into_iter().filter(|a| a["after"].is_string()).cloned().collect();
    // A merge that was cut off has not landed, or there would be nothing to go on with.
    let phase = if run["phase"] == "INTERRUPTED" { json!("REVIEWED") } else { run["phase"].clone() };
    let mut before = json!({"sha": run["candidateSha"], "phase": phase, "taskThreads": run["taskThreads"], "threadIds": run["threadIds"], "lockedAgentIds": run["lockedAgentIds"],
        "known": attempts.iter().map(|a| a["id"].clone()).collect::<Vec<_>>(), "deliveries": deliveries});
    for key in OF_CANDIDATE {
        before[key] = run[key].clone();
        run[key] = Value::Null;
    }
    if before["publishIntent"].is_null() || run["phase"] == "INTERRUPTED" {
        before["publishIntent"] = json!("");
    }
    for a in run["attempts"].as_array_mut().into_iter().flatten().filter(|a| deliveries.iter().any(|d| d["id"] == a["id"])) {
        // The member did nothing wrong by a limit: that counts as no rework of its own.
        if let Some((_, direct)) = reworked.iter().find(|(id, _)| a["taskId"] == id.as_str()) {
            a["rework"] = json!(if *direct { "direct" } else { "downstream" });
        }
        a["invalidated"] = json!(true);
    }
    run[CONTINUED] = before;
}

/// Makes a run what it was before the click, when nothing was delivered since: `record` holds the fields of a stored run. The attempts
/// made since stay in its list, before the deliveries that count again. The phase it is back in.
fn restore(record: &mut Map<String, Value>) -> Option<&'static str> {
    let before = record.get(CONTINUED).filter(|b| b.is_object())?.clone();
    let mut attempts = record.get("attempts").map(arr).unwrap_or_default().to_vec();
    let known = arr(&before["known"]);
    if attempts.iter().any(|a| !known.contains(&a["id"]) && a["receipt"] == "PASSED") {
        return None;
    }
    let phase = match s(&before, "phase") {
        "REVIEWED" => "REVIEWED",
        "NEEDS_REWORK" => "NEEDS_REWORK",
        _ => "BLOCKED",
    };
    let deliveries = arr(&before["deliveries"]);
    attempts.retain(|a| !deliveries.iter().any(|d| d["id"] == a["id"]));
    attempts.extend(deliveries.iter().cloned());
    for key in OF_CANDIDATE {
        record.insert(key.into(), before[key].clone());
    }
    // The review stands for the same deliveries; only the count of attempts has grown (`valid_quality`).
    for row in record.get_mut("quality").and_then(|q| q["tasks"].as_array_mut()).into_iter().flatten() {
        row["attempts"] = json!(attempts.iter().filter(|a| a["taskId"] == row["id"]).count());
    }
    record.insert("attempts".into(), json!(attempts));
    record.insert(CONTINUED.into(), Value::Null);
    Some(phase)
}

/// What is told of work that was cut short when its member came to its end this time and left it as it was: that may
/// be since nothing was missing, or since it did nothing.
pub const UNCHANGED: &str = "上一次因为账号的用量或付款问题没有正常做完就停了；这次续做，成员正常结束，但没有再改动文件。可能本来就做完了，也可能没有接着做，交付可能不完整。请先看过改动再决定要不要用。";

/// A delivery that a member asked by "go on" may leave as it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Kept {
    /// It was cut short.
    pub cut: bool,
}

/// What `task` delivered before the user's "go on"; none in any other run.
pub fn kept(run: &Run, task: &str) -> Option<Kept> {
    run.evidence.get(CONTINUED).filter(|c| c.is_object())?;
    let attempts = run.attempts();
    let earlier = attempts.iter().rfind(|a| a["taskId"] == task && a["receipt"] == "PASSED" && a["after"].is_string())?;
    Some(Kept { cut: earlier["unfinished"].is_string() })
}

/// `restore` for a stored run that did not come to its end (a restart, a start that failed).
pub fn put_back_stored(run: &mut Value) -> bool {
    let before = run[CONTINUED].clone();
    if run["cancelled"] == true || before["sha"] != run["candidateSha"] || !["PREPARING", "RUNNING"].contains(&s(run, "phase")) {
        return false;
    }
    let Some(phase) = run.as_object_mut().and_then(restore) else { return false };
    run["phase"] = json!(phase);
    run["settled"] = json!(true);
    run["taskThreads"] = before["taskThreads"].clone();
    run["threadIds"] = before["threadIds"].clone();
    run["lockedAgentIds"] = before["lockedAgentIds"].clone();
    true
}

/// `restore` for the run at its end, with the candidate at `sha` (empty: it could not be opened).
pub fn put_back(run: &mut Run, sha: &str) -> Option<&'static str> {
    let before = run.evidence.get(CONTINUED)?.clone();
    if !sha.is_empty() && before["sha"] != sha {
        return None;
    }
    let phase = restore(&mut run.evidence)?;
    let thread = |id: &str| before["taskThreads"][id].as_str().unwrap_or_default().to_string();
    run.threads = run.tasks.iter().map(|t| (s(t, "id").to_string(), thread(s(t, "id")))).collect();
    run.thread_ids = arr(&before["threadIds"]).iter().filter_map(|t| t.as_str().map(Into::into)).collect();
    // A member that broke off holds its task from then on, which is for going on from there.
    run.locks = before["lockedAgentIds"].as_object().cloned().unwrap_or_default();
    Some(phase)
}

/// Whether every task a click would do again may still be tried, with `limit` tries for each.
pub fn tries_left(attempts: &[Value], again: &[String], limit: i64) -> bool {
    again.iter().all(|id| (attempts.iter().filter(|a| a["taskId"] == id.as_str()).count() as i64) < limit)
}

#[cfg(test)]
#[path = "carry_on_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "carry_on_end_tests.rs"]
mod end_tests;
