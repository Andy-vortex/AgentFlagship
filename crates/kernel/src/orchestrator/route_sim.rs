//! The three-scenario rehearsal of the worker routing cascade shown in the settings
//! (`simulateWorkerRoutingCascade` of shared/model-routing.ts): normal, every free model
//! exhausted, and every free and cheap model exhausted.

use std::collections::HashSet;

use serde_json::{Value, json};

use super::claude_stream::truthy;
use super::routing::{best_supervisor, candidates, manual_fallback, worker_route};

/// The stored policy with the request's `policy` fields laid over it (a shallow merge).
pub fn effective_policy(stored: &Value, body: &Value) -> Value {
    let mut policy = stored.clone();
    if let (Some(over), Value::Object(target)) = (body.get("policy").and_then(Value::as_object), &mut policy) {
        for (key, value) in over {
            target.insert(key.clone(), value.clone());
        }
    }
    policy
}

pub fn simulate(supervisor: &str, agents: &[Value], providers: &[Value], policy: &Value, may_plan: &dyn Fn(&str) -> bool) -> Value {
    let none = HashSet::new();
    let head = best_supervisor(supervisor, agents, providers, policy, &none, may_plan).unwrap_or(Value::Null);
    let all = candidates(agents, providers, policy, &none, None);
    let keys =
        |tier: &str| all.iter().filter(|c| c["tier"] == tier).filter_map(|c| c["key"].as_str().map(str::to_string)).collect::<Vec<_>>();
    let (free, cheap) = (keys("free"), keys("cheap"));
    let has = |tier: &str| all.iter().any(|c| c["available"] == true && c["tier"] == tier);
    let fallback_model = truthy(&policy["manualFallback"]) && truthy(&policy["manualFallback"]["modelId"]);
    let after_free = if has("cheap") && truthy(&policy["fallbackToCheapForWorkers"]) {
        "worker-cheap"
    } else if fallback_model {
        "worker-fallback"
    } else {
        "worker-default"
    };
    let expect1 = if has("free") && truthy(&policy["preferFreeForWorkers"]) { "worker-free" } else { after_free };
    let enabled = truthy(&policy["enabled"]);

    let d1 = worker_route(supervisor, agents, providers, policy, None, &none);
    let no_free: HashSet<String> = free.iter().cloned().collect();
    let d2 = worker_route(supervisor, agents, providers, policy, None, &no_free);
    let no_cheap: HashSet<String> = free.iter().chain(cheap.iter()).cloned().collect();
    let d3 = worker_route(supervisor, agents, providers, policy, None, &no_cheap);
    let ready_fallback = manual_fallback(policy, agents, providers, &none, &[]).is_some();

    let normal = if free.is_empty() {
        "当前工作区未检测到免费模型，自动向下探测低成本便宜模型"
    } else {
        "检测到免费模型可用时，子 Agent 自动优先选用免费模型"
    };
    let passed1 = !enabled || d1["stage"] == expect1;
    let passed2 = !enabled || d2["stage"] == after_free;
    let passed3 = !enabled || !ready_fallback || d3["stage"] == "worker-fallback";
    json!({
        "supervisor": head,
        "scenarios": [
            {"id": "normal", "title": "工况 1 · 免费模型优先检查", "description": normal, "decision": d1, "passed": passed1},
            {"id": "no-free", "title": "工况 2 · 免费耗尽自动切便宜模型", "description": "模拟全部免费模型达到耗尽阈值，验证是否平滑切换至便宜模型", "decision": d2, "passed": passed2},
            {"id": "no-free-no-cheap", "title": "工况 3 · 免费与便宜全无 → 启用手工兜底模型", "description": "模拟免费与便宜模型全部不可用，验证是否精准触发手工设置的兜底模型", "decision": d3, "passed": passed3},
        ],
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn agent(id: &str, model: &str) -> Value {
        json!({"id": id, "kind": "cli", "displayName": id, "installed": true, "modelId": model})
    }

    #[test]
    fn rehearses_the_three_scenarios() {
        let policy = json!({"enabled": true, "preferFreeForWorkers": true, "fallbackToCheapForWorkers": true, "workerCliOnly": true, "manualFallback": null});
        let agents = vec![agent("claude", "acme-large"), agent("codex", "acme-small"), agent("gemini", "acme:free")];
        let report = simulate("claude", &agents, &[], &policy, &|_| true);
        let scenarios = report["scenarios"].as_array().unwrap();
        assert_eq!(scenarios.len(), 3);
        assert!(scenarios.iter().all(|s| s["passed"] == true), "{report:#}");
        assert_eq!(report["supervisor"]["stage"], "supervisor-flagship");
        let merged = effective_policy(&policy, &json!({"policy": {"enabled": false}}));
        assert_eq!((merged["enabled"].clone(), merged["preferFreeForWorkers"].clone()), (json!(false), json!(true)));
        assert_eq!(effective_policy(&policy, &json!(null)), policy);
    }
}
