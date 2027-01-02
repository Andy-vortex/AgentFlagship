//! Project insights of finished runs (`projectInsights` and `inspectRun` of project-insights.ts)
//! and the call tally of a run's evidence (`tally` of shared/accounting.ts), which receipts,
//! project cards and member profiles all read.
//!
//! Everything here reads managed-run snapshots and never changes them. Only the current snapshot
//! of each run counts: retries and resumes never add deliveries.

use std::collections::HashSet;

use serde_json::{Map, Value, json};

use super::delivery;
use super::managed::supports_workspace_role;
use super::routing::js_number;

fn arr(v: &Value) -> &[Value] {
    v.as_array().map(Vec::as_slice).unwrap_or_default()
}

/// JavaScript truthiness of a JSON value (`undefined` is a missing key, read as `null`).
fn truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_some_and(|f| f != 0.0 && !f.is_nan()),
        Value::String(s) => !s.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}

/// `===` between two primitives read from JSON. Objects and arrays are never identical to a
/// separately parsed value.
fn same(a: &Value, b: &Value) -> bool {
    !a.is_object() && !a.is_array() && a == b
}

/// `Number.isSafeInteger`.
fn safe_integer(v: &Value) -> Option<i64> {
    const MAX: f64 = 9_007_199_254_740_991.0;
    let f = v.as_f64()?;
    (f.is_finite() && f.fract() == 0.0 && f.abs() <= MAX).then_some(f as i64)
}

/// A non-blank string (`typeof x === 'string' && x.trim()`).
fn named(v: &Value) -> Option<&str> {
    v.as_str().filter(|s| !s.trim().is_empty())
}

// ---------------------------------------------------------------------------------------------
// shared/accounting.ts

/// `tally`: one slot per call id (the last update wins, at the place of the first), totals of
/// the reported tokens, and an amount for API calls whose usage the API reported and whose rate
/// was recorded. A call without `input` or `output` counts as missing.
pub fn tally(entries: &[Value]) -> Value {
    let mut unique: Vec<&Value> = Vec::new();
    for e in entries {
        match unique.iter().position(|c| c["id"] == e["id"]) {
            Some(i) => unique[i] = e,
            None => unique.push(e),
        }
    }
    let (mut input, mut output) = (0.0, 0.0);
    let (mut unpriced, mut missing, mut estimated) = (0_i64, 0_i64, 0_i64);
    let mut amounts = Map::new();
    let rows: Vec<Value> = unique
        .iter()
        .map(|e| {
            // A stored `null` is how a missing count survives a round trip through JSON.
            let i = e.get("input").filter(|v| !v.is_null());
            let o = e.get("output").filter(|v| !v.is_null());
            input += i.and_then(Value::as_f64).unwrap_or(0.0);
            output += o.and_then(Value::as_f64).unwrap_or(0.0);
            if i.is_none() || o.is_none() {
                missing += 1;
            }
            if e["source"] == "estimated" || e["source"] == "mixed" {
                estimated += 1;
            }
            let rate = &e["rate"];
            let amount = match (i, o) {
                (Some(i), Some(o)) if truthy(rate) && e["channel"] == "api" && e["source"] == "api" => {
                    let num = |v: &Value| v.as_f64().unwrap_or(f64::NAN);
                    let amount = (num(&rate["inputPerMillion"]) * num(i) + num(&rate["outputPerMillion"]) * num(o)) / 1e6;
                    let currency = rate["currency"].as_str().unwrap_or("undefined").to_string();
                    let sum = amounts.get(&currency).and_then(Value::as_f64).unwrap_or(0.0) + amount;
                    amounts.insert(currency, js_number(sum));
                    js_number(amount)
                }
                _ => {
                    unpriced += 1;
                    Value::Null
                }
            };
            let mut row = e.as_object().cloned().unwrap_or_default();
            row.insert("amount".into(), amount);
            Value::Object(row)
        })
        .collect();
    json!({
        "rows": rows,
        "input": js_number(input),
        "output": js_number(output),
        "amounts": amounts,
        "unpriced": unpriced,
        "missing": missing,
        "estimated": estimated,
    })
}

// ---------------------------------------------------------------------------------------------
// project-insights.ts

/// One finished run as the insights count it.
#[derive(Debug, Clone)]
struct Observation {
    team: bool,
    roles: Vec<&'static str>,
    outcome: &'static str,
    retried: bool,
    span: Option<f64>,
    end: Option<f64>,
}

/// One task of an observed run, as its member's profile counts it.
struct Member {
    member: String,
    role: &'static str,
    retried: bool,
    returned: bool,
    span: Option<f64>,
    quality: Option<Value>,
    /// The task's worker rows of the run's call tally, each with its amount.
    costs: Vec<Value>,
}

/// Why a settled run is left out of the observations.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Excluded {
    Unfinished,
    Incomplete,
    Handoff,
}

fn median(mut values: Vec<f64>) -> Option<f64> {
    if values.is_empty() {
        return None;
    }
    values.sort_by(f64::total_cmp);
    let mid = values.len() / 2;
    Some(if values.len() % 2 == 1 { values[mid] } else { (values[mid - 1] + values[mid]) / 2.0 })
}

fn opt_number(v: Option<f64>) -> Value {
    v.map_or(Value::Null, js_number)
}

/// `cohort`.
fn cohort(rows: &[&Observation]) -> Value {
    let durations: Vec<f64> = rows.iter().filter_map(|r| r.span).collect();
    let timed = durations.len();
    json!({
        "runs": rows.len(),
        "passed": rows.iter().filter(|r| r.outcome == "passed" || r.outcome == "merged").count(),
        "merged": rows.iter().filter(|r| r.outcome == "merged").count(),
        "retried": rows.iter().filter(|r| r.retried).count(),
        "medianMs": opt_number(median(durations)),
        "timed": timed,
    })
}

/// `compare`: the single-member and the team cohorts of a list of observations.
fn compare(list: &[&Observation]) -> (Value, Value) {
    let single: Vec<&Observation> = list.iter().copied().filter(|r| !r.team).collect();
    let team: Vec<&Observation> = list.iter().copied().filter(|r| r.team).collect();
    (cohort(&single), cohort(&team))
}

/// `roleOf`.
fn role_of(role: &Value) -> &'static str {
    match role.as_str() {
        Some("design") => "design",
        Some("implement") => "implement",
        Some("verify") => "verify",
        Some("docs") => "docs",
        _ => "other",
    }
}

/// `windowOf`: the wall-clock execution window of some attempts (not the sum of overlapping
/// workers, nor a billing measure), as `(span, end)`.
fn window_of(attempts: &[&Value]) -> (Option<f64>, Option<f64>) {
    let (mut start, mut end) = (f64::INFINITY, 0.0_f64);
    for a in attempts {
        let (Some(s), Some(e)) = (safe_integer(&a["startedAt"]), safe_integer(&a["exitedAt"])) else { return (None, None) };
        if s <= 0 || e < s {
            return (None, None);
        }
        start = start.min(s as f64);
        end = end.max(e as f64);
    }
    (Some(end - start), Some(end))
}

/// `inspectRun`.
fn inspect_run(run: &Value) -> Result<(Vec<Member>, Observation), Excluded> {
    let phase = run["phase"].as_str().unwrap_or_default();
    if truthy(&run["cancelled"])
        || super::stopping::has_ended_task(run)
        || !truthy(&run["settled"])
        || !["PUBLISHED", "REVIEWED", "BLOCKED", "NEEDS_REWORK"].contains(&phase)
    {
        return Err(Excluded::Unfinished);
    }
    let (Some(tasks), Some(attempts)) = (run["tasks"].as_array(), run["attempts"].as_array()) else { return Err(Excluded::Incomplete) };
    let ids: Vec<&str> = tasks.iter().filter_map(|t| named(&t["id"])).collect();
    if run["schemaVersion"] != 1 || tasks.is_empty() || ids.len() != tasks.len() || ids.iter().collect::<HashSet<_>>().len() != ids.len() {
        return Err(Excluded::Incomplete);
    }
    let task_id = |t: &Value| t["id"].as_str().unwrap_or_default().to_string();
    let mut by_task: Vec<(String, Vec<&Value>)> = tasks.iter().map(|t| (task_id(t), Vec::new())).collect();
    let mut seen: HashSet<&str> = HashSet::new();
    let mut workers: HashSet<&str> = HashSet::new();
    for a in attempts {
        let slot = a["taskId"].as_str().and_then(|t| by_task.iter().position(|(id, _)| id == t));
        let id = named(&a["id"]);
        let agent = named(&a["agentId"]);
        let exit_code = a["exitCode"].as_f64().is_some_and(|c| c.is_finite() && c.fract() == 0.0);
        let (Some(id), Some(slot), Some(agent)) = (id, slot, agent) else { return Err(Excluded::Incomplete) };
        if seen.contains(id) || !truthy(&a["threadId"]) || !truthy(&a["exitedAt"]) || !exit_code {
            return Err(Excluded::Incomplete);
        }
        seen.insert(id);
        workers.insert(agent);
        by_task[slot].1.push(a);
    }
    for (id, list) in &by_task {
        let Some(last) = list.last() else { return Err(Excluded::Incomplete) };
        if !same(&last["threadId"], &run["taskThreads"][id.as_str()]) {
            return Err(Excluded::Incomplete);
        }
        if list.iter().any(|a| a["agentId"] != list[0]["agentId"]) {
            return Err(Excluded::Handoff);
        }
    }
    // Given to a member without a plan: such runs have never counted here, whatever they came to.
    if !truthy(&run["planId"]) && run["allowAutoPublish"] == false {
        return Err(Excluded::Incomplete);
    }
    let receipt = delivery::project(run);
    if (phase == "PUBLISHED" && receipt["reason"] != "MERGED") || (phase == "REVIEWED" && receipt["reason"] != "AWAITING_MERGE") {
        return Err(Excluded::Incomplete);
    }
    let valid: HashSet<String> = delivery::returned(run).into_iter().collect();
    let rows = arr(&receipt["usage"]["rows"]);
    let members: Vec<Member> = tasks
        .iter()
        .zip(&by_task)
        .map(|(t, (id, list))| {
            let agent = list[0]["agentId"].as_str().unwrap_or_default();
            Member {
                member: if supports_workspace_role(agent) { agent.to_string() } else { "other".to_string() },
                role: role_of(&t["role"]),
                retried: list.len() > 1,
                returned: valid.contains(id),
                span: window_of(list).0,
                quality: arr(&receipt["quality"]["tasks"]).iter().find(|q| q["id"] == id.as_str()).cloned(),
                costs: rows.iter().filter(|c| c["role"] == "worker" && c["task"] == id.as_str()).cloned().collect(),
            }
        })
        .collect();
    let mut roles: Vec<&'static str> = members.iter().map(|m| m.role).collect();
    roles.sort_unstable();
    let outcome = if receipt["reason"] == "MERGED" {
        "merged"
    } else if receipt["reason"] == "AWAITING_MERGE" {
        "passed"
    } else if phase == "NEEDS_REWORK" {
        "rework"
    } else {
        "blocked"
    };
    let all: Vec<&Value> = attempts.iter().collect();
    let (span, end) = window_of(&all);
    let retried = members.iter().any(|m| m.retried);
    Ok((members, Observation { team: workers.len() != 1, roles, outcome, retried, span, end }))
}

/// A member profile while the runs are read: its counts and the spans of its tasks.
struct Profile {
    member: String,
    role: &'static str,
    tasks: i64,
    first: i64,
    returned: i64,
    retried: i64,
    quality: Option<Quality>,
    times: Vec<f64>,
}

struct Quality {
    accepted: i64,
    reworked: i64,
    downstream: i64,
    priced: i64,
    amounts: Map<String, Value>,
}

impl Profile {
    fn add(&mut self, m: &Member, outcome: &str) {
        self.tasks += 1;
        if let Some(quality) = &m.quality {
            let q = self.quality.get_or_insert_with(|| Quality { accepted: 0, reworked: 0, downstream: 0, priced: 0, amounts: Map::new() });
            if outcome == "merged" || outcome == "passed" {
                q.accepted += 1;
            }
            if truthy(&quality["directRework"]) {
                q.reworked += 1;
            }
            if truthy(&quality["repeatedForDependency"]) {
                q.downstream += 1;
            }
            let attempts = quality["attempts"].as_f64();
            if attempts == Some(m.costs.len() as f64) && m.costs.iter().all(|c| truthy(&c["rate"]) && !c["amount"].is_null()) {
                q.priced += 1;
                for c in &m.costs {
                    let currency = c["rate"]["currency"].as_str().unwrap_or("undefined").to_string();
                    let sum = q.amounts.get(&currency).and_then(Value::as_f64).unwrap_or(0.0) + c["amount"].as_f64().unwrap_or(f64::NAN);
                    q.amounts.insert(currency, js_number(sum));
                }
            }
        }
        if m.retried {
            self.retried += 1;
        }
        if m.returned {
            self.returned += 1;
            if !m.retried {
                self.first += 1;
            }
        }
        if let Some(span) = m.span {
            self.times.push(span);
        }
    }

    fn into_value(self) -> Value {
        let mut out = Map::new();
        out.insert("member".into(), json!(self.member));
        out.insert("role".into(), json!(self.role));
        out.insert("tasks".into(), json!(self.tasks));
        out.insert("first".into(), json!(self.first));
        out.insert("returned".into(), json!(self.returned));
        out.insert("retried".into(), json!(self.retried));
        if let Some(q) = self.quality {
            out.insert(
                "quality".into(),
                json!({"accepted": q.accepted, "reworked": q.reworked, "downstream": q.downstream, "priced": q.priced, "amounts": q.amounts}),
            );
        }
        let timed = self.times.len();
        out.insert("medianMs".into(), opt_number(median(self.times)));
        out.insert("timed".into(), json!(timed));
        Value::Object(out)
    }
}

/// `projectInsights`: the observations of a project's finished runs, the decisions made on its
/// dispatch previews, and a profile per member and role.
pub fn project_insights(workspace: &str, sessions: &[Value], runs: &[Value]) -> Value {
    let allowed: HashSet<&str> =
        sessions.iter().filter(|x| !workspace.is_empty() && x["workspacePath"] == workspace).filter_map(|x| x["id"].as_str()).collect();
    let mut latest: Vec<&Value> = Vec::new();
    for r in runs {
        let key = r.get("workspaceKey").filter(|k| !k.is_null()).unwrap_or(&r["workspace"]);
        if !truthy(&r["runId"]) || !r["sessionId"].as_str().is_some_and(|s| allowed.contains(s)) || key.as_str() != Some(workspace) {
            continue;
        }
        let revision = |v: &Value| v["revision"].as_f64().unwrap_or(0.0);
        match latest.iter().position(|p| p["runId"] == r["runId"]) {
            Some(i) if revision(r) > revision(latest[i]) => latest[i] = r,
            Some(_) => {}
            None => latest.push(r),
        }
    }
    let (mut accepted, mut declined, mut changed, mut followed, mut diverged, mut pending) = (0, 0, 0, 0, 0, 0);
    let (mut unfinished, mut incomplete, mut handoff) = (0, 0, 0);
    let mut profiles: Vec<(String, Profile)> = Vec::new();
    let mut rows: Vec<Observation> = Vec::new();
    let mut buckets: Vec<(String, Vec<usize>)> = Vec::new();
    for run in latest {
        // Decision counts include unstarted runs. Match the latest actual attempt, never the
        // planned assignee.
        let mut seen: HashSet<String> = HashSet::new();
        for d in arr(&run["dispatchDecisions"]) {
            if !truthy(&d["taskId"]) || !seen.insert(d["taskId"].to_string()) {
                continue;
            }
            if d["action"] == "decline" {
                declined += 1;
                continue;
            }
            if !truthy(&d["member"]) || (d["action"] != "accept" && d["action"] != "change") {
                continue;
            }
            if d["action"] == "accept" {
                accepted += 1;
            } else {
                changed += 1;
            }
            let last = run["attempts"].as_array().and_then(|list| list.iter().rfind(|a| same(&a["taskId"], &d["taskId"])));
            match last {
                Some(l)
                    if truthy(&l["agentId"])
                        && !truthy(&l["invalidated"])
                        && same(&l["threadId"], d["taskId"].as_str().map_or(&Value::Null, |t| &run["taskThreads"][t])) =>
                {
                    if same(&l["agentId"], &d["member"]) {
                        followed += 1;
                    } else {
                        diverged += 1;
                    }
                }
                _ => pending += 1,
            }
        }
        let (members, observation) = match inspect_run(run) {
            Ok(item) => item,
            Err(Excluded::Unfinished) => {
                unfinished += 1;
                continue;
            }
            Err(Excluded::Incomplete) => {
                incomplete += 1;
                continue;
            }
            Err(Excluded::Handoff) => {
                handoff += 1;
                continue;
            }
        };
        if !observation.roles.contains(&"other") {
            let key = observation.roles.join(",");
            match buckets.iter_mut().find(|(k, _)| *k == key) {
                Some((_, list)) => list.push(rows.len()),
                None => buckets.push((key, vec![rows.len()])),
            }
        }
        for m in &members {
            let key = format!("{}:{}", m.member, m.role);
            let i = match profiles.iter().position(|(k, _)| *k == key) {
                Some(i) => i,
                None => {
                    let fresh = Profile {
                        member: m.member.clone(),
                        role: m.role,
                        tasks: 0,
                        first: 0,
                        returned: 0,
                        retried: 0,
                        quality: None,
                        times: Vec::new(),
                    };
                    profiles.push((key, fresh));
                    profiles.len() - 1
                }
            };
            profiles[i].1.add(m, observation.outcome);
        }
        rows.push(observation);
    }
    let all: Vec<&Observation> = rows.iter().collect();
    let (single, team) = compare(&all);
    let mut profiles: Vec<Profile> = profiles.into_iter().map(|(_, p)| p).collect();
    profiles.sort_by(|a, b| b.tasks.cmp(&a.tasks).then_with(|| a.member.cmp(&b.member)).then_with(|| a.role.cmp(b.role)));
    let runs_of = |c: &Value| c["runs"].as_i64().unwrap_or(0);
    let mut matched: Vec<(i64, Value)> = buckets
        .iter()
        .filter_map(|(_, list)| {
            let list: Vec<&Observation> = list.iter().map(|&i| &rows[i]).collect();
            let (single, team) = compare(&list);
            (runs_of(&single) > 0 && runs_of(&team) > 0)
                .then(|| (runs_of(&single).min(runs_of(&team)), json!({"roles": list[0].roles, "single": single, "team": team})))
        })
        .collect();
    matched.sort_by_key(|m| std::cmp::Reverse(m.0));
    let mut recent: Vec<&Observation> = rows.iter().filter(|r| r.end.is_some()).collect();
    recent.sort_by(|a, b| b.end.partial_cmp(&a.end).unwrap_or(std::cmp::Ordering::Equal));
    let recent: Vec<Value> = recent
        .into_iter()
        .take(10)
        .map(
            |r| json!({"mode": if r.team { "team" } else { "single" }, "tasks": r.roles.len(), "retried": r.retried, "outcome": r.outcome}),
        )
        .collect();
    json!({
        "schema": "project-observations-v1",
        "decisions": {"accepted": accepted, "declined": declined, "changed": changed, "followed": followed, "diverged": diverged, "pending": pending},
        "excluded": {"unfinished": unfinished, "incomplete": incomplete, "handoff": handoff},
        "single": single,
        "team": team,
        "profiles": profiles.into_iter().map(Profile::into_value).collect::<Vec<_>>(),
        "matched": matched.into_iter().map(|(_, m)| m).collect::<Vec<_>>(),
        "recent": recent,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const B: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

    #[test]
    fn tally_keeps_the_last_update_of_each_call_and_prices_api_calls_only() {
        let rate = json!({"asOf": "x", "currency": "USD", "inputPerMillion": 2, "outputPerMillion": 4});
        let calls = [
            json!({"id": "a", "channel": "api", "source": "api", "input": 1, "output": 1, "rate": rate}),
            json!({"id": "b", "channel": "cli", "source": "estimated", "input": 10}),
            json!({"id": "a", "channel": "api", "source": "api", "input": 1_000_000, "output": 500_000, "rate": rate}),
            json!({"id": "c", "channel": "cli", "source": "cli", "input": 5, "output": 6, "rate": rate}),
        ];
        let sum = tally(&calls);
        let rows = sum["rows"].as_array().unwrap();
        assert_eq!(rows.iter().map(|r| r["id"].as_str().unwrap()).collect::<Vec<_>>(), ["a", "b", "c"], "first place, last update");
        assert_eq!(rows[0]["input"], 1_000_000);
        assert_eq!((rows[0]["amount"].clone(), rows[1]["amount"].clone(), rows[2]["amount"].clone()), (json!(4), Value::Null, Value::Null));
        assert_eq!(sum["input"], 1_000_015);
        assert_eq!(sum["output"], 500_006);
        assert_eq!((sum["missing"].clone(), sum["estimated"].clone(), sum["unpriced"].clone()), (json!(1), json!(1), json!(2)));
        assert_eq!(sum["amounts"], json!({"USD": 4}));
        // A pending call has no counts yet: missing, unpriced, and nothing added.
        let pending = tally(&[json!({"id": "w", "role": "worker", "channel": "cli", "source": "unknown", "status": "pending"})]);
        assert_eq!(pending["rows"][0]["amount"], Value::Null);
        assert_eq!((pending["input"].clone(), pending["output"].clone(), pending["missing"].clone()), (json!(0), json!(0), json!(1)));
        assert_eq!(pending["amounts"], json!({}));
    }

    fn attempt(id: &str, task: &str, thread: &str, agent: &str, started: i64, exited: i64) -> Value {
        json!({"id": id, "taskId": task, "threadId": thread, "agentId": agent, "startedAt": started, "exitedAt": exited,
            "exitCode": 0, "receipt": "PASSED", "after": B, "before": A, "input": A, "dependencies": {}})
    }

    /// A settled run of one task, blocked after review (no receipt condition on its phase).
    fn run(id: &str, phase: &str) -> Value {
        json!({
            "runId": id, "sessionId": "s1", "phase": phase, "revision": 1, "schemaVersion": 1, "settled": true,
            "workspaceKey": "/w", "supervisorId": "claude", "originalSha": A, "candidateSha": B,
            "tasks": [{"id": "core", "title": "t", "role": "implement"}],
            "taskThreads": {"core": "thr_1"},
            "attempts": [attempt("x1", "core", "thr_1", "codex", 1_000, 3_000)],
        })
    }

    fn sessions() -> Vec<Value> {
        vec![json!({"id": "s1", "workspacePath": "/w"}), json!({"id": "s2", "workspacePath": "/other"})]
    }

    // Its end says nothing about the members.
    #[test]
    fn a_run_in_which_the_user_ended_a_task_is_left_out() {
        let mut ended = run("run_e", "BLOCKED");
        assert!(inspect_run(&ended).is_ok());
        ended["endedTasks"] = json!(["core"]);
        assert_eq!(inspect_run(&ended).err(), Some(Excluded::Unfinished));
    }

    #[test]
    fn a_finished_run_is_observed_and_profiles_its_member() {
        let mut team = run("run_t", "NEEDS_REWORK");
        team["tasks"] = json!([{"id": "core", "title": "t", "role": "implement"}, {"id": "doc", "title": "d", "role": "docs"}]);
        team["taskThreads"] = json!({"core": "thr_1", "doc": "thr_3"});
        team["attempts"] = json!([
            attempt("x1", "core", "thr_0", "codex", 1_000, 2_000),
            attempt("x2", "core", "thr_1", "codex", 2_500, 4_000),
            attempt("x3", "doc", "thr_3", "gemini", 1_500, 9_000),
        ]);
        let out = project_insights("/w", &sessions(), &[run("run_a", "BLOCKED"), team]);
        assert_eq!(out["excluded"], json!({"unfinished": 0, "incomplete": 0, "handoff": 0}));
        assert_eq!(out["single"], json!({"runs": 1, "passed": 0, "merged": 0, "retried": 0, "medianMs": 2000, "timed": 1}));
        assert_eq!(out["team"], json!({"runs": 1, "passed": 0, "merged": 0, "retried": 1, "medianMs": 8000, "timed": 1}));
        assert_eq!(
            out["profiles"],
            json!([
                {"member": "codex", "role": "implement", "tasks": 2, "first": 1, "returned": 2, "retried": 1, "medianMs": 2500, "timed": 2},
                {"member": "gemini", "role": "docs", "tasks": 1, "first": 1, "returned": 1, "retried": 0, "medianMs": 7500, "timed": 1},
            ])
        );
        // Different role sets never pair up.
        assert_eq!(out["matched"], json!([]));
        assert_eq!(
            out["recent"],
            json!([
                {"mode": "team", "tasks": 2, "retried": true, "outcome": "rework"},
                {"mode": "single", "tasks": 1, "retried": false, "outcome": "blocked"},
            ])
        );
    }

    #[test]
    fn matched_cohorts_pair_single_and_team_runs_of_the_same_roles() {
        let mut team = run("run_t", "BLOCKED");
        team["tasks"] = json!([{"id": "core", "role": "implement"}, {"id": "more", "role": "implement"}]);
        team["taskThreads"] = json!({"core": "thr_1", "more": "thr_2"});
        team["attempts"] = json!([attempt("x1", "core", "thr_1", "codex", 10, 20), attempt("x2", "more", "thr_2", "gemini", 10, 40)]);
        let mut single = run("run_s", "BLOCKED");
        single["tasks"] = team["tasks"].clone();
        single["taskThreads"] = team["taskThreads"].clone();
        single["attempts"] = json!([attempt("y1", "core", "thr_1", "codex", 10, 20), attempt("y2", "more", "thr_2", "codex", 30, 50)]);
        let out = project_insights("/w", &sessions(), &[team, single]);
        let matched = out["matched"].as_array().unwrap();
        assert_eq!(matched.len(), 1);
        assert_eq!(matched[0]["roles"], json!(["implement", "implement"]));
        assert_eq!((matched[0]["single"]["runs"].clone(), matched[0]["team"]["runs"].clone()), (json!(1), json!(1)));
        assert_eq!(matched[0]["single"]["medianMs"], 40);
        // The role a member has not got: `other` stays out of the matched cohorts.
        let mut odd = run("run_o", "BLOCKED");
        odd["tasks"][0]["role"] = json!("paint");
        let out = project_insights("/w", &sessions(), &[odd]);
        assert_eq!(out["profiles"][0]["role"], "other");
        assert_eq!(out["matched"], json!([]));
    }

    #[test]
    fn runs_that_cannot_be_observed_are_counted_by_cause() {
        let unfinished = run("run_u", "RUNNING");
        let mut unsettled = run("run_v", "BLOCKED");
        unsettled["settled"] = json!(false);
        let mut cancelled = run("run_c", "BLOCKED");
        cancelled["cancelled"] = json!(true);
        let mut handoff = run("run_h", "BLOCKED");
        handoff["attempts"] = json!([attempt("x1", "core", "thr_0", "codex", 1, 2), attempt("x2", "core", "thr_1", "gemini", 3, 4)]);
        let mut stale = run("run_s", "BLOCKED");
        stale["taskThreads"]["core"] = json!("thr_9");
        let mut no_exit = run("run_e", "BLOCKED");
        no_exit["attempts"][0]["exitCode"] = json!(1.5);
        let mut stray = run("run_x", "BLOCKED");
        stray["attempts"][0]["taskId"] = json!("elsewhere");
        let mut twice = run("run_d", "BLOCKED");
        twice["tasks"] = json!([{"id": "core"}, {"id": "core"}]);
        let mut legacy = run("run_l", "BLOCKED");
        legacy["schemaVersion"] = json!(0);
        // Published without a merged receipt: the review evidence is missing.
        let unmerged = run("run_p", "PUBLISHED");
        let out = project_insights(
            "/w",
            &sessions(),
            &[unfinished, unsettled, cancelled, handoff, stale, no_exit, stray, twice, legacy, unmerged],
        );
        assert_eq!(out["excluded"], json!({"unfinished": 3, "incomplete": 6, "handoff": 1}));
        assert_eq!(out["single"]["runs"], 0);
        assert_eq!(out["profiles"], json!([]));
    }

    #[test]
    fn only_the_latest_revision_of_the_project_s_own_runs_counts() {
        let mut old = run("run_a", "BLOCKED");
        old["revision"] = json!(1);
        let mut newer = run("run_a", "NEEDS_REWORK");
        newer["revision"] = json!(2);
        let mut foreign = run("run_f", "BLOCKED");
        foreign["sessionId"] = json!("s2");
        let mut elsewhere = run("run_w", "BLOCKED");
        elsewhere["workspaceKey"] = Value::Null;
        elsewhere["workspace"] = json!("/w2");
        let out = project_insights("/w", &sessions(), &[old, newer, foreign, elsewhere]);
        assert_eq!(out["recent"], json!([{"mode": "single", "tasks": 1, "retried": false, "outcome": "rework"}]));
        assert_eq!(project_insights("", &sessions(), &[run("run_a", "BLOCKED")])["single"]["runs"], 0);
    }

    #[test]
    fn decisions_follow_the_latest_attempt_of_the_task_s_current_thread() {
        let mut r = run("run_a", "RUNNING");
        r["tasks"] = json!([{"id": "a"}, {"id": "b"}, {"id": "c"}, {"id": "d"}]);
        r["taskThreads"] = json!({"a": "t_a", "b": "t_b", "c": "t_c"});
        r["attempts"] = json!([
            attempt("1", "a", "t_a", "codex", 1, 2),
            attempt("2", "b", "t_b", "gemini", 1, 2),
            attempt("3", "c", "t_old", "codex", 1, 2)
        ]);
        r["dispatchDecisions"] = json!([
            {"taskId": "a", "action": "accept", "member": "codex"},
            {"taskId": "a", "action": "decline"},
            {"taskId": "b", "action": "change", "member": "codex"},
            {"taskId": "c", "action": "accept", "member": "codex"},
            {"taskId": "d", "action": "decline"},
            {"taskId": "e", "action": "accept"},
        ]);
        let out = project_insights("/w", &sessions(), &[r]);
        assert_eq!(out["decisions"], json!({"accepted": 2, "declined": 1, "changed": 1, "followed": 1, "diverged": 1, "pending": 1}));
        assert_eq!(out["excluded"]["unfinished"], 1);
    }

    #[test]
    fn member_quality_and_priced_amounts_come_from_the_receipt() {
        use crate::orchestrator::delivery::{Reason, Verdict, quality_report};
        let mut r = run("run_m", "PUBLISHED");
        r["publishIntent"] = json!(B);
        r["policy"] = json!({"approvedVerificationChecksByWorkspace": {"/w": ["test"]}});
        r["review"] = json!({"sha": B, "checks": ["test"], "passed": true, "reasons": ["ok"]});
        r["preflight"] = json!({"sha": B, "results": [{"name": "test", "exitCode": 0, "status": "passed"}]});
        r["tasks"][0]["acceptanceCriteria"] = json!(["c1"]);
        r["tasks"][0]["executionSpec"] = json!("do it");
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
        let tasks = r["tasks"].as_array().unwrap().clone();
        let attempts = r["attempts"].as_array().unwrap().clone();
        r["quality"] = quality_report(&tasks, &attempts, "claude", B, &["test".into()], 1, Some(&verdict));
        let rate = json!({"asOf": "2026-01-01", "currency": "USD", "inputPerMillion": 1_000_000, "outputPerMillion": 2_000_000});
        r["calls"] = json!([
            {"id": "x1", "role": "worker", "attempt": 1, "task": "core", "model": "m", "channel": "api", "source": "api", "status": "completed", "input": 3, "output": 4, "rate": rate},
            {"id": "rv", "role": "review", "attempt": 1, "model": "m", "channel": "cli", "source": "estimated", "status": "completed", "input": 7},
        ]);
        let receipt = delivery::project(&r);
        assert_eq!(receipt["reason"], "MERGED");
        assert_eq!(receipt["usage"]["amounts"], json!({"USD": 11}));
        let out = project_insights("/w", &sessions(), &[r.clone()]);
        assert_eq!(out["single"]["merged"], 1);
        assert_eq!(
            out["profiles"][0]["quality"],
            json!({"accepted": 1, "reworked": 0, "downstream": 0, "priced": 1, "amounts": {"USD": 11}})
        );
        // An attempt without a priced call leaves the task unpriced.
        r["calls"][0]["source"] = json!("cli");
        let out = project_insights("/w", &sessions(), &[r]);
        assert_eq!(out["profiles"][0]["quality"]["priced"], 0);
        assert_eq!(out["profiles"][0]["quality"]["amounts"], json!({}));
    }

    #[test]
    fn a_receipt_has_usage_only_when_the_run_made_calls() {
        let r = run("run_a", "BLOCKED");
        assert!(delivery::project(&r).get("usage").is_none());
        let mut r = r;
        r["calls"] = json!([{"id": "x1", "role": "worker", "attempt": 1, "task": "core", "model": "m", "channel": "cli", "source": "unknown", "status": "completed"}]);
        let usage = &delivery::project(&r)["usage"];
        assert_eq!(
            (usage["rows"].as_array().map(Vec::len), usage["missing"].clone(), usage["unpriced"].clone()),
            (Some(1), json!(1), json!(1))
        );
    }

    // TS: quality-gate.test.ts — 精准返工只重做责任任务和两层后继，复核人固定为原主控并带入已核对检查与前轮记录
    #[test]
    fn targeted_rework_records_accepted_direct_reworked_and_downstream_counts() {
        use crate::orchestrator::delivery::{Reason, Verdict, quality_report};
        let tasks = vec![
            json!({"id": "a", "title": "a", "role": "implement", "writeScope": ["src/a.ts"], "acceptanceCriteria": ["a1"], "executionSpec": "do"}),
            json!({"id": "b", "title": "b", "role": "implement", "writeScope": ["src/b.ts"], "dependsOn": ["a"], "acceptanceCriteria": ["b1"], "executionSpec": "do"}),
            json!({"id": "c", "title": "c", "role": "implement", "writeScope": ["src/c.ts"], "dependsOn": ["b"], "acceptanceCriteria": ["c1"], "executionSpec": "do"}),
            json!({"id": "d", "title": "d", "role": "implement", "writeScope": ["src/d.ts"], "acceptanceCriteria": ["d1"], "executionSpec": "do"}),
        ];
        let attempts = vec![
            json!({"id": "a_1", "taskId": "a", "threadId": "ta1", "agentId": "codex", "startedAt": 100, "exitedAt": 200, "exitCode": 0, "receipt": "PASSED", "after": A, "invalidated": true, "rework": "direct", "dependencies": {}}),
            json!({"id": "a_2", "taskId": "a", "threadId": "ta2", "agentId": "codex", "startedAt": 300, "exitedAt": 400, "exitCode": 0, "receipt": "PASSED", "after": B, "dependencies": {}}),
            json!({"id": "b_1", "taskId": "b", "threadId": "tb1", "agentId": "codex", "startedAt": 120, "exitedAt": 220, "exitCode": 0, "receipt": "PASSED", "after": A, "invalidated": true, "rework": "downstream", "dependencies": {"a": A}}),
            json!({"id": "b_2", "taskId": "b", "threadId": "tb2", "agentId": "codex", "startedAt": 420, "exitedAt": 520, "exitCode": 0, "receipt": "PASSED", "after": B, "dependencies": {"a": B}}),
            json!({"id": "c_1", "taskId": "c", "threadId": "tc1", "agentId": "codex", "startedAt": 140, "exitedAt": 240, "exitCode": 0, "receipt": "PASSED", "after": A, "invalidated": true, "rework": "downstream", "dependencies": {"b": A}}),
            json!({"id": "c_2", "taskId": "c", "threadId": "tc2", "agentId": "codex", "startedAt": 540, "exitedAt": 640, "exitCode": 0, "receipt": "PASSED", "after": B, "dependencies": {"b": B}}),
            json!({"id": "d_1", "taskId": "d", "threadId": "td1", "agentId": "codex", "startedAt": 100, "exitedAt": 250, "exitCode": 0, "receipt": "PASSED", "after": B, "dependencies": {}}),
        ];
        let verdict = Verdict {
            verdict: "PASS",
            reasons: ["a", "b", "c", "d"]
                .into_iter()
                .map(|id| Reason {
                    message: "ok".into(),
                    evidence: vec!["diff".into(), "check:test".into()],
                    tasks: vec![id.into()],
                    criteria: vec![format!("{id}:1")],
                })
                .collect(),
            partial: None,
        };
        let mut r = run("run_rework_stats", "PUBLISHED");
        r["publishIntent"] = json!(B);
        r["policy"] = json!({"approvedVerificationChecksByWorkspace": {"/w": ["test"]}});
        r["review"] = json!({"sha": B, "checks": ["test"], "passed": true, "reasons": ["ok"]});
        r["preflight"] = json!({"sha": B, "results": [{"name": "test", "exitCode": 0, "status": "passed"}]});
        r["tasks"] = json!(tasks);
        r["taskThreads"] = json!({"a": "ta2", "b": "tb2", "c": "tc2", "d": "td1"});
        r["attempts"] = json!(attempts);
        r["quality"] = quality_report(&tasks, &attempts, "claude", B, &["test".into()], 2, Some(&verdict));

        let out = project_insights("/w", &sessions(), &[r]);
        let profiles = out["profiles"].as_array().unwrap();
        let sum = |k: &str| profiles.iter().map(|p| p["quality"][k].as_i64().unwrap_or(0)).sum::<i64>();
        assert_eq!(sum("accepted"), 4);
        assert_eq!(sum("reworked"), 1);
        assert_eq!(sum("downstream"), 2);
    }

    fn ts_sample(run_id: &str, agent: &str) -> Value {
        let workspace = "/private/only-here";
        let tasks = json!([
            {"id": "implement", "role": "implement", "agentId": "planned", "title": "private-title", "executionSpec": "private-spec", "targetFiles": []},
            {"id": "docs", "role": "docs", "agentId": "planned", "title": "private-title", "executionSpec": "private-spec", "targetFiles": []},
        ]);
        json!({
            "schemaVersion": 1,
            "runId": run_id,
            "revision": 1,
            "sessionId": "s1",
            "workspace": workspace,
            "workspaceKey": workspace,
            "threadIds": ["implement", "docs"],
            "phase": "PUBLISHED",
            "settled": true,
            "goal": "private-goal",
            "tasks": tasks,
            "originalSha": B,
            "candidateSha": A,
            "publishIntent": A,
            "review": {"sha": A, "checks": ["test"], "passed": true, "reasons": ["private-note"]},
            "policy": {"approvedVerificationChecksByWorkspace": {workspace: ["test"]}},
            "taskThreads": {"implement": "implement", "docs": "docs"},
            "attempts": [
                {"id": "implement", "taskId": "implement", "threadId": "implement", "agentId": "codex", "input": B, "after": A, "path": workspace, "branch": "private-branch", "dependencies": {}, "startedAt": 100, "exitedAt": 200, "exitCode": 0, "receipt": "PASSED"},
                {"id": "docs", "taskId": "docs", "threadId": "docs", "agentId": agent, "input": B, "after": A, "path": workspace, "branch": "private-branch", "dependencies": {}, "startedAt": 150, "exitedAt": 250, "exitCode": 0, "receipt": "PASSED"},
            ],
        })
    }

    fn ts_sessions() -> Vec<Value> {
        vec![json!({"id": "s1", "workspacePath": "/private/only-here"}), json!({"id": "s2", "workspacePath": "/private/only-here"})]
    }

    // TS: project-insights.test.ts — 实绩 · 只读同项目存续会话，原项目切换、孤立记录和空路径均隔离
    #[test]
    fn insights_reads_only_live_sessions_of_same_workspace_and_isolates_orphans() {
        let s = ts_sample("private-run", "codex");
        let mut two = ts_sample("two", "codex");
        two["sessionId"] = json!("s2");
        let mut three = ts_sample("three", "codex");
        three["sessionId"] = json!("orphan");
        let mut four = ts_sample("four", "codex");
        four["workspaceKey"] = json!("/different");
        let sess = ts_sessions();

        let result = project_insights("/private/only-here", &sess, &[s.clone(), two, three, four]);
        assert_eq!(result["single"]["runs"], 2);
        assert_eq!(project_insights("", &sess, &[s])["single"]["runs"], 0);
        assert_eq!(result["excluded"], json!({"unfinished": 0, "incomplete": 0, "handoff": 0}));
    }

    // TS: project-insights.test.ts — 实绩 · 续做只看最新修订，待合入和已合入分别计数
    #[test]
    fn insights_uses_latest_revision_and_separates_passed_from_merged() {
        let a = ts_sample("private-run", "codex");
        let mut b = a.clone();
        b["revision"] = json!(2);
        b["phase"] = json!("REVIEWED");
        let result = project_insights("/private/only-here", &ts_sessions(), &[b.clone(), a, b]);
        assert_eq!(result["single"]["runs"], 1);
        assert_eq!(result["single"]["passed"], 1);
        assert_eq!(result["single"]["merged"], 0);
        assert_eq!(result["recent"][0]["outcome"], "passed");
    }

    // TS: project-insights.test.ts — 实绩 · 相同任务组合忽略任务顺序，执行耗时不累加重叠区间
    #[test]
    fn insights_matches_same_role_set_ignoring_order_without_double_counting_overlap() {
        let a = ts_sample("private-run", "codex");
        let mut b = ts_sample("two", "gemini");
        b["tasks"].as_array_mut().unwrap().reverse();
        let sess = ts_sessions();

        let r = project_insights("/private/only-here", &sess, &[a.clone(), b.clone()]);
        assert_eq!(r["matched"].as_array().unwrap().len(), 1);
        assert_eq!(r["matched"][0]["team"]["medianMs"], 150);
        assert_eq!(r["single"]["merged"], 1);
        assert_eq!(r["profiles"].as_array().unwrap().iter().find(|p| p["member"] == "gemini").unwrap()["role"], "docs");

        b["tasks"][0]["role"] = json!("verify");
        assert_eq!(project_insights("/private/only-here", &sess, &[a, b.clone()])["matched"].as_array().unwrap().len(), 0);
        b["tasks"][0].as_object_mut().unwrap().remove("role");
        assert_eq!(project_insights("/private/only-here", &sess, &[b])["matched"].as_array().unwrap().len(), 0);
    }

    // TS: project-insights.test.ts — 实绩 · 任务有效回传不代表批次通过，失败与待返工留在分母
    #[test]
    fn insights_counts_returned_tasks_separately_from_batch_pass() {
        let mut s = ts_sample("private-run", "codex");
        s["phase"] = json!("BLOCKED");
        s["attempts"][1]["exitCode"] = json!(1);
        let mut rework = ts_sample("rework", "codex");
        rework["phase"] = json!("NEEDS_REWORK");

        let r = project_insights("/private/only-here", &ts_sessions(), &[s, rework]);
        assert_eq!(r["single"]["passed"], 0);
        assert_eq!(r["single"]["runs"], 2);
        assert_eq!(r["profiles"].as_array().unwrap().iter().find(|p| p["role"] == "docs").unwrap()["returned"], 1);
        let outcomes: Vec<&str> = r["recent"].as_array().unwrap().iter().map(|x| x["outcome"].as_str().unwrap()).collect();
        assert_eq!(outcomes, ["blocked", "rework"]);
    }

    // TS: project-insights.test.ts — 实绩 · 同任务换人、未结算、取消、无改动与缺证据不参与比较
    #[test]
    fn insights_excludes_handoff_unsettled_cancelled_no_changes_and_incomplete_runs() {
        let mut handoff = ts_sample("private-run", "codex");
        let mut old = handoff["attempts"][0].clone();
        old["id"] = json!("old");
        old["agentId"] = json!("claude");
        handoff["attempts"].as_array_mut().unwrap().insert(0, old);

        let mut active = ts_sample("active", "codex");
        active["settled"] = json!(false);
        let mut cancel = ts_sample("cancel", "codex");
        cancel["cancelled"] = json!(true);
        let mut no_changes = ts_sample("no", "codex");
        no_changes["phase"] = json!("NO_CHANGES");
        let mut missing = ts_sample("missing", "codex");
        missing["attempts"] = json!([]);
        let mut stale = ts_sample("stale", "codex");
        stale["candidateSha"] = json!(B);
        let mut legacy = ts_sample("legacy", "codex");
        legacy.as_object_mut().unwrap().remove("schemaVersion");

        let r = project_insights("/private/only-here", &ts_sessions(), &[handoff, active, cancel, no_changes, missing, stale, legacy]);
        assert_eq!(r["excluded"], json!({"unfinished": 3, "incomplete": 3, "handoff": 1}));
        assert_eq!(r["single"]["runs"].as_i64().unwrap() + r["team"]["runs"].as_i64().unwrap(), 0);
    }

    // TS: project-insights.test.ts — 实绩 · 重复尝试标识、错线程、缺退出证据和损坏的旧数据不污染其他批次
    #[test]
    fn insights_corrupted_runs_are_counted_incomplete_without_polluting_valid_runs() {
        let mut a = ts_sample("a", "codex");
        a["attempts"][0]["id"] = json!("docs");
        let mut b = ts_sample("b", "codex");
        b["attempts"][1]["threadId"] = json!("wrong");
        let mut c = ts_sample("c", "codex");
        c["attempts"][0].as_object_mut().unwrap().remove("exitedAt");
        let mut d = ts_sample("d", "codex");
        d["tasks"][0] = Value::Null;

        let r = project_insights("/private/only-here", &ts_sessions(), &[a, b, c, d, ts_sample("valid", "codex")]);
        assert_eq!(r["excluded"]["incomplete"], 4);
        assert_eq!(r["single"]["runs"], 1);
    }

    // TS: project-insights.test.ts — 实绩 · 计时缺失不填零，最近记录至多十条并按实际退出时间排序
    #[test]
    fn insights_omits_bad_timings_and_caps_recent_at_ten_sorted_by_exit_time() {
        let mut bad_time = ts_sample("private-run", "codex");
        bad_time["attempts"][0]["startedAt"] = json!(999);
        let mut rows: Vec<Value> = (0..12).map(|i| ts_sample(&format!("r{i}"), "codex")).collect();
        rows[5]["attempts"][0]["exitedAt"] = json!(500);
        rows[5]["phase"] = json!("BLOCKED");
        let mut all = vec![bad_time.clone()];
        all.extend(rows);
        let sess = ts_sessions();

        let r = project_insights("/private/only-here", &sess, &all);
        assert_eq!(r["single"]["timed"], 12);
        assert_eq!(r["single"]["runs"], 13);
        assert_eq!(r["recent"].as_array().unwrap().len(), 10);
        assert_eq!(r["recent"][0]["outcome"], "blocked");
        assert!(project_insights("/private/only-here", &sess, &[bad_time])["single"]["medianMs"].is_null());
    }

    // TS: project-insights.test.ts — 实绩 · 仅导出受控字段，非内置成员、角色和原始文本不泄露
    #[test]
    fn insights_exports_only_controlled_fields_and_maps_unknown_member_and_role_to_other() {
        let mut s = ts_sample("private-run", "private-agent");
        s["tasks"][0]["role"] = json!("private-role");
        let result = project_insights("/private/only-here", &ts_sessions(), &[s]);
        let serialized = result.to_string();
        for forbidden in ["private", "planned", "aaaaaa", "bbbbbb", "s1"] {
            assert!(!serialized.contains(forbidden), "leaked {forbidden}: {serialized}");
        }
        assert_eq!(result["team"]["runs"], 1);
        let profiles = result["profiles"].as_array().unwrap();
        assert!(profiles.iter().any(|p| p["member"] == "other"), "{profiles:?}");
        assert!(profiles.iter().any(|p| p["role"] == "other"), "{profiles:?}");
    }
}
