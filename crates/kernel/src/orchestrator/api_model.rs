//! API planners and reviewers: which provider and model an API agent uses (ops-planning.ts,
//! `getBatchReviewModel` of ops-scheduling.ts) and one model call through `providers::call`, the
//! kernel's only path to a model provider, with its retry and time-limit policy (audit P1-14).
//!
//! Differences from `ProviderRouter.generateResponse`: the answer is not streamed (the plan card
//! and the terminal show it once it is complete), attachments are not sent, the providers'
//! extended-thinking options are not set, and an answer cut off by the output limit is a failure
//! instead of being parsed as if complete (open-questions.md).

use std::time::Duration;

use regex::Regex;
use rusqlite::Connection;
use serde_json::Value;

use super::budget::{Budget, Planned, TotalLimitReached};
use super::planner::Stream;
use super::routing::DEFAULT_SUPERVISOR_SYSTEM_PROMPT;
use super::text::js_trim;
use crate::error::ApiResult;
use crate::provider_retry::{Finish, GiveUp, Policy};
use crate::providers::call::{self, CallError, ChatRequest, Kind};
use crate::repo;
use crate::secret::SecretBox;

/// Output limit of a planning or review answer.
const MAX_OUTPUT_TOKENS: u32 = 8192;

/// A provider and model an API agent calls, with the opened key (never logged or sent elsewhere).
#[derive(Clone)]
pub struct ApiTarget {
    pub agent_id: String,
    /// The provider the call goes to (for its unit rate, `AF_UNIT_PRICES`).
    pub provider_id: String,
    pub kind: Kind,
    pub base_url: String,
    pub api_key: String,
    pub model: String,
    /// `lockModelId`: a route's explicit model is used as is.
    pub lock: bool,
    pub models: Vec<String>,
    /// The custom agent's own system prompt, if it has one.
    pub system: Option<String>,
}

impl std::fmt::Debug for ApiTarget {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ApiTarget").field("agent_id", &self.agent_id).field("model", &self.model).finish_non_exhaustive()
    }
}

fn text<'a>(v: Option<&'a Value>, key: &str) -> Option<&'a str> {
    v.and_then(|v| v[key].as_str()).filter(|s| !s.is_empty())
}

fn target(
    conn: &Connection,
    secrets: &SecretBox,
    agent_id: &str,
    provider_id: Option<String>,
    model: impl FnOnce(&Value) -> Option<String>,
    lock: bool,
    custom: Option<&Value>,
) -> ApiResult<Option<ApiTarget>> {
    let Some(provider_id) = provider_id else { return Ok(None) };
    let Some(provider) = repo::provider_with_key(conn, secrets, &provider_id)? else { return Ok(None) };
    let api_key = provider["apiKey"].as_str().unwrap_or_default().to_string();
    let Some(model) = model(&provider).filter(|_| !api_key.is_empty()) else { return Ok(None) };
    Ok(Some(ApiTarget {
        agent_id: agent_id.to_string(),
        provider_id: provider_id.clone(),
        kind: Kind::of(provider["type"].as_str().unwrap_or_default()),
        base_url: provider["baseUrl"].as_str().unwrap_or_default().to_string(),
        api_key,
        model,
        lock,
        models: provider["models"].as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_string).collect(),
        system: text(custom, "systemPrompt").map(str::to_string),
    }))
}

/// The API planner of `buildPlanDraft`: the route's API agent, else an API supervisor.
pub fn planner_target(
    conn: &Connection,
    secrets: &SecretBox,
    route: Option<&Value>,
    supervisor: Option<&Value>,
) -> ApiResult<Option<ApiTarget>> {
    let routed = route.filter(|r| r["targetKind"] == "api");
    let agent_id = match routed {
        Some(r) => text(Some(r), "agentId"),
        None => text(supervisor, "id"),
    };
    let custom = match agent_id {
        Some(id) => repo::get_custom_agent(conn, id)?,
        None => None,
    };
    let provider_id =
        text(route, "providerId").or(text(custom.as_ref(), "providerId")).or(text(supervisor, "providerId")).map(str::to_string);
    let route_model = text(route, "modelId").map(str::to_string);
    let lock = route_model.is_some();
    let custom_model = text(custom.as_ref(), "modelId").map(str::to_string);
    let model =
        |p: &Value| Some(route_model.or(custom_model).or(text(Some(p), "selectedModel").map(str::to_string)).unwrap_or("gpt-4o".into()));
    target(conn, secrets, agent_id.unwrap_or_default(), provider_id, model, lock, custom.as_ref())
}

/// The API reviewer of `getBatchReviewModel`: only an API supervisor, with a model.
pub fn reviewer_target(conn: &Connection, secrets: &SecretBox, supervisor: &Value) -> ApiResult<Option<ApiTarget>> {
    if supervisor["kind"] != "api" {
        return Ok(None);
    }
    let id = supervisor["id"].as_str().unwrap_or_default();
    let custom = repo::get_custom_agent(conn, id)?;
    let provider_id = text(custom.as_ref(), "providerId").or(text(Some(supervisor), "providerId")).map(str::to_string);
    let model = text(custom.as_ref(), "modelId").or(text(Some(supervisor), "modelId")).map(str::to_string);
    target(conn, secrets, id, provider_id, |p| model.or(text(Some(p), "selectedModel").map(str::to_string)), true, custom.as_ref())
}

fn find(pool: &[String], patterns: &[&str]) -> Option<String> {
    patterns.iter().find_map(|p| {
        let re = Regex::new(&format!("(?i){p}")).ok()?;
        pool.iter().find(|m| re.is_match(m)).cloned()
    })
}

/// `resolveAdaptiveApiModel`: a stronger model of the same provider for deep thinking, a lighter
/// one for quick answers, when the provider lists one.
pub fn adaptive_model(models: &[String], base: &str, level: Option<&str>) -> String {
    let pool: Vec<String> = models.iter().filter(|m| !m.trim().is_empty()).cloned().collect();
    let Some(level) = level.filter(|l| *l == "high" || *l == "low") else { return base.to_string() };
    if pool.len() <= 1 {
        return base.to_string();
    }
    let lower = base.to_lowercase();
    let is = |p: &str| Regex::new(&format!("(?i){p}")).is_ok_and(|re| re.is_match(&lower));
    // The JavaScript lookaheads `\bgpt-4\.1\b(?!-(mini|nano))` and `\bgpt-4o\b(?!-mini)` are
    // checked by hand below.
    let rules: &[(&str, &[&str])] = if level == "high" {
        &[
            (r"deepseek-(chat|v3)", &[r"deepseek-reasoner", r"deepseek-r1"]),
            (r"gpt-4o-mini|gpt-4\.1-(mini|nano)|gpt-3\.5", &[r"\bo4-mini\b", r"\bo3-mini\b", r"\bo3\b", r"\bgpt-5\b", "gpt-4.1", "gpt-4o"]),
            (r"haiku", &[r"sonnet", r"opus"]),
            (r"gemini.*flash", &[r"gemini.*pro"]),
        ]
    } else {
        &[
            (r"deepseek-(reasoner|r1)", &[r"deepseek-chat", r"deepseek-v3"]),
            (r"opus", &[r"haiku", r"sonnet"]),
            (r"(?:^|/)(o1|o3|o4)(?:-|$)", &[r"gpt-4o-mini", r"gpt-4\.1-mini", r"gpt-4\.1-nano"]),
        ]
    };
    for (when, candidates) in rules {
        if !is(when) {
            continue;
        }
        let found = candidates.iter().find_map(|c| match *c {
            "gpt-4.1" => pool.iter().find(|m| plain_variant(m, "gpt-4.1", &["-mini", "-nano"])).cloned(),
            "gpt-4o" => pool.iter().find(|m| plain_variant(m, "gpt-4o", &["-mini"])).cloned(),
            pattern => find(&pool, &[pattern]),
        });
        if let Some(found) = found.filter(|f| f != base) {
            return found;
        }
    }
    base.to_string()
}

/// `\b<name>\b(?!<suffix>)` for any of `suffixes`, case-insensitive.
fn plain_variant(model: &str, name: &str, suffixes: &[&str]) -> bool {
    let lower = model.to_lowercase();
    let word = |c: Option<char>| c.is_some_and(|c| c.is_ascii_alphanumeric() || c == '_');
    lower.match_indices(name).any(|(i, _)| {
        let before = lower[..i].chars().next_back();
        let rest = &lower[i + name.len()..];
        !word(before) && !word(rest.chars().next()) && !suffixes.iter().any(|s| rest.starts_with(s))
    })
}

/// The model a call uses: the locked one, or the adaptive choice for the thinking level.
pub fn effective_model(target: &ApiTarget, level: Option<&str>) -> String {
    if target.lock { target.model.clone() } else { adaptive_model(&target.models, &target.model, level) }
}

/// The failure of a call in the planner's and reviewer's words (no key, no body).
pub fn describe(error: &CallError) -> String {
    match error {
        CallError::Refused(_) => "服务商地址不符合出站规则（仅允许 https 或本机地址）。".into(),
        CallError::Status { status, reason: GiveUp::Auth, .. } => format!("服务商拒绝了密钥（HTTP {status}），请检查 API Key。"),
        CallError::Status { status, .. } => format!("服务商返回 HTTP {status}。"),
        CallError::Transport { error, .. } => match crate::open_files::reason_now(error) {
            Some(reason) => format!("无法连接服务商：{reason}"),
            None => "无法连接服务商或请求超时。".into(),
        },
        CallError::Malformed => "服务商返回了无法识别的结果。".into(),
    }
}

/// One non-streaming call within `limit`. A truncated answer is an error.
#[cfg(test)]
pub async fn generate(target: &ApiTarget, model: &str, system: &str, prompt: &str, limit: Duration) -> Result<String, String> {
    generate_with_usage(target, model, system, prompt, limit).await.map(|g| g.text)
}

/// An answer with what the call used.
#[derive(Debug, Clone, PartialEq)]
pub struct Generated {
    pub text: String,
    /// The `onTelemetry` figures of `ProviderRouter.generateResponse`: the provider's prompt and
    /// completion tokens, each replaced by its estimate when the provider reported none (or 0);
    /// the total; the response headers; `measurement` classifies what the provider reported.
    pub usage: crate::quota::Telemetry,
}

/// `onTelemetry` of a completed call: reported figures where the provider gave them (above 0),
/// estimates of the system prompt and prompt, and of the answer, otherwise.
pub fn usage_of(done: &call::Completion, system: &str, prompt: &str) -> crate::quota::Telemetry {
    let reported = |n: Option<u64>| n.filter(|n| *n > 0);
    let est = |text: &str| super::text::estimate_tokens(text).max(0) as u64;
    let prompt_tokens = reported(done.prompt_tokens).unwrap_or_else(|| est(&format!("{system}\n{prompt}")));
    let completion_tokens = reported(done.completion_tokens).unwrap_or_else(|| est(&done.text));
    let as_i64 = |n: Option<u64>| n.map(|n| i64::try_from(n).unwrap_or(i64::MAX));
    crate::quota::Telemetry {
        prompt_tokens: Some(prompt_tokens),
        completion_tokens: Some(completion_tokens),
        total_tokens: Some(prompt_tokens + completion_tokens),
        cached_prompt_tokens: done.cached_prompt_tokens,
        headers: done.headers.clone(),
        measurement: Some(crate::accounting::classify(as_i64(done.prompt_tokens), as_i64(done.completion_tokens)).to_string()),
    }
}

/// [`generate`] with the call's usage (`onTelemetry`), for callers that meter it.
pub async fn generate_with_usage(
    target: &ApiTarget,
    model: &str,
    system: &str,
    prompt: &str,
    limit: Duration,
) -> Result<Generated, String> {
    let policy = Policy { total_timeout: limit, connect_timeout: limit.min(Duration::from_secs(10)), ..Policy::default() };
    let request = ChatRequest {
        kind: target.kind,
        base_url: &target.base_url,
        api_key: &target.api_key,
        model,
        system: Some(system),
        prompt,
        max_tokens: MAX_OUTPUT_TOKENS,
    };
    match call::complete(&request, &policy).await {
        Ok(done) if done.finish == Finish::Truncated => Err("模型输出达到长度上限被截断，结果未采用。".into()),
        Ok(done) => {
            let usage = usage_of(&done, system, prompt);
            Ok(Generated { text: done.text, usage })
        }
        Err(error) => Err(describe(&error)),
    }
}

/// The API planner's model; its failures read as in the TypeScript kernel (the detail is logged).
struct ApiProbe(String);

impl super::budget::Probe for ApiProbe {
    fn model(&self) -> String {
        self.0.clone()
    }
    fn failure(&self) -> String {
        "请检查模型与服务商连接。".into()
    }
}

/// The API planner step of `buildPlanDraft`: one request (and one repair) to the provider.
pub(super) async fn plan(
    input: &super::planner::PlanInput,
    target: &ApiTarget,
    prompt: &str,
    workers: &[Value],
    budget: &mut Budget,
    out: &tokio::sync::mpsc::Sender<Stream>,
) -> Result<Option<Planned>, TotalLimitReached> {
    let model = effective_model(target, Some(input.assessment.level.as_str()));
    let persona =
        input.policy["supervisorSystemPrompt"].as_str().map(js_trim).filter(|p| !p.is_empty()).unwrap_or(DEFAULT_SUPERVISOR_SYSTEM_PROMPT);
    let system = target
        .system
        .clone()
        .unwrap_or_else(|| format!("{persona}\n\n当前请输出完整可执行蓝图与文件边界，再交给子 Agent 落地，严格输出 JSON 格式。"));
    let probe = ApiProbe(model.clone());
    let parse = |raw: &str| super::plan_json::parse(raw, workers);
    let (meter, prefix, sent) = (budget.meter.clone(), budget.prefix.clone(), budget.sent_input.clone());
    let level = input.assessment.level.as_str();
    let supervisor_name = super::plans::display_name(&input.agents, &input.supervisor_id);
    let generate = |text: String, limit: Duration| {
        let (model, system, out, meter, prefix, supervisor_name) =
            (model.clone(), system.clone(), out.clone(), meter.clone(), prefix.clone(), supervisor_name.clone());
        let sent = sent.clone();
        async move {
            let agent = target.agent_id.as_str();
            let full = format!("{system}\n{text}");
            let est = match &meter {
                Some(m) => m.prompt(agent, &full, Some(&target.model)),
                None => super::text::estimate_tokens(&full).max(0) as u64,
            };
            // `meter.input` is set before the request, so a failed request keeps it too.
            sent.store(i64::try_from(est).unwrap_or(i64::MAX), std::sync::atomic::Ordering::SeqCst);
            if let Some(m) = &meter {
                // `onEffectiveModel`: the adaptive model chosen for the thinking level.
                m.thinking(agent, level, Some(&model));
            }
            match generate_with_usage(target, &model, &system, &text, limit).await {
                Ok(Generated { text: answer, usage }) => {
                    let rate = crate::accounting::snapshot_rate(Some(&target.provider_id), &model);
                    let as_i64 = |n: Option<u64>| n.map(|n| i64::try_from(n).unwrap_or(i64::MAX));
                    let counts = crate::accounting::Counts {
                        prompt_tokens: as_i64(usage.prompt_tokens),
                        completion_tokens: as_i64(usage.completion_tokens),
                        measurement: usage.measurement.clone(),
                    };
                    if let Some(m) = &meter {
                        m.reconcile(agent, &model, &usage, est, 0);
                        let row = crate::repo::TelemetryRow {
                            agent_id: agent.to_string(),
                            agent_name: supervisor_name,
                            model_id: model.clone(),
                            prompt_tokens: usage.prompt_tokens.unwrap_or(est) as f64,
                            completion_tokens: usage.completion_tokens.unwrap_or(0) as f64,
                            cached_prompt_tokens: usage.cached_prompt_tokens.unwrap_or(0) as f64,
                            static_prefix_tokens: prefix.tokens as f64,
                            prefix_hash: prefix.hash,
                            ..Default::default()
                        };
                        // Before the first wait: a stop there must not lose what was paid.
                        m.planning_row(row);
                    }
                    // Not streamed: the whole answer reaches the terminal and the plan preview at once.
                    let _ = out.send(Stream::Terminal(answer.replace('\n', "\r\n"))).await;
                    let _ = out.send(Stream::Answer(answer.clone())).await;
                    Some(super::budget::Answer { text: answer, input: i64::try_from(est).ok(), counts: Some(counts), rate })
                }
                Err(reason) => {
                    crate::logging::warn("PLAN", "API 规划请求失败", serde_json::json!({ "agent": target.agent_id, "reason": reason }));
                    None
                }
            }
        }
    };
    budget.request("api", prompt, &probe, generate, parse).await
}

#[cfg(test)]
#[path = "api_model_tests.rs"]
mod tests;
