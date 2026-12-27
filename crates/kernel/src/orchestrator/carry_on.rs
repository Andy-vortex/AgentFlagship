//! "续做" (O3-F2): work that stopped at its account's usage limit goes on from what it delivered, by the user's
//! click only. The click is a `resume` whose rows are done again (`tasks`), and one transaction:
//!
//! - It starts each of them once and has the result reviewed once. Nothing of it starts anything again: not the
//!   review (`finish::requeue`), not a member's delivery check (`worker::attempt`), not a restart.
//! - It works on a candidate of its own, forked from the one that waits (`RunIntegration::fork`). That one is not
//!   touched, so its commit and the review of it stay good.
//! - It ends in one of two ways. A new delivery passed its review: the run goes on with that. Or anything else: the
//!   run is what it was before the click (`put_back`, `put_back_stored`), less one try of each task that was
//!   started, and what the go made is named (`left_behind`).
//!
//! `claim` keeps what the run was in its `continued` for as long as the go lasts.

use std::path::Path;
use std::sync::Arc;

use serde_json::{Map, Value, json};

use super::delivery::{ASIDE, affected_tasks, held};
use super::git_run::RunIntegration;
use super::managed::Run;
use super::recovery::retries_left;
use super::stopping::has_ended_task;
use crate::local::publish::said_of_theirs;
use crate::local::work::LOCAL_FOLDER;

/// What a review sent back while a delivery was cut short: `{sha, tasks: {id: feedback}}`.
pub const SENT_BACK: &str = "sentBack";
/// The run as it was before the user's click.
pub const CONTINUED: &str = "continued";
/// What goes that came to nothing have made and where it is, oldest first: `[{branch?, paths}]`.
pub const LEFT: &str = "leftBehind";

/// What describes one candidate: put aside by a click, and brought back with it.
const OF_CANDIDATE: [&str; 9] =
    ["review", "quality", "coverage", "preflight", "impact", "blockReason", "publishIntent", "writeBack", SENT_BACK];

/// What else of a run a click changes, or what it starts.
const OF_CLICK: [&str; 10] = [
    "candidateSha",
    "candidateBranch",
    "candidatePath",
    "taskThreads",
    "threadIds",
    "lockedAgentIds",
    "feedbackId",
    "resumed",
    "dismissed",
    "attempts",
];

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
/// `routes`: who was to do what before it.
pub fn claim(run: &mut Value, routes: Value) {
    let again = tasks(run);
    let reworked: Vec<(String, bool)> = again
        .iter()
        .filter(|id| !cut(run, id) || feedback(run, id).is_some())
        .map(|id| (id.clone(), feedback(run, id).is_some()))
        .collect();
    let attempts = arr(&run["attempts"]).to_vec();
    let of_run: Vec<&Value> = again.iter().filter_map(|id| last(&attempts, id)).filter(|a| a["invalidated"] != true).collect();
    let deliveries: Vec<&Value> = of_run.into_iter().filter(|a| a["after"].is_string()).collect();
    // A merge that was cut off has not landed, or there would be nothing to go on with.
    let merging = run["phase"] == "INTERRUPTED";
    let mut before = json!({"phase": if merging { json!("REVIEWED") } else { run["phase"].clone() }, "routes": routes});
    for key in OF_CLICK {
        before[key] = run[key].clone();
    }
    for key in OF_CANDIDATE {
        before[key] = run[key].clone();
        run[key] = Value::Null;
    }
    if before["publishIntent"].is_null() || merging {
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

/// Whether the run works on a click of "go on".
pub fn going_on(run: &Run) -> bool {
    run.evidence.get(CONTINUED).is_some_and(Value::is_object)
}

/// `attempts` of goes that came to nothing, as they stay on record.
fn aside<'a>(attempts: impl Iterator<Item = &'a Value>) -> Vec<Value> {
    let mut all: Vec<Value> = attempts.cloned().collect();
    for a in &mut all {
        a["invalidated"] = json!(true);
        a[ASIDE] = json!(true);
    }
    all
}

/// Adds the attempts of `other`, a record of a go that is undone, that `run` does not know: they were paid for.
pub fn add_tries(run: &mut Value, other: &Value) {
    let known = arr(&run["attempts"]);
    let mut all = aside(arr(&other["attempts"]).iter().filter(|a| !known.iter().any(|k| k["id"] == a["id"])));
    if !all.is_empty() {
        all.extend(known.iter().cloned());
        run["attempts"] = json!(all);
    }
}

/// Makes a run what it was before the click: `record` holds the fields of a stored run. The attempts made since stay in
/// its list for the count of tries, before all that count again, and are marked as no part of the candidate. `branch` and
/// `path` are where the go had its own candidate. The phase it is back in.
fn restore(record: &mut Map<String, Value>, branch: Option<&str>, path: Option<&str>) -> Option<&'static str> {
    let before = record.get(CONTINUED).filter(|b| b.is_object())?.clone();
    let earlier = arr(&before["attempts"]);
    let now = record.get("attempts").map(arr).unwrap_or_default();
    let mut attempts = aside(now.iter().filter(|a| !earlier.iter().any(|e| e["id"] == a["id"])));
    // What a member had written when it stopped is in the folder it worked in, unless that was cleared.
    let unfinished = attempts.iter().filter(|a| a["receipt"] != "PASSED").filter_map(|a| a["path"].as_str());
    let paths: Vec<&str> = path.into_iter().chain(unfinished).filter(|p| Path::new(p).is_dir()).collect();
    let mut left = record.get(LEFT).map(arr).unwrap_or_default().to_vec();
    left.push(if branch.is_some() || !paths.is_empty() { json!({"branch": branch, "paths": paths}) } else { Value::Null });
    record.insert(LEFT.into(), json!(left));
    attempts.extend(earlier.iter().cloned());
    for key in OF_CANDIDATE.into_iter().chain(["feedbackId", "resumed", "dismissed", "routes"]) {
        record.insert(key.into(), before[key].clone());
    }
    record.insert("attempts".into(), json!(attempts));
    record.insert(CONTINUED.into(), Value::Null);
    Some(match s(&before, "phase") {
        "REVIEWED" => "REVIEWED",
        "NEEDS_REWORK" => "NEEDS_REWORK",
        _ => "BLOCKED",
    })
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

fn changes_files(task: &Value) -> bool {
    task["role"] != "verify" && task["writeScope"].as_array().is_none_or(|scope| !scope.is_empty())
}

/// What `task` delivered before the user's "go on", when that was a change of files; none in any other run. A check
/// changes nothing however well it is done: it is judged by what it says, like the first time.
pub fn kept(run: &Run, task: &Value) -> Option<Kept> {
    going_on(run).then(|| kept_of(&run.attempts(), task))?
}

fn kept_of(attempts: &[Value], task: &Value) -> Option<Kept> {
    if !changes_files(task) {
        return None;
    }
    let delivered = || attempts.iter().filter(|a| a["taskId"] == task["id"] && a["receipt"] == "PASSED" && a["after"].is_string());
    delivered().find(|a| a["before"] != a["after"])?;
    Some(Kept { cut: delivered().next_back()?["unfinished"].is_string() })
}

/// Whether the member of `task` stopped at its limit once more: the go has come to nothing then, whatever was delivered.
pub fn cut_again(run: &Run, task: &str) -> bool {
    let attempts = run.attempts();
    going_on(run) && last(&attempts, task).is_some_and(|a| a["unfinished"].as_str().is_some_and(|why| why != UNCHANGED))
}

/// `restore` for a stored run that did not come to its end (a restart, a start that failed). The user's own stop ends it.
pub fn put_back_stored(run: &mut Value) -> bool {
    let before = run[CONTINUED].clone();
    if run["cancelled"] == true || has_ended_task(run) || !["PREPARING", "RUNNING", "REVIEWING"].contains(&s(run, "phase")) {
        return false;
    }
    // Its candidate is still there, with what was taken over: nobody closed it.
    let brought = |a: &Value| a["receipt"] == "PASSED" && !arr(&before["attempts"]).iter().any(|e| e["id"] == a["id"]);
    let forked = run["candidateBranch"] != before["candidateBranch"] && arr(&run["attempts"]).iter().any(brought);
    let (branch, path) = (s(run, "candidateBranch").to_string(), s(run, "candidatePath").to_string());
    let (branch, path) = if forked { (Some(branch.as_str()), Some(path.as_str())) } else { (None, None) };
    let Some(phase) = run.as_object_mut().and_then(|record| restore(record, branch, path)) else { return false };
    for key in OF_CLICK.into_iter().filter(|key| *key != "attempts") {
        run[key] = before[key].clone();
    }
    run["phase"] = json!(phase);
    run["settled"] = json!(true);
    run["creatingCandidate"] = json!(false);
    true
}

/// A run that is what it was before the click.
pub struct Back {
    pub phase: &'static str,
    pub sha: String,
    /// The candidate of the go, and whether anything is on it.
    pub fork: Option<(Arc<RunIntegration>, bool)>,
}

/// `restore` for the run at its end.
pub async fn put_back(run: &mut Run) -> Option<Back> {
    let before = run.evidence.get(CONTINUED).filter(|b| b.is_object())?.clone();
    let sha = s(&before, "candidateSha").to_string();
    let mut fork = None;
    if let Some((own, origin)) = run.integration.clone().and_then(|own| Some((own.clone(), own.origin()?))) {
        let more = own.source_ref().await != sha;
        run.integration = Some(origin);
        fork = Some((own, more));
    }
    let branch = fork.as_ref().filter(|(_, more)| *more).map(|(own, _)| own.candidate_branch.as_str());
    let phase = restore(&mut run.evidence, branch, None)?;
    let thread = |id: &str| before["taskThreads"][id].as_str().unwrap_or_default().to_string();
    run.threads = run.tasks.iter().map(|t| (s(t, "id").to_string(), thread(s(t, "id")))).collect();
    run.thread_ids = arr(&before["threadIds"]).iter().filter_map(|t| t.as_str().map(Into::into)).collect();
    // A member that broke off holds its task from then on, which is for going on from there.
    run.locks = before["lockedAgentIds"].as_object().cloned().unwrap_or_default();
    run.candidate_sha = sha.clone();
    Some(Back { phase, sha, fork })
}

/// Where the things of one go are. Ends a sentence.
fn place(run: &Value, left: &Value) -> Option<String> {
    let branch = left["branch"].as_str().map(|branch| match run["targetKind"] == LOCAL_FOLDER {
        true => format!("内部副本 `{}` 的分支 `{branch}`", s(run, "workspace")),
        false => format!("分支 `{branch}`"),
    });
    let paths = arr(&left["paths"]).iter().filter_map(|p| Some(format!("工作树 `{}`", p.as_str()?)));
    let all: Vec<String> = branch.into_iter().chain(paths).collect();
    (!all.is_empty()).then(|| format!("{}。", all.join("、")))
}

/// How many goes of a stored run have come to nothing.
pub fn undone(run: &Value) -> usize {
    arr(&run[LEFT]).len()
}

/// Where the user finds what goes that came to nothing have made. `only_last`: of the one that has just ended.
pub fn left_behind(run: &Value, only_last: bool) -> Option<String> {
    let all = arr(&run[LEFT]);
    let of = if only_last { &all[all.len().saturating_sub(1)..] } else { all };
    let places: Vec<String> = of.iter().filter_map(|left| place(run, left)).collect();
    (!places.is_empty()).then(|| format!("没做成的续做留下的改动没有丢，也没有算进这份交付：{}", places.concat()))
}

/// How often a click can at most still do each of `again`. `saved`: the limit stored with the thread of a task.
pub fn tries_left(attempts: &[Value], again: &[String], saved: impl Fn(&str) -> Option<i64>) -> i64 {
    let of = |id: &String| attempts.iter().filter(|a| a["taskId"] == id.as_str()).cloned().collect::<Vec<_>>();
    again.iter().map(|id| retries_left(&of(id), saved(id))).min().unwrap_or(0)
}

/// What a run that is back is said to be.
pub fn back_again(run: &Value) -> String {
    let use_it = if run["targetKind"] == LOCAL_FOLDER { "写回" } else { "合入" };
    let stands = format!("已经回到续做之前：那份交付原样还在，没有{use_it}，可以再决定。");
    format!("{stands}{}", left_behind(run, true).map(|left| format!("\n{left}")).unwrap_or_default())
}

/// What the user of a run that waits with work cut short can do, with `tries` left: said here and nowhere else, so that
/// nobody is sent to a button that is not there.
pub fn what_now(run: &Value, tries: i64) -> String {
    let (local, passed) = (run["targetKind"] == LOCAL_FOLDER, run["phase"] == "REVIEWED");
    if prepares(run) {
        return "软件没有自动重做。先在恢复区点“准备依赖并仅重验”。".into();
    }
    if tries > 0 {
        return format!(
            "软件没有自动重做。想接着做完的话，可以在恢复区点“续做”：从现在这份改动往下做，会用到成员的额度或费用。最多还能续做 {tries} 次。"
        );
    }
    let ways = match (passed, local) {
        (true, true) => "点“写回文件夹”用现在这份，或点“保留现场并结束”收掉这一轮",
        (true, false) => "点“合入候选提交”用现在这份，或点“保留现场并结束”收掉这一轮",
        (false, true) => "点“收起，不续做”，或点“保留现场并结束”收掉这一轮，改动都留着",
        (false, false) => "点“收起，不续做”，改动留在候选分支里",
    };
    format!("续做的次数已经用完，不能再续做。现在可以在恢复区{ways}。")
}

/// Whether the check of its result only lacks what an offline preparation could supply: that comes before all else.
pub fn prepares(run: &Value) -> bool {
    run["phase"] == "BLOCKED"
        && run["blockReason"] == "MISSING_DEPENDENCY"
        && run["preflight"]["eligible"] == true
        && run["preflight"]["sha"] == run["candidateSha"]
        && run["preflight"]["lockHash"].as_str().is_some_and(|hash| !hash.is_empty())
}

#[cfg(test)]
#[path = "carry_on_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "carry_on_end_tests.rs"]
mod end_tests;
