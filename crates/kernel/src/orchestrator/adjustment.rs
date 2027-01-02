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
    let given = agent["taskModel"].as_str().or(agent["quota"]["modelId"].as_str()).map(str::trim).filter(|m| !m.is_empty());
    given.or_else(|| agent["modelId"].as_str().map(str::trim).filter(|m| !m.is_empty())).map(str::to_string)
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
    /// The checks of that failure have no result, because git gave no answer.
    pub unanswered: bool,
    /// The run stopped before review ever ran (e.g. reviewer permission/rank/availability), not because a check failed.
    pub unreviewed: bool,
    pub exit_models: &'a HashMap<String, String>,
    /// The first task nobody can go on with whom the user agreed to, and who could instead.
    pub stuck: Option<(String, Vec<String>)>,
}

/// The members of `ids` as an offer.
pub fn offered(agents: &[Value], ids: &[String]) -> Vec<Value> {
    let named = |id: &String| agents.iter().find(|a| a["id"] == id.as_str());
    ids.iter().filter_map(named).map(|a| json!({"id": a["id"], "name": a["displayName"]})).collect()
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
    let stuck = input.stuck.as_ref().filter(|(id, _)| row(id).is_some_and(|r| r["status"] == "pending"));
    if input.failure.is_none() && offline.is_none() && retry.is_none() && input.invalidated.is_empty() && stuck.is_none() {
        return None;
    }
    let mut roots: Vec<String> = input.invalidated.to_vec();
    roots.extend(exits.iter().map(|r| s(r, "id").to_string()));
    if let (Some(o), None) = (offline, &input.failure) {
        roots.push(s(o, "id").into());
    }
    if let (Some((id, _)), None) = (stuck, &input.failure) {
        roots.push(id.clone());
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
    if input.failure.is_some() && input.unanswered {
        return evidence("git 没有给出结果，检查没有得出结论，并不是检查没通过。候选还在，也没有合入，请稍后重新发起。");
    }
    if input.failure.is_some() && input.unreviewed {
        return evidence("本轮尚未完成复核，候选已保留且未合入。请查看停下的原因与候选提交，暂不重跑。");
    }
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
    if let Some((id, members)) = stuck {
        return Some(json!({"kind": "offline", "taskId": id, "affected": affected_ids, "preserved": preserved,
            "alternatives": offered(input.agents, members),
            "reason": "你同意过的成员和模型现在都用不了，这个任务没有开始。选一个，点了才会换。"}));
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

#[cfg(test)]
mod tests {
    use super::*;

    // Ported from packages/kernel/test/run-adjustment.test.ts.
    fn task(id: &str, deps: &[&str]) -> Value {
        json!({"id": id, "dependsOn": deps, "title": id, "agentId": "original", "executionSpec": "实现接口", "targetFiles": [format!("{id}.ts")]})
    }
    fn tasks() -> Vec<Value> {
        vec![task("A", &[]), task("B", &["A"]), task("C", &["B"]), task("D", &[])]
    }
    fn row(id: &str, status: &str, remaining: i64) -> Value {
        json!({"id": id, "title": id, "status": status, "remaining": remaining, "attempts": 3 - remaining, "reason": "", "files": [], "agentId": "original"})
    }
    fn cli(id: &str, extra: Value) -> Value {
        let mut a = json!({"id": id, "name": id, "displayName": id, "kind": "cli", "installed": true, "executablePath": "/bin/worker",
            "status": "IDLE", "isSupervisor": false, "progress": 0, "modelId": "test-free"});
        for (k, v) in extra.as_object().cloned().unwrap_or_default() {
            if v.is_null() {
                a.as_object_mut().unwrap().remove(&k);
            } else {
                a[k] = v;
            }
        }
        a
    }
    fn rows() -> Vec<Value> {
        vec![row("A", "reuse", 2), row("B", "retry", 2), row("C", "waiting", 2), row("D", "reuse", 2)]
    }
    fn run(rows: &[Value], locks: Value, agents: &[Value], invalidated: &[&str]) -> Option<Value> {
        let invalidated: Vec<String> = invalidated.iter().map(|s| s.to_string()).collect();
        let locks = locks.as_object().cloned().unwrap_or_default();
        let exits = HashMap::new();
        let tasks = tasks();
        suggest(Adjust {
            tasks: &tasks,
            rows,
            locks: &locks,
            agents,
            invalidated: &invalidated,
            failure: None,
            unanswered: false,
            unreviewed: false,
            exit_models: &exits,
            stuck: None,
        })
    }

    #[test]
    fn rework_reaches_every_downstream_task_and_keeps_unknown_targets() {
        let mut reversed = tasks();
        reversed.reverse();
        let set = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<HashSet<_>>();
        assert_eq!(affected(&reversed, &["A".into()]), set(&["A", "B", "C"]));
        assert_eq!(affected(&tasks(), &["B".into(), "missing".into()]), set(&["B", "C", "missing"]));
        assert!(affected(&tasks(), &[]).is_empty());
    }

    #[test]
    fn an_invalid_delivery_affects_itself_and_its_downstream_only() {
        let rows = [row("A", "reuse", 2), row("B", "retry", 2), row("C", "reuse", 2), row("D", "reuse", 2)];
        let result = run(&rows, json!({}), &[cli("worker", json!({}))], &["B"]).unwrap();
        assert_eq!(result["kind"], "dependency");
        assert_eq!(result["affected"], json!(["B", "C"]));
        assert_eq!(result["preserved"], json!(["A", "D"]));
        assert_eq!(result["alternatives"], json!([]));
    }

    #[test]
    fn an_offline_member_gets_only_idle_local_members_that_cost_no_more() {
        let agents = [
            cli("original", json!({"status": "OFFLINE", "modelId": "model-mini"})),
            cli("worker", json!({})),
            cli("peer", json!({"modelId": "flash"})),
            cli("costly", json!({"modelId": "opus"})),
            cli("missing", json!({"installed": false})),
            cli("no-path", json!({"executablePath": ""})),
            cli("remote", json!({"kind": "api"})),
            cli("busy", json!({"status": "RUNNING"})),
            cli("boss", json!({"isSupervisor": true})),
            cli("offline", json!({"status": "OFFLINE"})),
            cli("unknown", json!({"modelId": null})),
            cli("empty", json!({"quota": {"source": "cli-config", "remainingTokens": 0, "updatedAt": 1, "modelId": "test-free"}})),
            cli("costly-effective", json!({"quota": {"source": "cli-config", "updatedAt": 1, "modelId": "opus"}})),
        ];
        let result = run(&rows(), json!({"B": "original"}), &agents, &[]).unwrap();
        assert_eq!(result["kind"], "offline");
        assert_eq!(result["taskId"], "B");
        assert_eq!(result["affected"], json!(["B", "C"]));
        assert_eq!(result["preserved"], json!(["A", "D"]));
        assert_eq!(result["alternatives"], json!([{"id": "worker", "name": "worker"}, {"id": "peer", "name": "peer"}]));
        let reason = result["reason"].as_str().unwrap();
        assert!(reason.contains("等待") && reason.contains("确认"), "{reason}");
    }

    #[test]
    fn a_missing_member_gets_free_alternatives_only_or_a_wait() {
        let paid = cli("paid", json!({"modelId": "flash"}));
        let with_free = run(&rows(), json!({"B": "missing"}), &[paid.clone(), cli("worker", json!({}))], &[]).unwrap();
        assert_eq!(with_free["alternatives"], json!([{"id": "worker", "name": "worker"}]));
        let none = run(&rows(), json!({"B": "missing"}), &[paid], &[]).unwrap();
        assert_eq!(none["alternatives"], json!([]));
        assert!(none["reason"].as_str().unwrap().contains("等待"));
    }

    #[test]
    fn no_suggestion_without_a_lock_for_a_busy_member_or_an_unclear_row() {
        assert!(run(&rows(), json!({}), &[cli("worker", json!({}))], &[]).is_none());
        assert!(run(&rows(), json!({"B": "busy"}), &[cli("busy", json!({"status": "RUNNING"}))], &[]).is_none());
        for status in ["reuse", "running", "blocked"] {
            assert!(run(&[row("B", status, 2)], json!({"B": "missing"}), &[cli("worker", json!({}))], &[]).is_none());
        }
    }

    #[test]
    fn exhausted_attempts_give_an_evidence_suggestion_only() {
        for target in ["B", "C"] {
            let rows: Vec<Value> = rows().into_iter().map(|r| if r["id"] == target { row(target, "retry", 0) } else { r }).collect();
            for (locks, invalidated) in [(json!({}), vec!["B"]), (json!({"B": "missing"}), vec![])] {
                let result = run(&rows, locks, &[cli("worker", json!({}))], &invalidated).unwrap();
                assert_eq!(result["kind"], "evidence");
                assert_eq!(result["alternatives"], json!([]));
                assert_eq!(result["preserved"], json!(["A", "D"]));
                assert!(result["reason"].as_str().unwrap().contains("次数"));
            }
        }
    }

    #[test]
    fn n15_unattributed_failure_lists_evidence_without_leaking_raw_log() {
        let tasks = tasks();
        let rows = rows();
        let locks = Map::new();
        let exits = HashMap::new();
        let agents = [cli("worker", json!({}))];
        let result = suggest(Adjust {
            tasks: &tasks,
            rows: &rows,
            locks: &locks,
            agents: &agents,
            invalidated: &[],
            failure: Some("secret-log: retry D".into()),
            unanswered: false,
            unreviewed: false,
            exit_models: &exits,
            stuck: None,
        })
        .unwrap();
        assert_eq!(result["kind"], "evidence");
        assert_eq!(result["affected"], json!([]));
        assert_eq!(result["preserved"], json!(["A", "D"]));
        assert_eq!(result["alternatives"], json!([]));
        let reason = result["reason"].as_str().unwrap();
        assert!(reason.contains("检查"), "{reason}");
        assert!(!reason.contains("secret-log"), "raw failure must not leak: {reason}");
    }

    // TS: exit-checkpoint.test.ts — 按退出时路由限制费用：配置升档、余额耗尽、忙碌成员均不可改派，撤权与候选漂移拦截过期确认
    #[test]
    fn exit_checkpoint_cost_ceiling_blocks_upgraded_resume_and_filters_alternatives() {
        let tasks = tasks();
        let rows = rows();
        let locks = json!({"B": "worker1"}).as_object().cloned().unwrap();
        let exits = HashMap::from([("B".to_string(), "test-free".to_string())]);
        let agents = [
            cli("worker1", json!({"modelId": "opus"})),
            cli("worker2", json!({"modelId": "test-free"})),
            cli("costly", json!({"modelId": "opus"})),
            cli("empty", json!({"quota": {"source": "cli-config", "remainingTokens": 0, "updatedAt": 1, "modelId": "test-free"}})),
            cli("busy", json!({"status": "RUNNING"})),
            cli("supervisor", json!({"isSupervisor": true})),
        ];

        assert!(!can_resume_with(&tasks[1], Some(&agents[0]), "test-free"));

        let result = suggest(Adjust {
            tasks: &tasks,
            rows: &rows,
            locks: &locks,
            agents: &agents,
            invalidated: &[],
            failure: None,
            unanswered: false,
            unreviewed: false,
            exit_models: &exits,
            stuck: None,
        })
        .unwrap();
        assert_eq!(result["kind"], "offline");
        assert_eq!(result["taskId"], "B");
        assert!(result["reason"].as_str().unwrap_or_default().contains("费用"), "reason={}", result["reason"]);
        let alt_ids: Vec<&str> = result["alternatives"].as_array().unwrap().iter().filter_map(|a| a["id"].as_str()).collect();
        assert_eq!(alt_ids, vec!["worker2"]);
    }
}
