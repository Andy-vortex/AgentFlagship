//! Model routing policy (queries-settings.ts `getModelRoutingPolicy`/`saveModelRoutingPolicy`) and
//! the routing pool and route choices of shared/model-routing.ts. A candidate is exhausted when a
//! request failed on it (the `exhausted` keys) or its agent's usage reached the policy's limits
//! (`isCandidateExhaustedByUsage`: `maxTokensPerModel`, or a live balance at or below
//! `exhaustedThresholdPercent`).

use std::cmp::Ordering;
use std::collections::HashSet;
use std::sync::LazyLock;

use regex::Regex;
use serde_json::{Map, Value, json};

use super::claude_stream::truthy;
use super::text::{js_head, js_trim, re};

pub const POLICY_KEY: &str = "model_routing_policy";

pub const DEFAULT_SUPERVISOR_SYSTEM_PROMPT: &str = "你是 AgentOffice 的高级技术管理者与首席架构师。请站在全局视角统筹需求分析、接口契约设计与模块文件边界划分，将清晰可执行的任务规范分派给下游执行子 Agent。严禁将对话回答、分析记录、方案总结或执行报告自动保存为工作区内的独立 .md/.txt 文档文件（除非用户明确指定创建文档路径）；所有答复与结论必须直接通过对话正文返回。";
pub const DEFAULT_WORKER_DISPATCH_PREFACE: &str = "[主控管理者派单指示] 你正在执行由皇冠主控拆解下发的工程子任务。请严守目标文件边界，先理清思路或定位根因再实施改动；完成时请用清晰、完整的中文 Markdown 说明你的分析结论、核心改动点与验证结果。严禁擅自新建 SUMMARY.md、REPORT.md、NOTES.md 等回答/总结类占位文档文件；但若用户明确要求制作或展示网页、HTML、SVG、组件或脚本等成品，必须在当前工作区实际保存对应的成品文件并在回复正文中附上完整可渲染代码块与文件路径。";

/// `Math.round`.
pub fn js_round(x: f64) -> f64 {
    (x + 0.5).floor()
}

/// A number as JavaScript prints it: whole numbers without a fraction.
pub fn js_number(x: f64) -> Value {
    if x.fract() == 0.0 && x.abs() < 9.0e15 { json!(x as i64) } else { json!(x) }
}

fn finite(value: Option<&Value>) -> Option<f64> {
    value.and_then(Value::as_f64).filter(|f| f.is_finite())
}

pub fn default_timeouts() -> Value {
    json!({"low": 15, "medium": 60, "high": 120, "total": 180})
}

/// `normalizePlanningTimeouts`.
pub fn normalize_timeouts(input: Option<&Value>) -> Value {
    let mut out = default_timeouts();
    for key in ["low", "medium", "high", "total"] {
        if let Some(v) = finite(input.and_then(|i| i.get(key))) {
            out[key] = js_number(js_round(v).clamp(1.0, 7200.0));
        }
    }
    out
}

pub fn default_policy() -> Map<String, Value> {
    let Value::Object(map) = json!({
        "enabled": true, "supervisorUseBestThinking": true, "preferFreeForWorkers": true, "fallbackToCheapForWorkers": true,
        "exhaustedThresholdPercent": 0, "maxTokensPerModel": 0, "workerCliOnly": true, "planningTimeoutSeconds": default_timeouts(),
        "workerTimeoutSeconds": 600, "workerConcurrency": 3, "approvedVerificationChecksByWorkspace": {},
        "supervisorSystemPrompt": DEFAULT_SUPERVISOR_SYSTEM_PROMPT, "workerDispatchPreface": DEFAULT_WORKER_DISPATCH_PREFACE,
        "manualFallback": null, "updatedAt": 0,
    }) else {
        unreachable!()
    };
    map
}

fn worker_timeout(v: f64) -> Value {
    if v <= 0.0 { json!(0) } else { js_number(js_round(v).clamp(30.0, 7200.0)) }
}

fn approved_checks(value: &Value) -> Value {
    let mut out = Map::new();
    for (workspace, checks) in value.as_object().into_iter().flatten() {
        let Some(checks) = checks.as_array() else { continue };
        if js_trim(workspace).is_empty() {
            continue;
        }
        let mut valid: Vec<&str> = Vec::new();
        for check in checks.iter().filter_map(Value::as_str) {
            if matches!(check, "test" | "typecheck" | "build") && !valid.contains(&check) {
                valid.push(check);
            }
        }
        if !valid.is_empty() {
            out.insert(workspace.clone(), json!(valid));
        }
    }
    Value::Object(out)
}

fn non_blank(value: Option<&Value>) -> Option<&str> {
    value.and_then(Value::as_str).filter(|s| !js_trim(s).is_empty())
}

/// `getModelRoutingPolicy` from the stored row (`None` when there is none).
pub fn read_policy(stored: Option<(&Value, i64)>) -> Value {
    let mut policy = default_policy();
    let Some((parsed, updated_at)) = stored else { return Value::Object(policy) };
    let empty = Map::new();
    let parsed = parsed.as_object().unwrap_or(&empty);
    for (key, value) in parsed {
        policy.insert(key.clone(), value.clone());
    }
    let defaults = default_policy();
    policy.insert("planningTimeoutSeconds".into(), normalize_timeouts(parsed.get("planningTimeoutSeconds")));
    let threshold = finite(parsed.get("exhaustedThresholdPercent")).map_or(json!(0), |v| js_number(v.clamp(0.0, 90.0)));
    policy.insert("exhaustedThresholdPercent".into(), threshold);
    let max_tokens = finite(parsed.get("maxTokensPerModel")).map_or(json!(0), |v| js_number(js_round(v).max(0.0)));
    policy.insert("maxTokensPerModel".into(), max_tokens);
    policy.insert("workerCliOnly".into(), json!(parsed.get("workerCliOnly").and_then(Value::as_bool).unwrap_or(true)));
    policy.insert("workerTimeoutSeconds".into(), finite(parsed.get("workerTimeoutSeconds")).map_or(json!(600), worker_timeout));
    let concurrency = finite(parsed.get("workerConcurrency")).map_or(json!(3), |v| js_number(js_round(v).clamp(1.0, 6.0)));
    policy.insert("workerConcurrency".into(), concurrency);
    let checks = parsed.get("approvedVerificationChecksByWorkspace").filter(|v| v.is_object()).map_or(json!({}), approved_checks);
    policy.insert("approvedVerificationChecksByWorkspace".into(), checks);
    for key in ["supervisorSystemPrompt", "workerDispatchPreface"] {
        let value = non_blank(parsed.get(key)).map_or_else(|| defaults[key].clone(), |s| json!(s));
        policy.insert(key.into(), value);
    }
    policy.insert("updatedAt".into(), json!(updated_at));
    Value::Object(policy)
}

/// `saveModelRoutingPolicy`: the next policy for `patch` over `current`.
pub fn apply_patch(current: &Value, patch: &Value, now: i64) -> Value {
    let mut next = current.as_object().cloned().unwrap_or_default();
    let present = |key: &str| patch.get(key).filter(|v| !v.is_null());
    for key in ["enabled", "supervisorUseBestThinking", "preferFreeForWorkers", "fallbackToCheapForWorkers"] {
        if let Some(v) = present(key) {
            next.insert(key.into(), json!(truthy(v)));
        }
    }
    if let Some(v) = finite(patch.get("exhaustedThresholdPercent")) {
        next.insert("exhaustedThresholdPercent".into(), js_number(js_round(v).clamp(0.0, 90.0)));
    }
    if let Some(v) = finite(patch.get("maxTokensPerModel")) {
        next.insert("maxTokensPerModel".into(), js_number(js_round(v).max(0.0)));
    }
    if let Some(v) = present("workerCliOnly") {
        next.insert("workerCliOnly".into(), json!(truthy(v)));
    }
    let timeouts = present("planningTimeoutSeconds").or_else(|| current.get("planningTimeoutSeconds"));
    next.insert("planningTimeoutSeconds".into(), normalize_timeouts(timeouts));
    if let Some(v) = finite(patch.get("workerTimeoutSeconds")) {
        next.insert("workerTimeoutSeconds".into(), worker_timeout(v));
    }
    if let Some(v) = finite(patch.get("workerConcurrency")) {
        next.insert("workerConcurrency".into(), js_number(js_round(v).clamp(1.0, 6.0)));
    }
    if patch.get("cliReviewByWorkspace").is_some() {
        let mut review = Map::new();
        for (workspace, enabled) in patch["cliReviewByWorkspace"].as_object().into_iter().flatten() {
            if std::path::Path::new(workspace).is_absolute() && *enabled == Value::Bool(true) {
                review.insert(workspace.clone(), json!(true));
            }
        }
        next.insert("cliReviewByWorkspace".into(), Value::Object(review));
    }
    if patch.get("approvedVerificationChecksByWorkspace").is_some() {
        next.insert("approvedVerificationChecksByWorkspace".into(), approved_checks(&patch["approvedVerificationChecksByWorkspace"]));
    }
    if let Some(model) = patch.get("supervisorPreferredModel").and_then(Value::as_str) {
        let model = js_trim(model);
        if model.is_empty() {
            next.remove("supervisorPreferredModel");
        } else {
            next.insert("supervisorPreferredModel".into(), json!(model));
        }
    }
    for key in ["supervisorSystemPrompt", "workerDispatchPreface"] {
        if let Some(text) = patch.get(key).and_then(Value::as_str) {
            let text = js_head(js_trim(text), 4000);
            let value = if text.is_empty() { default_policy()[key].clone() } else { json!(text) };
            next.insert(key.into(), value);
        }
    }
    if let Some(fallback) = patch.get("manualFallback") {
        next.insert("manualFallback".into(), fallback.clone());
    }
    next.insert("updatedAt".into(), json!(now));
    Value::Object(next)
}

/// The route's check of a PUT body's `manualFallback`: `Err((status, message, code))`.
/// `provider_exists` answers whether a provider id is configured.
pub fn check_manual_fallback(body: &Value, provider_exists: impl Fn(&str) -> bool) -> Result<(), (u16, &'static str, &'static str)> {
    let fallback = &body["manualFallback"];
    if !truthy(fallback) {
        return Ok(());
    }
    if non_blank(fallback.get("modelId")).is_none() {
        return Err((400, "手工兜底模型 ID 不能为空", "INVALID_MANUAL_FALLBACK"));
    }
    if fallback["targetKind"] == "api" && !fallback["providerId"].as_str().filter(|p| !p.is_empty()).is_some_and(&provider_exists) {
        return Err((404, "手工兜底关联的模型服务商不存在", "PROVIDER_NOT_FOUND"));
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// Model tiers and candidates

static FREE: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)(?:^|[:/_\-.])free(?:$|[:/_\-.])"));
static MINI_OR_FLASH: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)(?-u:\b)mini(?-u:\b)|nano|flash|haiku|lite|(?-u:\b)fast(?-u:\b)"));
static REASONING_MINI: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)(?:^|/)(o3|o4)-mini"));
// The JavaScript pattern has `grok-[34](?![^/]*(?:mini|fast))`; that alternative is checked by hand.
static FLAGSHIP: LazyLock<Regex> = LazyLock::new(|| {
    re(
        r"(?i)opus|claude-4|sonnet-4|claude-3-7|gpt-6|gpt-5|(?-u:\b)o[134](?:-|$)|deepseek-(?:reasoner|r1)|gemini.*pro|reasoning|think|(?-u:\b)sol(?-u:\b)|ultra|(?-u:\b)max(?-u:\b)",
    )
});
static GROK: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)grok-[34]"));
static GROK_SMALL: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)^[^/]*(?:mini|fast)"));
// `o3(?!-mini)` of the JavaScript pattern is checked by hand too.
static RANK_96: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)gpt-6|opus|claude-4|ultra"));
static O3: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)o3"));
static RANK_90: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)gpt-5|sonnet-4|grok-4|deepseek-(?:reasoner|r1)|reasoning|(?-u:\b)sol(?-u:\b)"));
static RANK_84: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)claude-3-7|o4-mini|o3-mini|gemini.*pro|grok-3"));
static CHEAP: LazyLock<Regex> = LazyLock::new(|| {
    re(
        r"(?i)flash|(?-u:\b)mini(?-u:\b)|nano|haiku|lite|turbo|small|(?-u:\b)fast(?-u:\b)|grok.*(?:mini|fast)|deepseek-(?:chat|v3)|qwen-(?:turbo|flash|plus)|glm-4-flash|(?-u:\b)[78]b(?-u:\b)|(?-u:\b)14b(?-u:\b)|hy4flash",
    )
});

fn any_match_not_followed(pattern: &Regex, text: &str, rejects: impl Fn(&str) -> bool) -> bool {
    pattern.find_iter(text).any(|m| !rejects(&text[m.end()..]))
}

/// `classifyModelTier`: (tier, thinking rank).
pub fn classify(model_id: &str) -> (&'static str, i64) {
    let lower = js_trim(model_id).to_lowercase();
    if FREE.is_match(&lower) {
        return ("free", 35);
    }
    let mini = MINI_OR_FLASH.is_match(&lower);
    let flagship = FLAGSHIP.is_match(&lower) || any_match_not_followed(&GROK, &lower, |rest| GROK_SMALL.is_match(rest));
    if REASONING_MINI.is_match(&lower) || (flagship && !mini) {
        let o3_full = any_match_not_followed(&O3, &lower, |rest| rest.starts_with("-mini"));
        let rank = if RANK_96.is_match(&lower) || o3_full {
            96
        } else if RANK_90.is_match(&lower) {
            90
        } else if RANK_84.is_match(&lower) {
            84
        } else {
            86
        };
        return ("flagship", rank);
    }
    if CHEAP.is_match(&lower) {
        return ("cheap", 52);
    }
    ("standard", 70)
}

/// A provider as routing sees it: no key, only whether one is configured.
pub fn has_credential(provider: &Value) -> bool {
    provider["isVerified"].as_bool().unwrap_or(false) || provider["hasKey"].as_bool().unwrap_or(false)
}

fn put(map: &mut Map<String, Value>, key: &str, value: Option<Value>) {
    if let Some(value) = value.filter(|v| !v.is_null()) {
        map.insert(key.into(), value);
    }
}

fn model_of(agent: &Value) -> String {
    let quota = agent["quota"]["modelId"].as_str().filter(|m| !m.is_empty());
    js_trim(quota.or_else(|| agent["modelId"].as_str()).unwrap_or_default()).to_string()
}

/// `isCandidateExhaustedByUsage`: the reason a candidate's usage exhausts it, if it does.
pub fn exhausted_by_usage(quota: &Value, policy: &Value) -> Option<String> {
    let max = finite(policy.get("maxTokensPerModel")).unwrap_or(0.0).max(0.0);
    let used = quota["usedTokens"].as_f64().unwrap_or(0.0);
    if max > 0.0 && used >= max {
        return Some(format!("已用 {} tokens，触及切流上限 ({})", js_number(used), js_number(max)));
    }
    let threshold = finite(policy.get("exhaustedThresholdPercent")).unwrap_or(0.0).max(0.0);
    let percent = finite(quota.get("remainingPercent"));
    if quota["source"] == "live-api" && threshold > 0.0 && percent.is_some_and(|p| p <= threshold) {
        return Some("实时服务商余额已触及耗尽阈值".into());
    }
    None
}

/// Whether the candidate a route names is exhausted (`buildRoutingCandidates(...).some(c =>
/// c.key === key && c.exhausted)` of the scheduler): such a route starts nothing.
pub fn route_exhausted(route: &Value, agents: &[Value], providers: &[Value], policy: &Value) -> bool {
    let key = format!(
        "{}:{}:{}",
        route["targetKind"].as_str().unwrap_or_default(),
        route["agentId"].as_str().unwrap_or_default(),
        route["modelId"].as_str().unwrap_or_default()
    );
    candidates(agents, providers, policy, &HashSet::new(), None).iter().any(|c| c["key"] == key.as_str() && c["exhausted"] == true)
}

/// `usedTokens` and `remainingPercent` of a candidate, and why its usage exhausts it.
fn usage_fields(c: &mut Map<String, Value>, quota: &Value, policy: &Value) -> Option<String> {
    c.insert("usedTokens".into(), quota.get("usedTokens").filter(|u| u.is_number()).cloned().unwrap_or(json!(0)));
    put(c, "remainingPercent", quota.get("remainingPercent").filter(|p| p.is_number()).cloned());
    exhausted_by_usage(quota, policy)
}

/// `buildRoutingCandidates`.
pub fn candidates(
    agents: &[Value],
    providers: &[Value],
    policy: &Value,
    exhausted: &HashSet<String>,
    allow_api_agent: Option<&str>,
) -> Vec<Value> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    let cli_only = policy["workerCliOnly"] != Value::Bool(false);
    for agent in agents {
        let kind = agent["kind"].as_str().unwrap_or_default();
        let id = agent["id"].as_str().unwrap_or_default();
        if cli_only && kind != "cli" && Some(id) != allow_api_agent {
            continue;
        }
        let model = model_of(agent);
        if model.is_empty() {
            continue;
        }
        let key = format!("{kind}:{id}:{model}");
        if !seen.insert(key.clone()) {
            continue;
        }
        let (tier, rank) = classify(&model);
        let failed = exhausted.contains(&key);
        let installed = agent["installed"].as_bool().unwrap_or(false);
        let provider_name = agent["providerId"].as_str().and_then(|p| providers.iter().find(|x| x["id"] == p)).map(|p| p["name"].clone());
        let mut c = Map::new();
        c.insert("key".into(), json!(key));
        c.insert("targetKind".into(), json!(kind));
        c.insert("agentId".into(), json!(id));
        c.insert("agentName".into(), agent["displayName"].clone());
        put(&mut c, "providerId", agent.get("providerId").cloned());
        put(&mut c, "providerName", provider_name);
        c.insert("modelId".into(), json!(model));
        c.insert("tier".into(), json!(tier));
        c.insert("thinkingRank".into(), json!(rank));
        let usage = exhausted_by_usage(&agent["quota"], policy);
        let exhausted = failed || usage.is_some();
        c.insert("available".into(), json!(installed && !exhausted));
        c.insert("exhausted".into(), json!(exhausted));
        usage_fields(&mut c, &agent["quota"], policy);
        let reason = if !installed {
            Some("当前工具未安装或服务商不可用".to_string())
        } else if failed {
            Some("运行时请求失败或触发限流熔断".to_string())
        } else {
            usage
        };
        put(&mut c, "reason", reason.map(|r| json!(r)));
        out.push(Value::Object(c));
    }
    if !cli_only {
        let api_agents: Vec<&Value> = agents.iter().filter(|a| a["kind"] == "api").collect();
        for provider in providers.iter().filter(|p| has_credential(p)) {
            let pid = provider["id"].as_str().unwrap_or_default();
            let mut models: Vec<String> = Vec::new();
            let listed = provider["models"].as_array().into_iter().flatten().chain(provider.get("selectedModel"));
            for model in listed.filter_map(Value::as_str).filter(|m| !js_trim(m).is_empty()) {
                if !models.iter().any(|m| m == model) {
                    models.push(model.to_string());
                }
            }
            let bound = api_agents.iter().find(|a| a["providerId"] == pid);
            for model in models {
                let target = bound.and_then(|a| a["id"].as_str()).map_or_else(|| format!("provider_{pid}"), str::to_string);
                let key = format!("api:{target}:{model}");
                if !seen.insert(key.clone()) {
                    continue;
                }
                let (tier, rank) = classify(&model);
                let failed = exhausted.contains(&key) || exhausted.contains(&format!("api:provider_{pid}:{model}"));
                let mut c = Map::new();
                c.insert("key".into(), json!(key));
                c.insert("targetKind".into(), json!("api"));
                c.insert("agentId".into(), json!(target));
                c.insert("agentName".into(), bound.map_or_else(|| provider["name"].clone(), |a| a["displayName"].clone()));
                c.insert("providerId".into(), json!(pid));
                c.insert("providerName".into(), provider["name"].clone());
                c.insert("modelId".into(), json!(model));
                c.insert("tier".into(), json!(tier));
                c.insert("thinkingRank".into(), json!(rank));
                let quota = bound.map_or(&Value::Null, |a| &a["quota"]);
                let usage = exhausted_by_usage(quota, policy);
                let exhausted = failed || usage.is_some();
                c.insert("available".into(), json!(!exhausted));
                c.insert("exhausted".into(), json!(exhausted));
                usage_fields(&mut c, quota, policy);
                let reason = if failed { Some("接口调用失败或限流熔断".to_string()) } else { usage };
                put(&mut c, "reason", reason.map(|r| json!(r)));
                out.push(Value::Object(c));
            }
        }
    }
    out
}

/// Whether models are chosen by cost at all; otherwise each member keeps its own.
pub fn enabled(policy: &Value) -> bool {
    truthy(&policy["enabled"])
}

fn decision(stage: &str, c: &Value, trail: Vec<String>, reason: String) -> Value {
    let mut d = Map::new();
    d.insert("stage".into(), json!(stage));
    d.insert("tier".into(), c["tier"].clone());
    d.insert("targetKind".into(), c["targetKind"].clone());
    d.insert("agentId".into(), c["agentId"].clone());
    d.insert("agentName".into(), c["agentName"].clone());
    put(&mut d, "providerId", c.get("providerId").cloned());
    d.insert("modelId".into(), c["modelId"].clone());
    d.insert("fallbackTrail".into(), json!(trail));
    d.insert("reason".into(), json!(reason));
    Value::Object(d)
}

/// A decision for an agent with no candidate entry.
fn agent_decision(stage: &str, agent: Option<&Value>, default_id: &str, default_name: &str, trail: Vec<String>, reason: &str) -> Value {
    let model = agent.map(model_of).filter(|m| !m.is_empty()).unwrap_or_else(|| "default-model".into());
    let c = json!({
        "tier": classify(&model).0, "targetKind": agent.map_or(json!("cli"), |a| a["kind"].clone()),
        "agentId": agent.map_or(json!(default_id), |a| a["id"].clone()),
        "agentName": agent.map_or(json!(default_name), |a| a["displayName"].clone()),
        "providerId": agent.and_then(|a| a.get("providerId").cloned()).unwrap_or(Value::Null), "modelId": model,
    });
    decision(stage, &c, trail, reason.into())
}

fn rank(c: &Value) -> i64 {
    c["thinkingRank"].as_i64().unwrap_or(0)
}

/// `selectBestSupervisorCandidate`, among those who `may_plan` (`supervise::planners`).
pub fn best_supervisor(
    supervisor: &str,
    agents: &[Value],
    providers: &[Value],
    policy: &Value,
    exhausted: &HashSet<String>,
    may_plan: &dyn Fn(&str) -> bool,
) -> Option<Value> {
    let may = |c: &Value| c["available"] == true && may_plan(c["agentId"].as_str().unwrap_or_default());
    let usable: Vec<Value> = candidates(agents, providers, policy, exhausted, Some(supervisor)).into_iter().filter(may).collect();
    if usable.is_empty() {
        let sup = agents.iter().find(|a| a["id"] == supervisor).filter(|_| may_plan(supervisor))?;
        return Some(agent_decision("supervisor-flagship", Some(sup), supervisor, supervisor, vec![], "使用当前主控默认模型进行项目规划"));
    }
    if let Some(pref) = non_blank(policy.get("supervisorPreferredModel")).map(|p| js_trim(p).to_lowercase()) {
        let same = |c: &&Value| c["modelId"].as_str().unwrap_or_default().to_lowercase() == pref;
        let found = usable.iter().find(same).cloned().or_else(|| {
            let mut wide = policy.clone();
            wide["workerCliOnly"] = json!(false);
            candidates(agents, providers, &wide, exhausted, Some(supervisor)).into_iter().filter(may).find(|c| same(&c))
        });
        if let Some(c) = found {
            let reason = format!("主控已匹配指定高阶思考模型 {}", c["modelId"].as_str().unwrap_or_default());
            return Some(decision("supervisor-flagship", &c, vec![], reason));
        }
    }
    let mut sorted = usable;
    sorted.sort_by(|a, b| {
        rank(b)
            .cmp(&rank(a))
            .then_with(|| (b["agentId"] == supervisor).cmp(&(a["agentId"] == supervisor)))
            .then_with(|| (b["targetKind"] == "cli").cmp(&(a["targetKind"] == "cli")))
    });
    let best = &sorted[0];
    let reason = format!(
        "主控锁定当前池中最强思考模型 {}（能力分 {}），将先完整拆解设计再派发子任务",
        best["modelId"].as_str().unwrap_or_default(),
        rank(best)
    );
    Some(decision("supervisor-flagship", best, vec![], reason))
}

/// `resolveManualFallbackDecision`.
pub(super) fn manual_fallback(
    policy: &Value,
    agents: &[Value],
    providers: &[Value],
    exhausted: &HashSet<String>,
    trail: &[String],
) -> Option<Value> {
    let fb = &policy["manualFallback"];
    let model = js_trim(non_blank(fb.get("modelId"))?).to_string();
    let label = non_blank(fb.get("label")).map(|l| js_trim(l).to_string());
    let mut trail = trail.to_vec();
    match fb["targetKind"].as_str() {
        Some("api") if truthy(&fb["providerId"]) => {
            let provider = providers.iter().find(|p| p["id"] == fb["providerId"]).filter(|p| has_credential(p))?;
            let pname = provider["name"].as_str().unwrap_or_default();
            let linked = agents.iter().find(|a| a["kind"] == "api" && a["providerId"] == provider["id"]);
            let agent_id = linked
                .and_then(|a| a["id"].as_str())
                .map_or_else(|| format!("fallback_{}", provider["id"].as_str().unwrap_or_default()), str::to_string);
            if exhausted.contains(&format!("api:{agent_id}:{model}")) {
                return None;
            }
            let name = label
                .or_else(|| linked.and_then(|a| a["displayName"].as_str()).filter(|n| !n.is_empty()).map(str::to_string))
                .unwrap_or_else(|| format!("{pname} (兜底)"));
            trail.push(format!("启用手工兜底模型：{pname} / {model}"));
            let c = json!({"tier": classify(&model).0, "targetKind": "api", "agentId": agent_id, "agentName": name, "providerId": provider["id"], "modelId": model});
            Some(decision("worker-fallback", &c, trail, format!("免费与便宜模型均不可用，已切换至手工兜底模型 {model}")))
        }
        Some("cli") if truthy(&fb["agentId"]) => {
            let agent = agents.iter().find(|a| a["id"] == fb["agentId"] && a["installed"] == true)?;
            let id = agent["id"].as_str().unwrap_or_default();
            if exhausted.contains(&format!("cli:{id}:{model}")) {
                return None;
            }
            let display = agent["displayName"].as_str().unwrap_or_default();
            let name = label.unwrap_or_else(|| format!("{display} (兜底)"));
            trail.push(format!("启用手工兜底模型：{display} / {model}"));
            let c = json!({"tier": classify(&model).0, "targetKind": "cli", "agentId": id, "agentName": name, "modelId": model});
            Some(decision("worker-fallback", &c, trail, format!("免费与便宜模型均不可用，已切换至手工兜底 CLI 模型 {model}")))
        }
        _ => None,
    }
}

/// `selectWorkerRouteCandidate`.
pub fn worker_route(
    supervisor: &str,
    agents: &[Value],
    providers: &[Value],
    policy: &Value,
    preferred: Option<&str>,
    exhausted: &HashSet<String>,
) -> Value {
    let find_preferred = || preferred.and_then(|p| agents.iter().find(|a| a["id"] == p));
    if !truthy(&policy["enabled"]) {
        let agent = find_preferred()
            .or_else(|| agents.iter().find(|a| a["installed"] == true && a["id"] != supervisor))
            .or_else(|| agents.iter().find(|a| a["installed"] == true))
            .or_else(|| agents.first());
        return agent_decision(
            "worker-default",
            agent,
            "claude",
            "Claude Code",
            vec!["已关闭分层成本路由，按默认绑定执行".into()],
            "分层路由未开启，沿用智能体默认配置",
        );
    }
    let all = candidates(agents, providers, policy, exhausted, None);
    let order = |list: Vec<Value>| -> Vec<Value> {
        let mut list = list;
        list.sort_by(|a, b| {
            let pref = |c: &Value| preferred.is_some_and(|p| c["agentId"] == p);
            pref(b)
                .cmp(&pref(a))
                .then_with(|| (b["agentId"] != supervisor).cmp(&(a["agentId"] != supervisor)))
                .then_with(|| (b["targetKind"] == "cli").cmp(&(a["targetKind"] == "cli")))
                // Lower usage first, spreading work over the members (`usedTokens` ascending).
                .then_with(|| {
                    let used = |c: &Value| c["usedTokens"].as_f64().unwrap_or(0.0);
                    used(a).partial_cmp(&used(b)).unwrap_or(Ordering::Equal)
                })
        });
        list
    };
    let available =
        |tier: Option<&str>| order(all.iter().filter(|c| c["available"] == true && tier.is_none_or(|t| c["tier"] == t)).cloned().collect());
    let mut trail: Vec<String> = Vec::new();
    for (flag, tier, stage, missing) in [
        ("preferFreeForWorkers", "free", "worker-free", "未检测到可用免费模型（或已触发切流/失败）"),
        ("fallbackToCheapForWorkers", "cheap", "worker-cheap", "未检测到可用便宜经济模型（或已触发切流/失败）"),
    ] {
        if !truthy(&policy[flag]) {
            continue;
        }
        if let Some(chosen) = available(Some(tier)).into_iter().next() {
            let (name, model) = (chosen["agentName"].as_str().unwrap_or_default(), chosen["modelId"].as_str().unwrap_or_default());
            let (line, reason) = if tier == "free" {
                (format!("命中免费模型池：{name} ({model})"), format!("优先使用免费模型 {model}（由 {name} 执行）"))
            } else {
                (format!("已自动降级为便宜经济模型：{name} ({model})"), format!("已自动降级使用低成本便宜模型 {model} 执行子任务"))
            };
            trail.push(line);
            let mut d = decision(stage, &chosen, trail, reason);
            d["tier"] = json!(tier);
            return d;
        }
        trail.push(missing.into());
    }
    if let Some(d) = manual_fallback(policy, agents, providers, exhausted, &trail) {
        return d;
    }
    trail.push("未配置或不可达的手工兜底模型，回退到常规默认模型".into());
    let mut pool = available(None);
    // A stable sort by rank alone keeps the preference order among equal ranks, as in JavaScript.
    pool.sort_by_key(rank);
    if let Some(chosen) = pool.first() {
        let model = chosen["modelId"].as_str().unwrap_or_default();
        trail.push(format!("保底启用常规模型 {model}"));
        return decision("worker-default", chosen, trail, format!("未配置手工兜底，暂由常规模型 {model} 执行"));
    }
    let agent = find_preferred().or_else(|| agents.iter().find(|a| a["id"] != supervisor)).or_else(|| agents.first());
    let model = agent.map(model_of).filter(|m| !m.is_empty()).unwrap_or_else(|| "default-model".into());
    trail.push(format!("无其他可用路由，保留目标成员 {model}"));
    agent_decision("worker-default", agent, supervisor, supervisor, trail, "当前无其他可用模型候选，保留原定成员执行")
}

/// `summarizeRoutingPool`; `may_plan` as in [`best_supervisor`].
pub fn pool(supervisor: &str, agents: &[Value], providers: &[Value], policy: &Value, may_plan: &dyn Fn(&str) -> bool) -> Value {
    let none = HashSet::new();
    let all = candidates(agents, providers, policy, &none, None);
    let tier = |names: &[&str]| -> Vec<Value> { all.iter().filter(|c| names.iter().any(|n| c["tier"] == *n)).cloned().collect() };
    let mut flagship = tier(&["flagship", "standard"]);
    flagship.sort_by(|a, b| rank(b).partial_cmp(&rank(a)).unwrap_or(Ordering::Equal));
    let fb = &policy["manualFallback"];
    let configured = truthy(fb) && non_blank(fb.get("modelId")).is_some();
    let manual = manual_fallback(policy, agents, providers, &none, &[]);
    let summary = match (&manual, configured) {
        (Some(d), true) => {
            format!("{} · {}（已就绪）", d["agentName"].as_str().unwrap_or_default(), d["modelId"].as_str().unwrap_or_default())
        }
        (None, true) => format!("{}（目标服务商或 CLI 暂未就绪）", fb["modelId"].as_str().unwrap_or_default()),
        _ => "尚未设置手工兜底模型".into(),
    };
    json!({
        "supervisorBest": best_supervisor(supervisor, agents, providers, policy, &none, may_plan),
        "freeCandidates": tier(&["free"]), "cheapCandidates": tier(&["cheap"]), "flagshipCandidates": flagship,
        "manualFallbackConfigured": configured, "manualFallbackReady": manual.is_some(), "manualFallbackSummary": summary,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tiers_follow_the_typescript_rules() {
        // Figures from the TypeScript function for the same synthetic names.
        for (model, tier, rank) in [
            ("lab/x:free", "free", 35),
            ("x-ultra", "flagship", 96),
            ("x-reasoning", "flagship", 90),
            ("x-reasoning-lite", "cheap", 52),
            ("x-think", "flagship", 86),
            ("x-14b", "cheap", 52),
            ("plain-model", "standard", 70),
            ("x-small", "cheap", 52),
            ("x-max-fast", "cheap", 52),
        ] {
            assert_eq!(classify(model), (tier, rank), "{model}");
        }
    }

    #[test]
    fn policy_reads_and_patches_like_the_typescript_kernel() {
        let stored = json!({"workerConcurrency": 9.4, "exhaustedThresholdPercent": 12.5, "extra": 1, "supervisorSystemPrompt": "  "});
        let policy = read_policy(Some((&stored, 7)));
        assert_eq!(policy["workerConcurrency"], json!(6));
        assert_eq!(policy["exhaustedThresholdPercent"], json!(12.5));
        assert_eq!(policy["supervisorSystemPrompt"], json!(DEFAULT_SUPERVISOR_SYSTEM_PROMPT));
        assert_eq!(policy["updatedAt"], json!(7));
        assert_eq!(policy.as_object().unwrap().keys().next_back().map(String::as_str), Some("extra"));
        let patch = json!({"enabled": false, "workerTimeoutSeconds": 10, "cliReviewByWorkspace": {"rel": true, "/abs": true, "/no": 1},
                           "approvedVerificationChecksByWorkspace": {"/w": ["test", "test", "lint"], " ": ["build"]}, "planningTimeoutSeconds": {"low": 0}});
        let next = apply_patch(&policy, &patch, 99);
        assert_eq!(next["enabled"], json!(false));
        assert_eq!(next["workerTimeoutSeconds"], json!(30));
        assert_eq!(next["approvedVerificationChecksByWorkspace"], json!({"/w": ["test"]}));
        assert_eq!(next["planningTimeoutSeconds"], json!({"low": 1, "medium": 60, "high": 120, "total": 180}));
        assert_eq!(next["updatedAt"], json!(99));
        if cfg!(unix) {
            assert_eq!(next["cliReviewByWorkspace"], json!({"/abs": true}));
        }
    }

    #[test]
    fn manual_fallback_checks_match_the_route() {
        let ok = |_: &str| true;
        assert_eq!(check_manual_fallback(&json!({"manualFallback": null}), ok), Ok(()));
        assert_eq!(check_manual_fallback(&json!({"manualFallback": {"targetKind": "cli", "modelId": " "}}), ok).unwrap_err().0, 400);
        assert_eq!(
            check_manual_fallback(&json!({"manualFallback": {"targetKind": "api", "providerId": "p", "modelId": "m"}}), |_| false)
                .unwrap_err()
                .0,
            404
        );
    }

    #[test]
    fn routes_pick_supervisor_and_worker_models() {
        let agents = [
            json!({"id": "claude", "displayName": "Claude Code", "kind": "cli", "installed": true, "modelId": "x-ultra"}),
            json!({"id": "codex", "displayName": "Codex", "kind": "cli", "installed": true, "modelId": "x-small"}),
        ];
        let policy = read_policy(None);
        let none = HashSet::new();
        let best = best_supervisor("claude", &agents, &[], &policy, &none, &|_| true).unwrap();
        assert_eq!((best["agentId"].as_str(), best["modelId"].as_str()), (Some("claude"), Some("x-ultra")));
        let worker = worker_route("claude", &agents, &[], &policy, None, &none);
        assert_eq!((worker["stage"].as_str(), worker["agentId"].as_str()), (Some("worker-cheap"), Some("codex")));
        let mut off = policy.clone();
        off["enabled"] = json!(false);
        let worker = worker_route("claude", &agents, &[], &off, Some("codex"), &none);
        assert_eq!(worker["stage"], json!("worker-default"));
        assert_eq!(worker["reason"], json!("分层路由未开启，沿用智能体默认配置"));
        let summary = pool("claude", &agents, &[], &policy, &|_| true);
        assert_eq!(summary["manualFallbackSummary"], json!("尚未设置手工兜底模型"));
        assert_eq!(summary["cheapCandidates"].as_array().unwrap().len(), 1);
    }

    fn cli(id: &str, model: &str, quota: Value) -> Value {
        json!({"id": id, "kind": "cli", "displayName": id, "installed": true, "modelId": model, "quota": quota})
    }

    #[test]
    fn usage_limits_exhaust_candidates_like_the_typescript_kernel() {
        let policy = json!({"enabled": true, "preferFreeForWorkers": true, "fallbackToCheapForWorkers": true, "workerCliOnly": true,
            "maxTokensPerModel": 1000, "exhaustedThresholdPercent": 20});
        let agents = vec![
            cli("claude", "acme-large", json!({"modelId": "acme-large", "usedTokens": 10, "source": "cli-config"})),
            cli("codex", "o4-mini", json!({"modelId": "o4-mini", "usedTokens": 5000, "source": "pty-parsed"})),
            cli("gemini", "acme-small", json!({"modelId": "acme-small", "usedTokens": 1, "remainingPercent": 12.5, "source": "live-api"})),
            cli("qwen", "qwen-turbo", json!({"modelId": "qwen-turbo", "usedTokens": 900, "remainingPercent": 50, "source": "live-api"})),
        ];
        let all = candidates(&agents, &[], &policy, &HashSet::new(), None);
        let by = |id: &str| all.iter().find(|c| c["agentId"] == id).unwrap().clone();
        let codex = by("codex");
        assert_eq!(
            (codex["exhausted"].clone(), codex["available"].clone(), codex["usedTokens"].clone()),
            (json!(true), json!(false), json!(5000))
        );
        assert_eq!(codex["reason"], "已用 5000 tokens，触及切流上限 (1000)");
        let gemini = by("gemini");
        assert_eq!((gemini["exhausted"].clone(), gemini["remainingPercent"].clone()), (json!(true), json!(12.5)));
        assert_eq!(gemini["reason"], "实时服务商余额已触及耗尽阈值");
        let qwen = by("qwen");
        assert_eq!((qwen["exhausted"].clone(), qwen["usedTokens"].clone(), qwen.get("reason")), (json!(false), json!(900), None));
        // The cheap tier skips both exhausted members.
        let route = worker_route("claude", &agents, &[], &policy, None, &HashSet::new());
        assert_eq!((route["stage"].as_str(), route["agentId"].as_str()), (Some("worker-cheap"), Some("qwen")));
        // A threshold only counts for a live balance; no limit means no usage exhaustion.
        let open = json!({"enabled": true, "workerCliOnly": true});
        assert!(candidates(&agents, &[], &open, &HashSet::new(), None).iter().all(|c| c["exhausted"] == false));
        assert_eq!(exhausted_by_usage(&json!({"remainingPercent": 1, "source": "rate-limit-header"}), &policy), None);
        assert_eq!(exhausted_by_usage(&Value::Null, &policy), None);
    }

    #[test]
    fn a_route_to_an_exhausted_candidate_is_recognised() {
        let policy = json!({"enabled": false, "workerCliOnly": true, "maxTokensPerModel": 1000});
        let agents = vec![cli("codex", "o4-mini", json!({"modelId": "o4-mini", "usedTokens": 5000, "source": "pty-parsed"}))];
        // With routing off the scheduler still routes to the member; its usage exhausts it.
        let route = worker_route("claude", &agents, &[], &policy, Some("codex"), &HashSet::new());
        assert_eq!(route["agentId"], "codex");
        assert!(route_exhausted(&route, &agents, &[], &policy));
        let open = json!({"enabled": false, "workerCliOnly": true, "maxTokensPerModel": 0});
        assert!(!route_exhausted(&route, &agents, &[], &open));
        assert!(!route_exhausted(&json!({"targetKind": "cli", "agentId": "gemini", "modelId": "x"}), &agents, &[], &policy));
    }

    #[test]
    fn lower_usage_wins_among_equal_candidates() {
        let policy = json!({"enabled": true, "preferFreeForWorkers": false, "fallbackToCheapForWorkers": true, "workerCliOnly": true});
        let agents = vec![
            cli("claude", "acme-large", json!({"modelId": "acme-large", "usedTokens": 0, "source": "cli-config"})),
            cli("codex", "x-mini", json!({"modelId": "x-mini", "usedTokens": 700, "source": "cli-config"})),
            cli("gemini", "y-mini", json!({"modelId": "y-mini", "usedTokens": 30, "source": "cli-config"})),
        ];
        assert_eq!(worker_route("claude", &agents, &[], &policy, None, &HashSet::new())["agentId"], "gemini");
        assert_eq!(
            worker_route("claude", &agents, &[], &policy, Some("codex"), &HashSet::new())["agentId"],
            "codex",
            "the preferred member first"
        );
        // The quota's model names the candidate, as `agent.quota?.modelId || agent.modelId`.
        let overridden = vec![cli("codex", "stale", json!({"modelId": "fresh-mini", "source": "pty-parsed"}))];
        assert_eq!(candidates(&overridden, &[], &policy, &HashSet::new(), None)[0]["key"], "cli:codex:fresh-mini");
    }

    // dispatch-advice.test.ts: the recommendation thresholds now that usage is metered.
    mod dispatch_advice {
        use super::super::super::teams::{preview_dispatch, resolve};
        use serde_json::{Value, json};

        fn agent(id: &str) -> Value {
            json!({"id": id, "installed": true, "kind": "cli", "status": "IDLE", "executablePath": "/fixture"})
        }
        fn profile(member: &str, first: i64, tasks: i64) -> Value {
            json!({"member": member, "first": first, "tasks": tasks, "role": "implement", "returned": first, "retried": 0, "timed": 0, "medianMs": null})
        }
        fn task() -> Value {
            json!({"id": "api", "agentId": "codex", "targetFiles": ["a"], "title": "api", "role": "implement", "executionSpec": "write a", "writeScope": ["a"]})
        }
        fn members() -> Vec<Value> {
            vec![agent("codex"), agent("gemini")]
        }
        fn propose(rows: &[Value]) -> Value {
            preview_dispatch(&["current".into()], &[task()], &members(), rows)
        }
        fn accept() -> Value {
            json!({"taskId": "api", "action": "accept", "member": "codex"})
        }

        #[test]
        fn five_tasks_and_80_percent_are_the_floor_and_other_roles_do_not_count() {
            assert!(propose(&[profile("codex", 4, 4)])["hints"][0].get("suggested").is_none());
            assert!(propose(&[profile("codex", 3, 5)])["hints"][0].get("suggested").is_none());
            let mut docs = profile("gemini", 5, 5);
            docs["role"] = json!("docs");
            assert_eq!(propose(&[profile("codex", 4, 5), docs])["hints"][0]["suggested"], "codex");
            let mut untagged = task();
            untagged.as_object_mut().unwrap().remove("role");
            assert!(preview_dispatch(&[], &[untagged], &members(), &[profile("codex", 5, 5)])["hints"][0].get("suggested").is_none());
        }

        #[test]
        fn a_tie_or_a_lead_under_10_points_is_not_recommended_and_exactly_10_is() {
            for first in [19, 20] {
                assert!(propose(&[profile("codex", 5, 5), profile("gemini", first, 20)])["hints"][0].get("suggested").is_none(), "{first}");
            }
            assert_eq!(propose(&[profile("codex", 5, 5), profile("gemini", 9, 10)])["hints"][0]["suggested"], "codex");
        }

        #[test]
        fn supervisor_busy_unadapted_non_cli_and_exhausted_members_are_left_out() {
            for patch in [
                json!({"isSupervisor": true}),
                json!({"installed": false}),
                json!({"status": "BUSY"}),
                json!({"executablePath": ""}),
                json!({"kind": "api"}),
                json!({"quota": {"remainingTokens": 0}}),
                json!({"quota": {"remainingPercent": 0}}),
                json!({"id": "unknown"}),
            ] {
                let mut a = agent("codex");
                for (k, v) in patch.as_object().unwrap() {
                    a[k] = v.clone();
                }
                let id = a["id"].as_str().unwrap().to_string();
                assert_eq!(preview_dispatch(&[], &[task()], &[a], &[profile(&id, 5, 5)])["hints"][0]["candidates"], json!([]), "{patch}");
            }
        }

        #[test]
        fn changed_evidence_project_or_candidates_invalidate_an_old_choice() {
            let p = propose(&[profile("codex", 5, 5)]);
            for updated in [
                propose(&[profile("codex", 4, 5)]),
                preview_dispatch(&["other".into()], &[task()], &members(), &[profile("codex", 5, 5)]),
                preview_dispatch(&["current".into()], &[task()], &members()[..1], &[profile("codex", 5, 5)]),
            ] {
                let err = resolve(&updated, &json!({"stamp": p["stamp"], "choices": [accept()]})).unwrap_err();
                assert!(err.contains("变化"), "{err}");
            }
        }

        #[test]
        fn only_valid_choices_are_taken() {
            let mut second = task();
            second["id"] = json!("b");
            let p = preview_dispatch(&[], &[task(), second], &members(), &[profile("codex", 5, 5)]);
            let run = |choices: Vec<Value>| resolve(&p, &json!({"stamp": p["stamp"], "choices": choices}));
            for patch in [
                json!({"taskId": "none"}),
                json!({"member": "gemini"}),
                json!({"action": "change", "member": "claude"}),
                json!({"action": "change"}),
                json!({"action": "decline"}),
                json!({"action": "invalid"}),
            ] {
                let mut choice = accept();
                for (k, v) in patch.as_object().unwrap() {
                    choice[k] = v.clone();
                }
                assert!(run(vec![choice]).is_err(), "{patch}");
            }
            assert!(run(vec![accept(), accept()]).is_err());
            assert!(run(vec![]).is_err());
            assert!(run(vec![json!({"taskId": "api", "action": "decline"})]).unwrap()[0].get("member").is_none());
            assert_eq!(run(vec![json!({"taskId": "api", "action": "change", "member": "gemini"})]).unwrap()[0]["member"], "gemini");
        }
    }

    // TS: planning-approval.test.ts — 规划仅修复一次，保留跨阶段依赖、全部任务和诊断
    #[test]
    fn default_planning_timeouts_match_four_tiers() {
        let expected = json!({"low": 15, "medium": 60, "high": 120, "total": 180});
        assert_eq!(default_timeouts(), expected);
        assert_eq!(default_policy()["planningTimeoutSeconds"], expected);
    }
}
