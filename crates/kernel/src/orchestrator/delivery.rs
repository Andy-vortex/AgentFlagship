//! Delivery receipts and the review evidence they rest on: `projectDelivery`, `hasReview`,
//! `returned` and `mayCheckTarget` of delivery.ts, `criteriaFor`, `independent`, `qualityReport`
//! and `validQuality` of quality.ts. Everything here reads a managed-run snapshot (the JSON kept in
//! `orchestration_run:<id>`) and never changes it.

use std::collections::HashMap;

use serde_json::{Value, json};

use super::graph::{self, GraphOptions};
use super::stopping::TASK_ENDED;

/// A full Git commit id (40 or 64 lower-case hex digits).
pub fn full_sha(sha: &str) -> bool {
    matches!(sha.len(), 40 | 64) && sha.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn full(v: &Value) -> Option<&str> {
    v.as_str().filter(|s| full_sha(s))
}

fn s<'a>(v: &'a Value, key: &str) -> &'a str {
    v[key].as_str().unwrap_or_default()
}

fn arr(v: &Value) -> &[Value] {
    v.as_array().map(Vec::as_slice).unwrap_or_default()
}

/// The approved checks of the run's workspace, as the run's policy recorded them.
pub fn approved_checks(run: &Value) -> Vec<String> {
    let key = run["workspaceKey"].as_str().unwrap_or_default();
    arr(&run["policy"]["approvedVerificationChecksByWorkspace"][key]).iter().filter_map(|c| c.as_str().map(str::to_string)).collect()
}

fn safe_checks(names: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for n in names {
        if ["test", "build", "typecheck"].contains(&n.as_str()) && !out.contains(n) {
            out.push(n.clone());
        }
    }
    out
}

fn strings(v: &Value) -> Vec<String> {
    arr(v).iter().filter_map(|x| x.as_str().map(str::to_string)).collect()
}

/// The attempts of one task, oldest first.
pub fn attempts_of<'a>(run: &'a Value, task: &str) -> Vec<&'a Value> {
    arr(&run["attempts"]).iter().filter(|a| a["taskId"] == task).collect()
}

/// `hasReview`.
pub fn has_review(run: &Value) -> bool {
    let checks = approved_checks(run);
    let review = &run["review"];
    let coverage = &run["coverage"];
    let coverage_ok = coverage.is_null()
        || (coverage["readable"] == true && coverage["inventoryComplete"] == true && coverage["sha"] == run["candidateSha"]);
    let review_checks = strings(&review["checks"]);
    coverage_ok
        && run["schemaVersion"] == 1
        && full(&run["originalSha"]).is_some()
        && full(&run["candidateSha"]).is_some()
        && run["candidateSha"] != run["originalSha"]
        && review["passed"] == true
        && review["sha"] == run["candidateSha"]
        && !checks.is_empty()
        && review["checks"].is_array()
        && safe_checks(&checks).len() == checks.len()
        && review_checks.len() == checks.len()
        && checks.iter().all(|c| review_checks.contains(c))
        && valid_quality(run, &checks)
        && arr(&review["reasons"]).iter().any(|r| r.as_str().is_some_and(|t| !t.trim().is_empty()))
}

/// `returned`: tasks whose latest attempt of their current thread delivered a commit.
pub fn returned(run: &Value) -> Vec<String> {
    if !run["tasks"].is_array() || !run["attempts"].is_array() {
        return Vec::new();
    }
    arr(&run["tasks"])
        .iter()
        .filter(|task| {
            let id = s(task, "id");
            attempts_of(run, id).last().is_some_and(|last| {
                last["threadId"] == run["taskThreads"][id]
                    && last["invalidated"] != true
                    && last["exitedAt"].as_i64().is_some_and(|t| t != 0)
                    && last["exitCode"] == 0
                    && last["receipt"] == "PASSED"
                    && full(&last["after"]).is_some()
            })
        })
        .map(|t| s(t, "id").to_string())
        .collect()
}

/// The tasks whose delivery may be half of it, as its member's account ran into its limit, with what
/// is told of each. A task done again counts by its last attempt.
fn cut_short(attempts: &[Value]) -> Vec<(&str, &str)> {
    let last = |a: &Value| attempts.iter().rfind(|b| b["taskId"] == a["taskId"]).is_some_and(|b| std::ptr::eq(a, b));
    let open = attempts.iter().filter(|a| a["invalidated"] != true && last(a));
    open.filter_map(|a| Some((a["taskId"].as_str()?, a["unfinished"].as_str()?))).collect()
}

/// What the user has to read before the result is used, when a delivery in it may be half of it.
pub fn unfinished(tasks: &[Value], attempts: &[Value]) -> Option<String> {
    let title = |id: &str| tasks.iter().find(|t| t["id"] == id).map_or(id, |t| s(t, "title")).to_string();
    let lines: Vec<String> = cut_short(attempts).iter().map(|(id, why)| format!("⚠️ “{}”：{why}", title(id))).collect();
    (!lines.is_empty()).then(|| lines.join("\n"))
}

/// `unfinished` of a stored run.
pub fn unfinished_of(run: &Value) -> Option<String> {
    unfinished(arr(&run["tasks"]), arr(&run["attempts"]))
}

/// The tasks of `unfinished` and those that rest on them, for the reviewer. In fixed words: what the CLI said stays here.
pub fn reviewer_notes(tasks: &[Value], attempts: &[Value]) -> Vec<Value> {
    let cut = "这个任务的成员因为账号的用量或付款问题，没有正常做完就停了，交付可能不完整。";
    let rests = "这个任务的前置任务可能没做完，它是在那份可能不完整的交付上做的。";
    let short: Vec<String> = cut_short(attempts).iter().map(|(id, _)| id.to_string()).collect();
    let after = affected_tasks(tasks, &short).into_iter().filter(|id| !short.contains(id));
    let notes = short.iter().map(|id| json!({"taskId": id, "note": cut}));
    notes.chain(after.map(|id| json!({"taskId": id, "note": rests}))).collect()
}

/// A result that would have been merged or written back by itself, but waits for the user's click because it
/// may be half of it.
pub fn held(run: &Value) -> bool {
    run["allowAutoPublish"] == true && !cut_short(arr(&run["attempts"])).is_empty()
}

/// `mayCheckTarget`.
pub fn may_check_target(run: &Value) -> bool {
    let candidate = s(run, "candidateSha");
    !candidate.is_empty()
        && (run["publishIntent"] == candidate
            || (run["phase"] == "REVIEWED"
                && (run["resumed"] == true || held(run))
                && run["publishIntent"].as_str().is_none_or(str::is_empty)))
}

/// `projectDelivery`.
pub fn project(run: &Value) -> Value {
    let total = arr(&run["tasks"]).len();
    let completed = returned(run).len();
    let done = total > 0 && completed == total;
    let passed = done && has_review(run);
    let phase = s(run, "phase");
    let interrupted_merge = phase == "INTERRUPTED" && run["interruptedPhase"] == "PUBLISHING";
    let merged = passed && phase == "PUBLISHED" && run["publishIntent"] == run["candidateSha"] && !run["candidateSha"].is_null();
    let cancelled = run["cancelled"] == true;
    // Nobody is asked about it and nothing merges it, so what becomes of the target later takes nothing from it either.
    let aside = done && super::recovery_state::passed_without_plan(run);
    let pending = !cancelled && passed && !aside && (phase == "REVIEWED" || interrupted_merge);
    let active = ["RUNNING", "PREPARING", "PUBLISHING", "REVIEWING"].contains(&phase);
    let reason = if cancelled || phase == "ENDED" {
        "CANCELLED".to_string()
    } else if active {
        (if phase == "REVIEWING" { "RETURNED" } else { "ACTIVE" }).to_string()
    } else if merged {
        "MERGED".into()
    } else if aside {
        "PASSED_NOT_MERGED".into()
    } else if pending {
        "AWAITING_MERGE".into()
    } else if phase == "INTERRUPTED" {
        "INTERRUPTED".into()
    } else if phase == "NO_CHANGES" && done && run["originalSha"] == run["candidateSha"] {
        "NO_CODE".into()
    } else if phase == "NEEDS_REWORK" {
        "REWORK".into()
    } else {
        run["blockReason"].as_str().unwrap_or("INSUFFICIENT_EVIDENCE").to_string()
    };
    let candidate = full(&run["candidateSha"]).map(str::to_string);
    let execution = if done {
        "returned"
    } else if active {
        "working"
    } else if total > 0 {
        "incomplete"
    } else {
        "unknown"
    };
    let review = if reason == "NO_CODE" {
        "none"
    } else if merged || pending || aside {
        "passed"
    } else if reason == "REWORK" {
        "rework"
    } else if active {
        "waiting"
    } else {
        "blocked"
    };
    let mut out = serde_json::Map::new();
    out.insert("sessionId".into(), run["sessionId"].clone());
    out.insert("runId".into(), run["runId"].clone());
    out.insert("revision".into(), json!(run["revision"].as_i64().unwrap_or(0)));
    out.insert("reason".into(), json!(reason));
    out.insert("completed".into(), json!(completed));
    out.insert("total".into(), json!(total));
    out.insert("execution".into(), json!(execution));
    out.insert("review".into(), json!(review));
    out.insert(
        "integration".into(),
        json!(if merged {
            "merged"
        } else if pending {
            "pending"
        } else {
            "none"
        }),
    );
    // Only which tasks: what the CLI said is not for a receipt, which may be kept offline.
    let short = cut_short(arr(&run["attempts"]));
    if !short.is_empty() {
        out.insert("unfinished".into(), json!(short.iter().map(|(id, _)| id).collect::<Vec<_>>()));
    }
    let same = |v: &Value| candidate.is_some() && v["sha"].as_str() == candidate.as_deref();
    if same(&run["preflight"]) {
        out.insert("preflight".into(), run["preflight"].clone());
    }
    if same(&run["coverage"]) {
        out.insert("coverage".into(), run["coverage"].clone());
    }
    if !run["impact"].is_null() {
        out.insert("impact".into(), run["impact"].clone());
    }
    let quality = &run["quality"];
    if same(quality) && !active && !cancelled && (quality["state"] != "passed" || merged || pending || aside) {
        out.insert("quality".into(), quality.clone());
    }
    // `usage`: the tally of the run's calls, when it has any.
    if let Some(calls) = run["calls"].as_array().filter(|c| !c.is_empty()) {
        out.insert("usage".into(), super::insights::tally(calls));
    }
    if let Some(c) = &candidate {
        // `baseline` comes first in the TypeScript object; keep both when known.
        if let Some(b) = full(&run["originalSha"]) {
            out.insert("baseline".into(), json!(b));
        }
        out.insert("candidate".into(), json!(c));
    } else if let Some(b) = full(&run["originalSha"]) {
        out.insert("baseline".into(), json!(b));
    }
    if let Some(branch) = run["candidateBranch"].as_str().filter(|b| {
        b.strip_prefix("agentoffice/run-")
            .is_some_and(|rest| !rest.is_empty() && rest.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'-'))
    }) {
        out.insert("branch".into(), json!(branch));
    }
    if let Some(target) = run["originalBranch"].as_str() {
        out.insert("target".into(), json!(target.strip_prefix("refs/heads/").unwrap_or(target)));
    }
    out.insert("authorized".into(), json!(safe_checks(&approved_checks(run))));
    let verified = if candidate.is_some() && run["review"]["sha"].as_str() == candidate.as_deref() {
        safe_checks(&strings(&run["review"]["checks"]))
    } else {
        Vec::new()
    };
    out.insert("verified".into(), json!(verified));
    // A merge was begun and may have left the project's folder half done: nobody may be told to commit there.
    if !merged && run[super::batch_review::MERGE_LEFT] == true {
        out.insert("mergeLeft".into(), json!(true));
    }
    out.insert(
        "canCheck".into(),
        json!(reason == "AWAITING_MERGE" && may_check_target(run) && !run["planId"].is_null() && run["allowAutoPublish"] == true),
    );
    out.insert("attention".into(), json!(!["ACTIVE", "RETURNED", "MERGED", "NO_CODE", "CANCELLED", TASK_ENDED].contains(&reason.as_str())));
    Value::Object(out)
}

/// What a receipt says of a run on a local folder: where the result goes, and what became of it.
fn local_part(run: &Value, receipt: &mut Value) {
    if run["targetKind"] != crate::local::work::LOCAL_FOLDER {
        return;
    }
    receipt["targetKind"] = run["targetKind"].clone();
    // The check compares Git branches; the user's folder has none.
    receipt["canCheck"] = json!(false);
    if run["writeBack"].is_object() {
        let mut record = crate::local::publish::shown(&run["writeBack"]);
        record["undoAvailable"] = json!(crate::local::publish::can_undo(run));
        receipt["writeBack"] = record;
    }
}

/// `liveDelivery`'s replacement receipt when the target branch moved away from the review.
pub fn target_changed(receipt: &Value) -> Value {
    let mut r = receipt.clone();
    r["reason"] = json!("TARGET_CHANGED");
    r["review"] = json!("blocked");
    r["integration"] = json!("none");
    r["canCheck"] = json!(false);
    if let Some(m) = r.as_object_mut() {
        m.remove("quality");
        m.remove("preflight");
    }
    r["verified"] = json!([]);
    r["attention"] = json!(true);
    r
}

/// The receipt while nobody can say what became of the target: the candidate is as good as it was, and may
/// be in the project or not.
fn target_unknown(mut receipt: Value) -> Value {
    receipt["reason"] = json!("TARGET_UNKNOWN");
    receipt["integration"] = json!("unknown");
    receipt
}

/// What a look at the target of a run that waits for its merge finds.
enum Target {
    /// On the baseline, or it has the candidate.
    Open,
    /// Not any more, and the files the user changed when that is why.
    Changed(Vec<String>),
    /// Git gave no answer.
    Unknown,
}

/// `liveDelivery`: an awaiting receipt counts only while the target still sits on the baseline
/// or has the candidate.
pub async fn live(run: &Value) -> Value {
    let mut receipt = project(run);
    local_part(run, &mut receipt);
    if receipt["reason"] != "AWAITING_MERGE" {
        return receipt;
    }
    match look(run).await {
        Target::Open => receipt,
        Target::Unknown => target_unknown(receipt),
        Target::Changed(files) => {
            let mut changed = target_changed(&receipt);
            if !files.is_empty() {
                changed["userChanged"] = json!(files);
            }
            changed
        }
    }
}

async fn look(run: &Value) -> Target {
    use super::git_run::{Answers, Base, GitError, holds, target_head};
    use crate::local::drift::{Unseen, user_changed};
    let changed = || Target::Changed(Vec::new());
    let base = Base {
        workspace: s(run, "workspace").to_string(),
        repository: s(run, "repository").to_string(),
        original_branch: s(run, "originalBranch").to_string(),
        original_sha: s(run, "originalSha").to_string(),
    };
    let candidate = s(run, "candidateSha");
    if [&base.workspace, &base.repository, &base.original_branch, &base.original_sha].iter().any(|v| v.is_empty()) || candidate.is_empty() {
        return changed();
    }
    // A folder that is gone is seen on the disk; one the disk does not tell about is not.
    match std::fs::metadata(&base.workspace) {
        Ok(folder) if folder.is_dir() => {}
        Ok(_) => return changed(),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return changed(),
        Err(_) => return Target::Unknown,
    }
    let head = match target_head(&base).await {
        Ok(head) => head,
        Err(GitError::NoAnswer(_)) => return Target::Unknown,
        // A detached or replaced target is not a verified target.
        Err(GitError::Failed(_) | GitError::NoStart(_) | GitError::Unclean { .. } | GitError::DeliveryChanged(_)) => return changed(),
        Err(GitError::OutOfScope { .. }) => return changed(),
    };
    if head != base.original_sha {
        // The answer of `verify_landing`, for the commit the target is at.
        match holds(&Answers::never_reused(), std::path::Path::new(&base.workspace), &base.original_sha, candidate, &head).await {
            Ok(true) => {}
            Ok(false) => return changed(),
            Err(_) => return Target::Unknown,
        }
    }
    // A local folder run counts only while the user left its files alone; for a Git run the
    // answer is an empty list, without looking at anything.
    match user_changed(run).await {
        Ok(files) if files.is_empty() => Target::Open,
        Ok(files) => Target::Changed(files),
        Err(Unseen::Gone) => changed(),
        Err(Unseen::NoAnswer(why)) => {
            crate::logging::warn("REVIEW", "没能核对项目文件夹", json!({ "run": run["runId"], "error": why }));
            Target::Unknown
        }
    }
}

/// `liveDeliveries`: at most four Git readers at a time.
pub async fn live_all(runs: &[Value]) -> Vec<Value> {
    let mut out = Vec::with_capacity(runs.len());
    for chunk in runs.chunks(4) {
        out.extend(futures_join(chunk).await);
    }
    out
}

async fn futures_join(chunk: &[Value]) -> Vec<Value> {
    let mut set = tokio::task::JoinSet::new();
    for (i, run) in chunk.iter().cloned().enumerate() {
        set.spawn(async move { (i, live(&run).await) });
    }
    let mut out: Vec<(usize, Value)> = Vec::with_capacity(chunk.len());
    while let Some(Ok(item)) = set.join_next().await {
        out.push(item);
    }
    out.sort_by_key(|(i, _)| *i);
    out.into_iter().map(|(_, v)| v).collect()
}

// ---------------------------------------------------------------------------------------------
// quality.ts

/// `criteriaFor`: `(id, description, owner task)`.
pub fn criteria_for(tasks: &[Value]) -> Vec<(String, String, String)> {
    let mut out = Vec::new();
    for task in tasks {
        let id = s(task, "id");
        let list: Vec<String> = strings(&task["acceptanceCriteria"]);
        let list = if list.is_empty() { vec![s(task, "title").to_string()] } else { list };
        for (i, d) in list.into_iter().enumerate() {
            out.push((format!("{id}:{}", i + 1), d, id.to_string()));
        }
    }
    out
}

/// Marks an attempt of a "go on" that came to nothing (`carry_on`): it counts as a try, and is no part of the candidate.
pub const ASIDE: &str = "aside";

/// The attempts that the candidate is made of.
fn of_candidate(attempts: &[Value]) -> impl Iterator<Item = &Value> {
    attempts.iter().filter(|a| a[ASIDE] != true)
}

/// `independent`: every recorded attempt was made by someone other than the reviewer.
pub fn independent(reviewer: &str, attempts: &[Value]) -> bool {
    !reviewer.is_empty()
        && !attempts.is_empty()
        && of_candidate(attempts).all(|a| a["agentId"].as_str().is_some_and(|id| !id.is_empty() && id != reviewer))
}

/// `affectedTasks`: the targets and everything that depends on them.
pub fn affected_tasks(tasks: &[Value], targets: &[String]) -> Vec<String> {
    let mut affected: Vec<String> = targets.to_vec();
    let mut i = 0;
    while i < affected.len() {
        let id = affected[i].clone();
        for t in tasks {
            if arr(&t["dependsOn"]).iter().any(|d| d == id.as_str()) && !affected.contains(&s(t, "id").to_string()) {
                affected.push(s(t, "id").to_string());
            }
        }
        i += 1;
    }
    affected
}

fn evidence_for(tasks: &[Value], attempts: &[Value]) -> Value {
    let mut last: HashMap<String, &Value> = HashMap::new();
    for a in of_candidate(attempts) {
        last.insert(s(a, "taskId").to_string(), a);
    }
    let rows: Vec<Value> = tasks
        .iter()
        .map(|task| {
            let id = s(task, "id");
            let history: Vec<&Value> = of_candidate(attempts).filter(|a| a["taskId"] == id).collect();
            let delivery = last.get(id);
            let affected = affected_tasks(tasks, &[id.to_string()]);
            let downstream: Vec<String> =
                tasks.iter().map(|t| s(t, "id").to_string()).filter(|t| t != id && affected.contains(t)).collect();
            let mut thread_ids = Vec::new();
            for t in std::iter::once(id.to_string()).chain(downstream.iter().cloned()) {
                if let Some(a) = last.get(&t)
                    && let Some(th) = a["threadId"].as_str()
                {
                    thread_ids.push(th.to_string());
                }
            }
            json!({
                "id": id,
                "member": delivery.map(|d| s(d, "agentId")).unwrap_or_default(),
                "commit": delivery.map(|d| s(d, "after")).unwrap_or_default(),
                "files": delivery.map(|d| d["files"].clone()).filter(|f| f.is_array()).unwrap_or(json!([])),
                "fileCount": delivery.map(|d| d["fileCount"].clone()).filter(|f| !f.is_null()).unwrap_or(Value::Null),
                "attempts": history.len(),
                "downstream": downstream,
                "threads": thread_ids,
                "directRework": history.iter().any(|a| a["rework"] == "direct"),
                "repeatedForDependency": history.iter().any(|a| a["rework"] == "downstream"),
            })
        })
        .collect();
    json!(rows)
}

/// A reviewed reason: `(message, evidenceIds, taskIds, criterionIds)`.
#[derive(Debug, Clone, PartialEq)]
pub struct Reason {
    pub message: String,
    pub evidence: Vec<String>,
    pub tasks: Vec<String>,
    pub criteria: Vec<String>,
}

/// `RunReviewResult`.
#[derive(Debug, Clone)]
pub struct Verdict {
    pub verdict: &'static str,
    pub reasons: Vec<Reason>,
    pub partial: Option<Vec<Reason>>,
}

/// `qualityReport`.
pub fn quality_report(
    tasks: &[Value],
    attempts: &[Value],
    reviewer: &str,
    sha: &str,
    required: &[String],
    round: i64,
    result: Option<&Verdict>,
) -> Value {
    let state = if !independent(reviewer, attempts) {
        "conflict"
    } else {
        match result.map(|r| r.verdict) {
            None => "unchecked",
            Some("PASS") => "passed",
            Some("NEEDS_REWORK") => "rework",
            Some(_) => "incomplete",
        }
    };
    let empty = Vec::new();
    let reasons = result.map(|r| r.partial.as_ref().unwrap_or(&r.reasons)).unwrap_or(&empty);
    let rows: Vec<Value> = criteria_for(tasks)
        .into_iter()
        .map(|(id, description, owner)| {
            let hits: Vec<&Reason> = reasons.iter().filter(|r| r.criteria.contains(&id) && r.tasks.contains(&owner)).collect();
            let has = |r: &&Reason, e: &str| r.evidence.iter().any(|x| x == e);
            let complete = hits.iter().find(|r| has(r, "diff") && required.iter().all(|c| has(r, &format!("check:{c}")))).copied();
            let hit = complete.or_else(|| hits.iter().find(|r| has(r, "diff")).copied()).or_else(|| hits.first().copied());
            let diff = hit.is_some_and(|h| h.evidence.iter().any(|e| e == "diff"));
            let checks: Vec<&String> =
                required.iter().filter(|c| hit.is_some_and(|h| h.evidence.contains(&format!("check:{c}")))).collect();
            let status = if state == "rework" && diff {
                "rework"
            } else if complete.is_none() {
                "missing"
            } else if state == "passed" {
                "passed"
            } else {
                "cited"
            };
            json!({"id": id, "owner": owner, "label": description, "diff": diff, "checks": checks, "status": status})
        })
        .collect();
    json!({"sha": sha, "reviewer": reviewer, "round": round, "state": state, "rows": rows, "tasks": evidence_for(tasks, attempts)})
}

/// `validQuality`.
pub fn valid_quality(run: &Value, required: &[String]) -> bool {
    let q = &run["quality"];
    if run["qualityRequired"] != true && q.is_null() {
        return true;
    }
    let attempts = arr(&run["attempts"]);
    let tasks = arr(&run["tasks"]);
    let preflight = &run["preflight"];
    let results = arr(&preflight["results"]);
    let reviewer = s(q, "reviewer");
    if q.is_null()
        || q["state"] != "passed"
        || q["sha"] != run["candidateSha"]
        || q["reviewer"] != run["supervisorId"]
        || attempts.is_empty()
        || tasks.is_empty()
        || !independent(reviewer, attempts)
        || q["round"].as_i64().is_none_or(|r| r < 1)
        || !q["rows"].is_array()
        || !q["tasks"].is_array()
        || preflight["sha"] != q["sha"]
        || !preflight["results"].is_array()
        || results.len() != required.len()
        || !required.iter().all(|c| results.iter().any(|r| r["name"] == c.as_str() && r["exitCode"] == 0 && r["status"] == "passed"))
    {
        return false;
    }
    let mut sorted: Vec<Value> = tasks.to_vec();
    sorted.sort_by(|a, b| {
        let o = |v: &Value| v["estimatedOrder"].as_f64().unwrap_or(0.0);
        o(a).partial_cmp(&o(b)).unwrap_or(std::cmp::Ordering::Equal)
    });
    let Ok(dispatched) = graph::validate(&sorted, GraphOptions { strict: false, full_plan: false }) else { return false };
    let stale = dispatched.iter().any(|t| {
        let id = s(t, "id");
        let Some(last) = attempts_of(run, id).last().copied() else { return true };
        last["after"].as_str().is_none_or(str::is_empty)
            || last["exitedAt"].as_i64().is_none_or(|x| x == 0)
            || last["invalidated"] == true
            || last["exitCode"] != 0
            || last["receipt"] != "PASSED"
            || last["threadId"] != run["taskThreads"][id]
            || arr(&t["dependsOn"]).iter().any(|dep| {
                let dep = dep.as_str().unwrap_or_default();
                match attempts_of(run, dep).last() {
                    Some(src) if src["after"].as_str().is_some_and(|a| !a.is_empty()) => last["dependencies"][dep] != src["after"],
                    _ => true,
                }
            })
    });
    if stale {
        return false;
    }
    let criteria = criteria_for(tasks);
    if arr(&q["rows"]).len() != criteria.len() || q["tasks"] != evidence_for(&dispatched, attempts) {
        return false;
    }
    criteria.iter().all(|(id, description, owner)| {
        arr(&q["rows"]).iter().find(|r| r["id"] == id.as_str()).is_some_and(|row| {
            row["owner"] == owner.as_str()
                && row["label"] == description.as_str()
                && row["diff"] == true
                && row["status"] == "passed"
                && row["checks"] == json!(required)
        })
    })
}

/// `projectInsights` (see `insights.rs`).
pub fn insights(workspace: &str, sessions: &[Value], runs: &[Value]) -> Value {
    super::insights::project_insights(workspace, sessions, runs)
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const B: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

    fn run(phase: &str) -> Value {
        json!({
            "runId": "run_p", "sessionId": "s", "phase": phase, "revision": 3, "schemaVersion": 1,
            "workspaceKey": "/w", "supervisorId": "claude", "originalSha": A, "candidateSha": B,
            "policy": {"approvedVerificationChecksByWorkspace": {"/w": ["test"]}},
            "tasks": [{"id": "core", "title": "t", "executionSpec": "do it", "acceptanceCriteria": ["c1"]}],
            "taskThreads": {"core": "thr_1"},
            "attempts": [{"id": "x", "taskId": "core", "threadId": "thr_1", "agentId": "codex", "exitedAt": 5, "exitCode": 0, "receipt": "PASSED", "after": B, "before": A, "input": A, "dependencies": {}}],
        })
    }

    #[test]
    fn active_and_cancelled_receipts() {
        let r = project(&run("RUNNING"));
        assert_eq!(
            (r["reason"].as_str(), r["execution"].as_str(), r["integration"].as_str()),
            (Some("ACTIVE"), Some("returned"), Some("none"))
        );
        let mut c = run("BLOCKED");
        c["cancelled"] = json!(true);
        assert_eq!(project(&c)["reason"], "CANCELLED");
        let mut b = run("BLOCKED");
        b["blockReason"] = json!("CHECK_PERMISSION");
        let r = project(&b);
        assert_eq!(
            (r["reason"].as_str(), r["review"].as_str(), r["attention"].as_bool()),
            (Some("CHECK_PERMISSION"), Some("blocked"), Some(true))
        );
    }

    #[test]
    fn a_reviewed_and_published_run_is_merged_only_with_full_quality() {
        let mut r = run("PUBLISHED");
        r["publishIntent"] = json!(B);
        r["review"] = json!({"sha": B, "checks": ["test"], "passed": true, "reasons": ["ok"]});
        r["preflight"] = json!({"sha": B, "results": [{"name": "test", "exitCode": 0, "status": "passed"}]});
        r["qualityRequired"] = json!(true);
        let verdict = Verdict {
            verdict: "PASS",
            reasons: vec![Reason {
                message: "m".into(),
                evidence: vec!["diff".into(), "check:test".into()],
                tasks: vec!["core".into()],
                criteria: vec!["core:1".into()],
            }],
            partial: None,
        };
        r["quality"] = quality_report(
            &r["tasks"].as_array().unwrap().clone(),
            &r["attempts"].as_array().unwrap().clone(),
            "claude",
            B,
            &["test".into()],
            1,
            Some(&verdict),
        );
        assert!(has_review(&r));
        let receipt = project(&r);
        assert_eq!((receipt["reason"].as_str(), receipt["integration"].as_str()), (Some("MERGED"), Some("merged")));
        assert_eq!(receipt["verified"], json!(["test"]));
        // The reviewer took part in the work: no independent review.
        r["attempts"][0]["agentId"] = json!("claude");
        assert!(!has_review(&r));
    }

    #[test]
    fn criteria_and_affected_tasks() {
        let tasks =
            vec![json!({"id": "a", "title": "A"}), json!({"id": "b", "title": "B", "acceptanceCriteria": ["x", "y"], "dependsOn": ["a"]})];
        assert_eq!(criteria_for(&tasks).iter().map(|c| c.0.as_str()).collect::<Vec<_>>(), ["a:1", "b:1", "b:2"]);
        assert_eq!(affected_tasks(&tasks, &["a".into()]), ["a", "b"]);
    }

    fn reviewed_two_criteria_run() -> Value {
        let mut r = run("PUBLISHED");
        r["publishIntent"] = json!(B);
        r["tasks"] = json!([{
            "id": "api", "title": "api", "executionSpec": "do it",
            "acceptanceCriteria": ["只有一个名额", "重复请求不会扣减名额"]
        }]);
        r["taskThreads"] = json!({"api": "thr_1"});
        r["attempts"] = json!([{
            "id": "x", "taskId": "api", "threadId": "thr_1", "agentId": "codex",
            "exitedAt": 5, "exitCode": 0, "receipt": "PASSED", "after": B, "before": A,
            "input": A, "dependencies": {}, "files": ["api.txt"]
        }]);
        r["review"] = json!({"sha": B, "checks": ["test"], "passed": true, "reasons": ["ok"]});
        r["preflight"] = json!({"sha": B, "results": [{"name": "test", "exitCode": 0, "status": "passed"}]});
        r["qualityRequired"] = json!(true);
        let verdict = Verdict {
            verdict: "PASS",
            reasons: vec![
                Reason {
                    message: "m1".into(),
                    evidence: vec!["diff".into(), "check:test".into()],
                    tasks: vec!["api".into()],
                    criteria: vec!["api:1".into()],
                },
                Reason {
                    message: "m2".into(),
                    evidence: vec!["diff".into(), "check:test".into()],
                    tasks: vec!["api".into()],
                    criteria: vec!["api:2".into()],
                },
            ],
            partial: None,
        };
        r["quality"] = quality_report(
            r["tasks"].as_array().unwrap(),
            r["attempts"].as_array().unwrap(),
            "claude",
            B,
            &["test".into()],
            1,
            Some(&verdict),
        );
        r
    }

    #[test]
    fn has_review_rejects_all_eight_tampering_faults() {
        let base = reviewed_two_criteria_run();
        assert!(has_review(&base));
        let ok = project(&base);
        assert_eq!(ok["reason"], "MERGED");
        assert_eq!(ok["quality"]["state"], "passed");
        assert_eq!(ok["quality"]["tasks"][0]["files"], json!(["api.txt"]));

        for fault in ["sha", "member", "claim", "checks", "missing", "label", "duplicate", "evidence"] {
            let mut bad = base.clone();
            match fault {
                "sha" => bad["quality"]["sha"] = json!(A),
                "member" => bad["attempts"][0]["agentId"] = bad["supervisorId"].clone(),
                "claim" => bad["quality"]["reviewer"] = json!("not-the-supervisor"),
                "checks" => bad["preflight"]["results"][0]["exitCode"] = json!(1),
                "missing" => {
                    bad.as_object_mut().unwrap().remove("quality");
                }
                "label" => bad["tasks"][0]["acceptanceCriteria"][0] = json!("替换的标准"),
                "duplicate" => bad["quality"]["rows"][1] = bad["quality"]["rows"][0].clone(),
                "evidence" => bad["quality"]["rows"][0]["checks"] = json!([]),
                _ => unreachable!(),
            }
            assert!(!has_review(&bad), "fault {fault} must invalidate has_review");
            let receipt = project(&bad);
            assert_ne!(receipt["reason"], "MERGED", "fault {fault} must not project as MERGED");
            assert_ne!(receipt["quality"]["state"], "passed", "fault {fault} must not project quality.state=passed");
        }
    }

    #[test]
    fn quality_report_forbids_borrowing_evidence_across_criteria_and_self_review() {
        let tasks = vec![json!({
            "id": "api", "title": "api", "executionSpec": "do it",
            "acceptanceCriteria": ["只有一个名额", "重复请求不会扣减名额"]
        })];
        let attempts = vec![json!({
            "id": "x", "taskId": "api", "threadId": "thr_1", "agentId": "codex",
            "exitedAt": 5, "exitCode": 0, "receipt": "PASSED", "after": B, "files": ["api.txt"]
        })];
        let required = vec!["test".to_string()];

        // Partial: only api:1 cited with diff + check:test, api:2 missing.
        let partial = Verdict {
            verdict: "BLOCKED",
            reasons: vec![Reason { message: "gap".into(), evidence: vec![], tasks: vec![], criteria: vec![] }],
            partial: Some(vec![Reason {
                message: "ok".into(),
                evidence: vec!["diff".into(), "check:test".into()],
                tasks: vec!["api".into()],
                criteria: vec!["api:1".into()],
            }]),
        };
        let q_partial = quality_report(&tasks, &attempts, "claude", B, &required, 1, Some(&partial));
        assert_eq!(q_partial["state"], "incomplete");
        assert_eq!(
            q_partial["rows"].as_array().unwrap().iter().map(|r| r["status"].as_str().unwrap()).collect::<Vec<_>>(),
            ["cited", "missing"]
        );
        assert_eq!(q_partial["rows"][1]["checks"], json!([]));

        // Split: api:1 has only diff, api:2 has diff + check:test -> api:1 cannot borrow check:test.
        let split = Verdict {
            verdict: "BLOCKED",
            reasons: vec![Reason { message: "gap".into(), evidence: vec![], tasks: vec![], criteria: vec![] }],
            partial: Some(vec![
                Reason { message: "d".into(), evidence: vec!["diff".into()], tasks: vec!["api".into()], criteria: vec!["api:1".into()] },
                Reason {
                    message: "c".into(),
                    evidence: vec!["diff".into(), "check:test".into()],
                    tasks: vec!["api".into()],
                    criteria: vec!["api:2".into()],
                },
            ]),
        };
        let q_split = quality_report(&tasks, &attempts, "claude", B, &required, 1, Some(&split));
        assert_eq!(q_split["state"], "incomplete");
        assert_eq!(
            q_split["rows"].as_array().unwrap().iter().map(|r| r["status"].as_str().unwrap()).collect::<Vec<_>>(),
            ["missing", "cited"]
        );
        assert_eq!(q_split["rows"][0]["checks"], json!([]));

        // Unchecked (no verdict): all rows missing, never fabricated as passed.
        let q_unchecked = quality_report(&tasks, &attempts, "claude", B, &required, 1, None);
        assert_eq!(q_unchecked["state"], "unchecked");
        assert_eq!(
            q_unchecked["rows"].as_array().unwrap().iter().map(|r| r["status"].as_str().unwrap()).collect::<Vec<_>>(),
            ["missing", "missing"]
        );

        // Self-review conflict: supervisor participated in an attempt.
        let mut self_attempts = attempts.clone();
        self_attempts[0]["agentId"] = json!("claude");
        let q_conflict = quality_report(&tasks, &self_attempts, "claude", B, &required, 1, None);
        assert_eq!(q_conflict["state"], "conflict");
    }

    #[test]
    fn estimated_order_does_not_break_review_and_invalidated_supervisor_attempt_breaks_independence() {
        let mut r = run("PUBLISHED");
        r["publishIntent"] = json!(B);
        r["tasks"] = json!([
            {"id": "api", "title": "api", "executionSpec": "do", "writeScope": ["api.txt"], "acceptanceCriteria": ["c1"], "estimatedOrder": 1},
            {"id": "docs", "title": "docs", "executionSpec": "do", "writeScope": ["docs.txt"], "acceptanceCriteria": ["c2"], "estimatedOrder": 2}
        ]);
        r["taskThreads"] = json!({"api": "t1", "docs": "t2"});
        r["attempts"] = json!([
            {"id": "old", "taskId": "api", "threadId": "t0", "agentId": "codex", "exitedAt": 2, "exitCode": 0, "receipt": "PASSED", "after": A, "invalidated": true, "dependencies": {}},
            {"id": "a1", "taskId": "api", "threadId": "t1", "agentId": "codex", "exitedAt": 5, "exitCode": 0, "receipt": "PASSED", "after": B, "dependencies": {}},
            {"id": "a2", "taskId": "docs", "threadId": "t2", "agentId": "gemini", "exitedAt": 6, "exitCode": 0, "receipt": "PASSED", "after": B, "dependencies": {}}
        ]);
        r["review"] = json!({"sha": B, "checks": ["test"], "passed": true, "reasons": ["ok"]});
        r["preflight"] = json!({"sha": B, "results": [{"name": "test", "exitCode": 0, "status": "passed"}]});
        r["qualityRequired"] = json!(true);
        let verdict = Verdict {
            verdict: "PASS",
            reasons: vec![
                Reason {
                    message: "m1".into(),
                    evidence: vec!["diff".into(), "check:test".into()],
                    tasks: vec!["api".into()],
                    criteria: vec!["api:1".into()],
                },
                Reason {
                    message: "m2".into(),
                    evidence: vec!["diff".into(), "check:test".into()],
                    tasks: vec!["docs".into()],
                    criteria: vec!["docs:1".into()],
                },
            ],
            partial: None,
        };
        r["quality"] = quality_report(
            r["tasks"].as_array().unwrap(),
            r["attempts"].as_array().unwrap(),
            "claude",
            B,
            &["test".into()],
            2,
            Some(&verdict),
        );
        // Reversing task order when estimatedOrder is set still validates against the sorted graph.
        r["tasks"].as_array_mut().unwrap().reverse();
        assert!(has_review(&r));
        // Even an invalidated attempt performed by the supervisor invalidates independence.
        r["attempts"][0]["agentId"] = r["supervisorId"].clone();
        assert!(!has_review(&r));
    }

    // TS: quality-gate.test.ts — 无 diff 的返工意见不触发付费重派
    #[test]
    fn blocked_verdict_without_diff_marks_quality_rows_missing_and_not_passed() {
        let tasks = vec![json!({"id": "core", "title": "t", "acceptanceCriteria": ["c1", "c2"]})];
        let attempts = vec![json!({"id": "a1", "taskId": "core", "threadId": "t1", "agentId": "codex", "after": B})];
        let verdict = Verdict {
            verdict: "BLOCKED",
            reasons: vec![Reason {
                message: "缺少 diff 证据".into(),
                evidence: vec!["check:test".into()],
                tasks: vec!["core".into()],
                criteria: vec!["core:1".into()],
            }],
            partial: None,
        };
        let q = quality_report(&tasks, &attempts, "claude", B, &["test".into()], 1, Some(&verdict));
        assert_ne!(q["state"], "passed");
        let rows = q["rows"].as_array().unwrap();
        assert_eq!(rows.len(), 2);
        assert!(rows.iter().all(|row| row["status"] == "missing"), "{rows:?}");
    }

    // TS: managed-run.test.ts — 交接单 · 两阶段 assertion
    #[test]
    fn needs_rework_run_projects_rework_receipt_reason() {
        let r = run("NEEDS_REWORK");
        let receipt = project(&r);
        assert_eq!(receipt["reason"], "REWORK");
        assert_eq!(receipt["review"], "rework");
    }
}
