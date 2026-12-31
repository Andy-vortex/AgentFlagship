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
//! - Only the user's own stop ends the run. The one that waited and what the go made both stay, and are named
//!   (`stopped`, `after_stop`).
//!
//! Whatever was paid for is in the candidate, or the user is told where it is (`made`): the ways are listed in
//! `carry_on_place_tests.rs`.
//!
//! `claim` keeps what the run was in its `continued` for as long as the go lasts.

use std::path::Path;
use std::sync::Arc;

use serde_json::{Map, Value, json};

use super::batch_review::MERGE_LEFT;
use super::delivery::{ASIDE, affected_tasks, held};
use super::git_run::{Found, GitError, RunIntegration};
use super::managed::Run;
use super::recovery::{Tries, tries_of};
use super::stopping::has_ended_task;
use super::take_back::launched;
use super::text::js_head;
use crate::local::publish::said_of_theirs;
use crate::local::work::LOCAL_FOLDER;

/// What a review sent back while a delivery was cut short: `{sha, tasks: {id: feedback}}`.
pub const SENT_BACK: &str = "sentBack";
/// The run as it was before the user's click.
pub const CONTINUED: &str = "continued";
/// What goes that came to nothing have made and where it is, oldest first: what `made` says of each.
pub const LEFT: &str = "leftBehind";
/// Of an attempt: why the candidate could not take what its member delivered.
pub const REFUSED: &str = "refused";
/// Of a run: member-made commits pinned under `refs/agentoffice/kept/…` before a rework deleted their branches.
pub const KEPT_REFS: &str = "keptRefs";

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
    // A merge that was cut off may have left the project's files half done, whatever else the run is read as.
    if run["interruptedPhase"] == "PUBLISHING" {
        other[MERGE_LEFT] = json!(true);
    }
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
    // A merge that was cut off has not landed, or there would be nothing to go on with. Nor is anything of it left in the
    // project: that was looked at for this click.
    run[MERGE_LEFT] = Value::Null;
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

/// Whether the candidate took what the member of `attempt` delivered.
fn taken_in(attempt: &Value) -> bool {
    attempt["receipt"] == "PASSED" && attempt["after"].is_string()
}

/// What the `attempts` of one go have made and where it is, or null: on its own branch (`branch`, when anything is on
/// it), in the work tree of that (`path`), and in the folders of members whose work was not taken in, as it was not
/// finished (`paths`) or as the candidate refused it (`refused`). A folder that was cleared held nothing more.
fn made(attempts: &[Value], branch: Option<Value>, path: Option<&str>) -> Value {
    let there = |a: &&Value| a["path"].as_str().is_some_and(|p| Path::new(p).is_dir());
    let (done, open): (Vec<&Value>, Vec<&Value>) =
        attempts.iter().filter(|a| !taken_in(a)).filter(there).partition(|a| a["receipt"] == "PASSED");
    let path = path.filter(|p| Path::new(p).is_dir());
    if branch.is_none() && path.is_none() && done.is_empty() && open.is_empty() {
        return Value::Null;
    }
    let paths: Vec<&Value> = open.into_iter().map(|a| &a["path"]).collect();
    let refused: Vec<Value> = done.into_iter().map(|a| json!({"path": a["path"], "why": a[REFUSED]})).collect();
    let branch = branch.unwrap_or_default();
    json!({"branch": branch["branch"], "sha": branch["sha"], "gone": branch["gone"], "path": path, "paths": paths, "refused": refused})
}

/// `gone`: whether the branch does not have the commit any more, or why that is not known.
fn on_branch(branch: &str, sha: &str, found: &Found) -> Value {
    let gone = match found {
        Found::There => json!(false),
        Found::Changed => json!(true),
        Found::Unchecked(why) => json!(why),
    };
    json!({"branch": branch, "sha": sha, "gone": gone})
}

/// After a restart nobody has asked Git yet.
fn not_asked() -> Found {
    Found::Unchecked("重启后还没有核对过".into())
}

/// Why `candidate` did not take a delivery, for the user. Ends no sentence.
pub async fn why_refused(candidate: &RunIntegration, error: &GitError) -> String {
    // A look of its own: a folder that is gone is no silent Git, and a silent Git is no candidate that is gone.
    if candidate.is_there().await == Found::Changed {
        return if candidate.origin().is_some() {
            "续做另开的候选分支或它的工作树对不上了，可能被别的操作删掉或改过"
        } else {
            "候选分支或它的工作树对不上了，可能被别的操作删掉或改过"
        }
        .into();
    }
    match error {
        // Nothing is known then of the candidate, and nothing is wrong with the delivery.
        GitError::NoAnswer(_) => format!("{error}它收进去了没有，这不是交付本身的问题"),
        GitError::DeliveryChanged(_) => {
            "提交进去的内容和成员写下的不一样，可能是仓库的提交检查改动了文件；先处理好它，不然下次也收不进来".into()
        }
        // Git refused it, or a check of ours before that: the words say which.
        _ => {
            let said = error.to_string().split_whitespace().collect::<Vec<_>>().join(" ").replace('`', "'");
            format!("没有放行，原因是“{}”；先处理好它，不然下次也收不进来", js_head(&said, 200))
        }
    }
}

/// Truthful summary for an ordinary-run attempt that completed its delivery but could not be staged
/// into the candidate (non-position refusal). Shared by `finish.rs` and `recovery.rs`.
pub fn stage_refused_note(attempt: &Value) -> Option<String> {
    if attempt["receipt"] != "PASSED"
        || attempt.get("after").is_some_and(|v| !v.is_null())
        || attempt[super::position_limits::REFUSED].is_object()
    {
        return None;
    }
    let why = attempt[REFUSED].as_str().filter(|w| !w.is_empty())?;
    let path = s(attempt, "path");
    let branch = s(attempt, "branch");
    let branch_part = if branch.is_empty() { String::new() } else { format!("（分支 `{branch}`）") };
    Some(format!("成员已完成改动，但没能收进候选：{why}。成果留在工作树 `{path}`{branch_part}，可直接从该目录取用"))
}

/// Truthful one-line note appended to a rework receipt/thread line when the member's prior commit was pinned.
pub fn kept_ref_rework_note(reference: &str, tip: &str) -> String {
    format!(
        "上一次提交的内容已另存在引用 `{reference}`（提交 `{}`），可用 `git checkout -b recovered-attempt {reference}` 取回。",
        js_head(tip, 12)
    )
}

/// Truthful user-facing summary of all kept member-commit refs on an unmerged run, shared by
/// `finish.rs`, `recovery.rs`, and `recovery_ops.rs` (when ending without merge).
pub fn kept_refs_note(run: &Value) -> Option<String> {
    let list = arr(&run[KEPT_REFS]);
    if list.is_empty() {
        return None;
    }
    let mut lines = vec![format!("本轮重做前保留了 {} 份成员自己提交过的内容（不在常规分支列表里）：", list.len())];
    for (idx, item) in list.iter().enumerate() {
        let attempt = item["attempt"].as_i64().unwrap_or((idx + 1) as i64);
        let reference = s(item, "ref");
        if reference.is_empty() {
            continue;
        }
        let sha = js_head(s(item, "sha"), 12);
        let branch_hint = format!("recovered-{}", idx + 1);
        lines.push(format!(
            "- 第 {attempt} 次尝试：引用 `{reference}`（提交 `{sha}`），取回：`git checkout -b {branch_hint} {reference}`，不要了可删：`git update-ref -d {reference}`"
        ));
    }
    (lines.len() > 1).then(|| lines.join("\n"))
}

pub(super) fn append_kept_refs(run: &Value, preview: &mut Value) {
    if let Some(kept) = kept_refs_note(run) {
        preview["reason"] = json!(format!("{}\n{kept}", s(preview, "reason")));
    }
}

/// `attempts` of goes that came to nothing, as they stay on record: each is a try that was used. One whose member was
/// never started is none.
fn aside<'a>(attempts: impl Iterator<Item = &'a Value>) -> Vec<Value> {
    let mut all: Vec<Value> = attempts.filter(|a| a["launched"] != false).cloned().collect();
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
/// `path`: see `made`. The phase it is back in.
fn restore(record: &mut Map<String, Value>, branch: Option<Value>, path: Option<&str>) -> Option<&'static str> {
    let before = record.get(CONTINUED).filter(|b| b.is_object())?.clone();
    let earlier = arr(&before["attempts"]);
    let now = record.get("attempts").map(arr).unwrap_or_default();
    let new: Vec<Value> = now.iter().filter(|a| !earlier.iter().any(|e| e["id"] == a["id"])).cloned().collect();
    let mut left = record.get(LEFT).map(arr).unwrap_or_default().to_vec();
    left.push(made(&new, branch, path));
    let mut attempts = aside(new.iter());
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

/// The attempts a go has made so far.
fn since<'a>(run: &'a Value, before: &'a Value) -> impl Iterator<Item = &'a Value> {
    arr(&run["attempts"]).iter().filter(|a| !arr(&before["attempts"]).iter().any(|e| e["id"] == a["id"]))
}

/// Whether the run works on a "go on" for which no member was started yet, as far as is known: the fact that uses up an
/// approval ([`launched`]).
pub fn unbegun(run: &Run) -> bool {
    let Some(before) = run.evidence.get(CONTINUED).filter(|b| b.is_object()) else { return false };
    let attempts = json!({"attempts": run.attempts()});
    !launched(&json!(since(&attempts, before).collect::<Vec<_>>()))
}

/// Of a stored run whose go is not over: the branch of the go and its work tree, when anything was taken in there. They
/// are still there: nobody closed them.
fn of_its_own(run: &Value) -> Option<(Value, String)> {
    let before = &run[CONTINUED];
    let more = |a: &Value| taken_in(a) && a["before"] != a["after"];
    let forked = run["candidateBranch"] != before["candidateBranch"] && since(run, before).any(more);
    forked.then(|| (on_branch(s(run, "candidateBranch"), s(run, "candidateSha"), &not_asked()), s(run, "candidatePath").to_string()))
}

/// `restore` for a stored run that did not come to its end (a restart, a start that failed). The user's own stop ends it.
pub fn put_back_stored(run: &mut Value) -> bool {
    let before = run[CONTINUED].clone();
    if run["cancelled"] == true || has_ended_task(run) || !["PREPARING", "RUNNING", "REVIEWING"].contains(&s(run, "phase")) {
        return false;
    }
    let (branch, path) = of_its_own(run).unzip();
    let Some(phase) = run.as_object_mut().and_then(|record| restore(record, branch, path.as_deref())) else { return false };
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
    /// Whether what waited is there as it was: the user can have removed it meanwhile.
    pub stands: Found,
    /// The candidate of the go, and whether anything is on it.
    pub fork: Option<(Arc<RunIntegration>, bool)>,
}

/// `restore` for the run at its end.
pub async fn put_back(run: &mut Run) -> Option<Back> {
    let before = run.evidence.get(CONTINUED).filter(|b| b.is_object())?.clone();
    let sha = s(&before, "candidateSha").to_string();
    let (mut fork, mut stands, mut branch) = (None, Found::There, None);
    if let Some((own, origin)) = run.integration.clone().and_then(|own| Some((own.clone(), own.origin()?))) {
        let made = own.source_ref().await;
        if made != sha {
            branch = Some(on_branch(&own.candidate_branch, &made, &own.on_its_branch().await));
        }
        stands = origin.is_there().await;
        run.integration = Some(origin);
        fork = Some((own, branch.is_some()));
    }
    let phase = restore(&mut run.evidence, branch, None)?;
    let thread = |id: &str| before["taskThreads"][id].as_str().unwrap_or_default().to_string();
    run.threads = run.tasks.iter().map(|t| (s(t, "id").to_string(), thread(s(t, "id")))).collect();
    run.thread_ids = arr(&before["threadIds"]).iter().filter_map(|t| t.as_str().map(Into::into)).collect();
    // A member that broke off holds its task from then on, which is for going on from there.
    run.locks = before["lockedAgentIds"].as_object().cloned().unwrap_or_default();
    run.candidate_sha = sha.clone();
    Some(Back { phase, sha, stands, fork })
}

/// The end of a go by the user's stop, of all of it or of one of its tasks.
pub struct Stopped {
    /// What is told of it. Ends a sentence.
    pub told: String,
    /// The candidate of the run from now on, and its commit.
    pub sha: String,
    /// The other candidate, and whether its branch stays.
    pub beside: Option<(Arc<RunIntegration>, bool)>,
}

/// The run is over with this. The user paid for the one that waited and for what the go made: the branches of both stay.
pub async fn stopped(run: &mut Run) -> Option<Stopped> {
    let before = run.evidence.get(CONTINUED).filter(|b| b.is_object())?.clone();
    let own = run.integration.clone()?;
    let origin = own.origin()?;
    let (sha, new) = (s(&before, "candidateSha").to_string(), own.source_ref().await);
    let more = new != sha;
    let branch = if more { Some(on_branch(&own.candidate_branch, &new, &own.on_its_branch().await)) } else { None };
    let attempts: Vec<Value> = since(&json!({"attempts": run.attempts()}), &before).cloned().collect();
    let was = on_branch(&origin.candidate_branch, &sha, &origin.on_its_branch().await);
    let told = both(&run.snapshot("INTERRUPTED", None), &was, &made(&attempts, branch, None));
    run.evidence.insert(CONTINUED.into(), Value::Null);
    if more {
        return Some(Stopped { told, sha: new, beside: Some((origin, true)) });
    }
    run.integration = Some(origin);
    run.candidate_sha = sha.clone();
    Some(Stopped { told, sha, beside: Some((own, false)) })
}

/// What `stopped` tells, for a stored run whose kernel was gone before it came to that; none for any other run.
pub fn after_stop(run: &Value) -> Option<String> {
    let before = &run[CONTINUED];
    if !before.is_object() || run["cancelled"] != true && !has_ended_task(run) {
        return None;
    }
    let (branch, path) = of_its_own(run).unzip();
    let attempts: Vec<Value> = since(run, before).cloned().collect();
    let was = on_branch(s(before, "candidateBranch"), s(before, "candidateSha"), &not_asked());
    Some(both(run, &was, &made(&attempts, branch, path.as_deref())))
}

fn both(run: &Value, was: &Value, made: &Value) -> String {
    let new = match places(run, made) {
        Some(places) => format!("这次续做做出来的也留着：{places}"),
        None => "这次续做还没有做出新的东西。".into(),
    };
    let use_it = if run["targetKind"] == LOCAL_FOLDER { "写回" } else { "合入" };
    // Only where that was looked at: somebody else may have touched it while the kernel was gone.
    let kept = if was["gone"] == false { "没有动，" } else { "" };
    format!("原来那份交付{kept}在{}。{new}都没有{use_it}。这一轮到此结束，不能再续做；要用的话，请从上面说的地方取。", branch_at(run, was))
}

/// Where the commit of a candidate is.
fn branch_at(run: &Value, branch: &Value) -> String {
    let copy = if run["targetKind"] == LOCAL_FOLDER { format!("内部副本 `{}` 的", s(run, "workspace")) } else { String::new() };
    let (name, sha) = (s(branch, "branch"), s(branch, "sha"));
    match &branch["gone"] {
        Value::Bool(true) => format!("{copy}提交 `{sha}`（它的分支 `{name}` 已经不在了，或者被改过）"),
        Value::String(why) => format!("{copy}分支 `{name}`（提交 `{}`；{why}）", js_head(sha, 12)),
        _ => format!("{copy}分支 `{name}`（提交 `{}`）", js_head(sha, 12)),
    }
}

/// Where the things of one go are (`made`). Ends a sentence.
fn places(run: &Value, made: &Value) -> Option<String> {
    let branch = made["branch"].is_string().then(|| branch_at(run, made));
    let path = made["path"].as_str().map(|p| format!("它的工作树 `{p}`"));
    let open = arr(&made["paths"]).iter().filter_map(|p| Some(format!("工作树 `{}`（没有做完，或者没有通过核验）", p.as_str()?)));
    let refused = arr(&made["refused"]).iter().map(|r| {
        let why = r["why"].as_str().map_or("内核在收进之前停了".to_string(), str::to_string);
        format!("工作树 `{}`（做完了，但没能收进候选：{why}。可以直接从这里取用）", s(r, "path"))
    });
    let all: Vec<String> = branch.into_iter().chain(path).chain(refused).chain(open).collect();
    (!all.is_empty()).then(|| format!("{}。", all.join("、")))
}

/// Whether a member of the go that is over did its work, and the candidate could not take it.
pub fn any_refused(run: &Run) -> bool {
    let Some(before) = run.evidence.get(CONTINUED).filter(|b| b.is_object()) else { return false };
    since(&json!({"attempts": run.attempts()}), before).any(|a| a[REFUSED].is_string())
}

/// How many goes of a stored run have come to nothing.
pub fn undone(run: &Value) -> usize {
    arr(&run[LEFT]).len()
}

/// Where the user finds what goes that came to nothing have made. `only_last`: of the one that has just ended.
pub fn left_behind(run: &Value, only_last: bool) -> Option<String> {
    let all = arr(&run[LEFT]);
    let of = if only_last { &all[all.len().saturating_sub(1)..] } else { all };
    let places: Vec<String> = of.iter().filter_map(|left| places(run, left)).collect();
    (!places.is_empty()).then(|| format!("没做成的续做留下的改动没有丢，也没有算进这份交付：{}", places.concat()))
}

/// How often a click can at most still do each of `again`. `saved`: the limit stored with the thread of a task.
pub fn tries_left(attempts: &[Value], again: &[String], saved: impl Fn(&str) -> Option<i64>) -> Tries {
    let of = |id: &String| attempts.iter().filter(|a| a["taskId"] == id.as_str()).cloned().collect::<Vec<_>>();
    let least = |a: Tries, b: Tries| Tries { least: a.least.min(b.least), most: a.most.min(b.most) };
    again.iter().map(|id| tries_of(&of(id), saved(id))).reduce(least).unwrap_or(Tries::NONE)
}

/// What is known of the delivery of a stored run after a restart: no more than can be seen without Git.
pub fn after_restart(run: &Value) -> Found {
    let there = run["candidatePath"].as_str().is_none_or(|p| p.is_empty() || Path::new(p).is_dir());
    if there { not_asked() } else { Found::Changed }
}

/// What a run that is back is said to be. `found`: what waited, looked at now.
pub fn back_again(run: &Value, found: &Found) -> String {
    let use_it = if run["targetKind"] == LOCAL_FOLDER { "写回" } else { "合入" };
    let at = |found: &Found| branch_at(run, &on_branch(s(run, "candidateBranch"), s(run, "candidateSha"), found));
    let is = match found {
        Found::There => format!("已经回到续做之前：那份交付原样还在，没有{use_it}，可以再决定。"),
        Found::Changed => format!(
            "已经回到续做之前，但是那份交付对不上了：{}或者它的工作树，续做期间可能被删掉或改过。没有{use_it}，现场需核对，请到恢复区看。",
            at(&Found::There)
        ),
        Found::Unchecked(_) => format!(
            "已经回到续做之前，没有{use_it}。那份交付在{}，现场需核对：请到恢复区看，核对的结果和现在能做什么以那里写的为准。",
            at(found)
        ),
    };
    format!("{is}{}", left_behind(run, true).map(|left| format!("\n{left}")).unwrap_or_default())
}

/// What the user of a run that waits with work cut short can do, with `tries` left: said here and nowhere else, so that
/// nobody is sent to a button that is not there.
pub fn what_now(run: &Value, tries: Tries) -> String {
    let (local, passed) = (run["targetKind"] == LOCAL_FOLDER, run["phase"] == "REVIEWED");
    if prepares(run) {
        return "软件没有自动重做。先在恢复区点“准备依赖并仅重验”。".into();
    }
    if tries != Tries::NONE {
        let Tries { least, most } = tries;
        let fewer = if least < most { format!("；成员每次都异常退出的话，只能再做 {least} 次") } else { String::new() };
        return format!(
            "软件没有自动重做。想接着做完的话，可以在恢复区点“续做”：从现在这份改动往下做，会用到成员的额度或费用。最多还能续做 {most} 次{fewer}。"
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

#[cfg(test)]
#[path = "carry_on_place_tests.rs"]
mod place_tests;
