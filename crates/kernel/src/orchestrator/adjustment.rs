//! Recovery adjustments (run-adjustment.ts): which tasks an invalid input reaches, who may take
//! over a task, and the one suggestion a recovery preview offers.

use std::collections::{HashMap, HashSet};

use serde_json::{Map, Value, json};

use super::managed::role_matches;
use super::{routing, runs};

fn s<'a>(v: &'a Value, key: &str) -> &'a str {
    v[key].as_str().unwrap_or_default()
}

fn present(v: &Value, key: &str) -> bool {
    runs::truthy(&v[key])
}

/// `affectedTasks`.
pub fn affected(tasks: &[Value], targets: &[String]) -> HashSet<String> {
    super::delivery::affected_tasks(tasks, targets).into_iter().collect()
}

fn tier_cost(model: &str) -> i64 {
    match routing::classify(model).0 {
        "free" => 0,
        "cheap" => 1,
        "standard" => 2,
        _ => 3,
    }
}

fn agent_model(agent: &Value) -> Option<String> {
    let quota = agent["quota"]["modelId"].as_str().map(str::trim).filter(|m| !m.is_empty());
    quota.or_else(|| agent["modelId"].as_str().map(str::trim).filter(|m| !m.is_empty())).map(str::to_string)
}

fn model_cost(agent: Option<&Value>) -> Option<i64> {
    agent.and_then(agent_model).map(|m| tier_cost(&m))
}

fn available(agent: &Value) -> bool {
    agent["installed"] == true
        && agent["status"] != "OFFLINE"
        && (agent["kind"] != "cli" || agent["executablePath"].as_str().is_some_and(|p| !p.trim().is_empty()))
        && agent["quota"]["remainingPercent"].as_f64().unwrap_or(100.0) > 0.0
        && agent["quota"]["remainingTokens"].as_f64().unwrap_or(1.0) > 0.0
}

fn checkpoint_ceiling(model: &str) -> i64 {
    if model.is_empty() || model == "unknown" || model == "default-model" { 0 } else { tier_cost(model) }
}

/// `canResumeWith`.
pub fn can_resume_with(task: &Value, agent: Option<&Value>, previous: &str) -> bool {
    let Some(agent) = agent else { return false };
    if !available(agent) || agent["kind"] != "cli" || present(agent, "providerId") || !role_matches(task, s(agent, "id")) {
        return false;
    }
    let model = agent_model(agent).unwrap_or_else(|| "default-model".into());
    model == previous || (model != "default-model" && model != "unknown" && tier_cost(&model) <= checkpoint_ceiling(previous))
}

/// `alternatives`.
pub fn alternatives(agents: &[Value], locked: &str, task: &Value, previous: Option<&str>) -> Vec<Value> {
    let ceiling = match previous {
        None => model_cost(agents.iter().find(|a| a["id"] == locked)).unwrap_or(0),
        Some(m) => checkpoint_ceiling(m),
    };
    agents
        .iter()
        .filter(|a| {
            a["id"] != locked
                && role_matches(task, s(a, "id"))
                && a["kind"] == "cli"
                && !present(a, "providerId")
                && a["isSupervisor"] != true
                && a["status"] == "IDLE"
                && available(a)
                && model_cost(Some(a)).is_some_and(|c| c <= ceiling)
        })
        .map(|a| json!({"id": a["id"], "name": a["displayName"]}))
        .collect()
}

pub struct Adjust<'a> {
    pub tasks: &'a [Value],
    pub rows: &'a [Value],
    pub locks: &'a Map<String, Value>,
    pub agents: &'a [Value],
    pub invalidated: &'a [String],
    pub failure: Option<String>,
    pub exit_models: &'a HashMap<String, String>,
}

/// `suggestAdjustment`.
pub fn suggest(input: Adjust) -> Option<Value> {
    let row = |id: &str| input.rows.iter().find(|r| r["id"] == id);
    let lock = |id: &str| input.locks.get(id).and_then(Value::as_str).unwrap_or_default().to_string();
    let offline = input.tasks.iter().find(|task| {
        let id = s(task, "id");
        let Some(r) = row(id) else { return false };
        if !["pending", "retry", "waiting"].contains(&s(r, "status")) || lock(id).is_empty() {
            return false;
        }
        if let Some(model) = input.exit_models.get(id) {
            return !can_resume_with(task, input.agents.iter().find(|a| a["id"] == lock(id).as_str()), model);
        }
        !input.agents.iter().any(|a| a["id"] == lock(id).as_str() && role_matches(task, s(a, "id")) && available(a))
    });
    let exits: Vec<&Value> = input.rows.iter().filter(|r| r["status"] == "retry" && r["checkpoint"].is_object()).collect();
    let retry =
        input.tasks.iter().find(|t| exits.iter().any(|r| r["id"] == t["id"] && r["checkpoint"]["agentId"] == lock(s(t, "id")).as_str()));
    if input.failure.is_none() && offline.is_none() && retry.is_none() && input.invalidated.is_empty() {
        return None;
    }
    let mut roots: Vec<String> = input.invalidated.to_vec();
    roots.extend(exits.iter().map(|r| s(r, "id").to_string()));
    if let (Some(o), None) = (offline, &input.failure) {
        roots.push(s(o, "id").into());
    }
    let scope = affected(input.tasks, &roots);
    let affected_ids: Vec<String> = input.tasks.iter().map(|t| s(t, "id").to_string()).filter(|id| scope.contains(id)).collect();
    let preserved: Vec<String> = input
        .tasks
        .iter()
        .map(|t| s(t, "id").to_string())
        .filter(|id| !scope.contains(id) && row(id).is_some_and(|r| r["status"] == "reuse"))
        .collect();
    let evidence = |reason: &str| {
        Some(json!({"kind": "evidence", "reason": reason, "affected": affected_ids, "preserved": preserved, "alternatives": []}))
    };
    if input.failure.is_some() {
        return evidence("检查未通过，缺少失败检查与具体任务的对应记录。请核对检查输出和候选提交，暂不重跑。");
    }
    if affected_ids.iter().any(|id| row(id).is_some_and(|r| r["remaining"].as_i64().unwrap_or(0) <= 0)) {
        return evidence("受影响的任务已用尽尝试次数。请保留已有成果，人工核对。");
    }
    if scope.len() != affected_ids.len()
        || affected_ids.iter().any(|id| row(id).is_none_or(|r| r["status"] == "blocked" || r["status"] == "running"))
    {
        return evidence("受影响任务的执行情况尚未核实，请先核对任务记录和执行器状态。");
    }
    if let Some(o) = offline {
        let id = s(o, "id");
        let choices = alternatives(input.agents, &lock(id), o, input.exit_models.get(id).map(String::as_str));
        let reason = if input.exit_models.contains_key(id) {
            "接手成员不可用或模型费用档已升高，请核对配置或选择符合条件的成员。"
        } else if !choices.is_empty() {
            "锁定成员当前不可用，可等待恢复或单独确认改派。"
        } else {
            "锁定成员当前不可用，暂无符合条件的替代成员，请等待恢复。"
        };
        return Some(
            json!({"kind": "offline", "taskId": id, "affected": affected_ids, "preserved": preserved, "alternatives": choices, "reason": reason}),
        );
    }
    if let Some(r) = retry {
        let id = s(r, "id");
        let choices = alternatives(input.agents, &lock(id), r, input.exit_models.get(id).map(String::as_str));
        let reason = if choices.is_empty() {
            "可确认由原成员重试，暂无合适的替代成员。"
        } else {
            "可由原成员重试，或先确认改派给不升费用档的成员。"
        };
        return Some(
            json!({"kind": "exit", "taskId": id, "affected": affected_ids, "preserved": preserved, "alternatives": choices, "reason": reason}),
        );
    }
    Some(json!({"kind": "dependency", "affected": affected_ids, "preserved": preserved, "alternatives": [],
        "reason": "交付或验收输入已变化，请确认后只重新处理失效任务及其下游。"}))
}
