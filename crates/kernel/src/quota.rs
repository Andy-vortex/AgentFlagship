//! The model and usage view of each agent (`ModelQuotaTracker` of model-quota-tracker.ts): the
//! model each CLI is configured with (read only after consent, see cli_configs.rs), the model and
//! balance of API agents, and token usage, kept in `<data>/quota-usage.json` in the TypeScript
//! kernel's format so both kernels read the same file.
//!
//! The TypeScript kernel also parses worker terminal output for usage figures (`ingestPtyChunk`);
//! the Rust kernel does not yet (open-questions.md).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde_json::{Map, Value, json};

use crate::cli_configs::{self, default_model, infer_context_limit};
use crate::util;

#[derive(Debug, Clone, PartialEq)]
pub struct Record {
    pub model_id: String,
    pub unlimited: bool,
    pub remaining_percent: Option<f64>,
    pub remaining_tokens: Option<f64>,
    pub limit_tokens: u64,
    pub used_tokens: u64,
    pub prompt_tokens: u64,
    pub completion_tokens: u64,
    pub remaining_label: Option<String>,
    pub reset_at: Option<i64>,
    pub thinking_level: Option<String>,
    pub source: String,
    pub updated_at: i64,
    pub live_balance_label: bool,
}

impl Record {
    fn new(agent: &str, fallback_model: Option<&str>, now: i64) -> Record {
        let defaults = default_model(agent);
        let model = fallback_model.filter(|m| !m.is_empty()).map(str::to_string).or_else(|| defaults.map(|(m, _)| m.to_string()));
        let model = model.unwrap_or_else(|| "default-model".into());
        Record {
            limit_tokens: defaults.map_or_else(|| infer_context_limit(&model), |(_, l)| l),
            model_id: model,
            unlimited: true,
            remaining_percent: None,
            remaining_tokens: None,
            used_tokens: 0,
            prompt_tokens: 0,
            completion_tokens: 0,
            remaining_label: None,
            reset_at: None,
            thinking_level: None,
            source: if defaults.is_some() { "cli-config" } else { "session-budget" }.into(),
            updated_at: now,
            live_balance_label: false,
        }
    }

    /// `getAgentQuota`, in the TypeScript field order; absent figures are left out.
    pub fn to_json(&self) -> Value {
        let mut q = Map::new();
        q.insert("modelId".into(), json!(self.model_id));
        q.insert("unlimited".into(), json!(self.unlimited));
        if let Some(p) = self.remaining_percent {
            q.insert("remainingPercent".into(), crate::orchestrator::routing::js_number(p));
        }
        if let Some(t) = self.remaining_tokens {
            q.insert("remainingTokens".into(), crate::orchestrator::routing::js_number(t));
        }
        q.insert("limitTokens".into(), json!(self.limit_tokens));
        q.insert("usedTokens".into(), json!(self.used_tokens));
        if self.prompt_tokens > 0 {
            q.insert("promptTokens".into(), json!(self.prompt_tokens));
        }
        if self.completion_tokens > 0 {
            q.insert("completionTokens".into(), json!(self.completion_tokens));
        }
        if let Some(l) = &self.remaining_label {
            q.insert("remainingLabel".into(), json!(l));
        }
        if let Some(r) = self.reset_at {
            q.insert("resetAt".into(), json!(r));
        }
        if let Some(t) = &self.thinking_level {
            q.insert("thinkingLevel".into(), json!(t));
        }
        q.insert("source".into(), json!(self.source));
        q.insert("updatedAt".into(), json!(self.updated_at));
        Value::Object(q)
    }
}

pub struct Tracker {
    #[allow(dead_code)] // Written by `flush`, which the API agents use (next step of this stage).
    path: PathBuf,
    records: Mutex<BTreeMap<String, Record>>,
}

fn whole(value: &Value) -> u64 {
    value.as_f64().filter(|n| n.is_finite()).map_or(0, |n| n.max(0.0).round() as u64)
}

impl Tracker {
    /// Loads `<data>/quota-usage.json` (`loadPersistedUsage`); a damaged file is ignored.
    pub fn load(data_dir: &Path) -> Tracker {
        let path = data_dir.join("quota-usage.json");
        let mut records = BTreeMap::new();
        let parsed = std::fs::read(&path).ok().and_then(|b| serde_json::from_slice::<Value>(&b).ok());
        if let Some(Value::Object(map)) = parsed {
            for (agent, item) in map {
                if !item.is_object() {
                    continue;
                }
                let model = item["modelId"]
                    .as_str()
                    .map(str::trim)
                    .filter(|m| !m.is_empty())
                    .map(str::to_string)
                    .or_else(|| default_model(&agent).map(|(m, _)| m.to_string()))
                    .unwrap_or_else(|| "default-model".into());
                let mut rec = Record::new(&agent, Some(&model), util::now_ms());
                rec.limit_tokens = default_model(&agent).map_or_else(|| infer_context_limit(&model), |(_, l)| l);
                rec.used_tokens = whole(&item["usedTokens"]);
                rec.prompt_tokens = whole(&item["promptTokens"]);
                rec.completion_tokens = whole(&item["completionTokens"]);
                rec.thinking_level = item["thinkingLevel"].as_str().map(str::to_string);
                if let Some(source) = item["source"].as_str() {
                    rec.source = source.to_string();
                }
                if let Some(at) = item["updatedAt"].as_i64() {
                    rec.updated_at = at;
                }
                records.insert(agent, rec);
            }
        }
        Tracker { path, records: Mutex::new(records) }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, BTreeMap<String, Record>> {
        self.records.lock().unwrap_or_else(|p| p.into_inner())
    }

    pub fn quota(&self, agent: &str) -> Option<Value> {
        self.lock().get(agent).map(Record::to_json)
    }

    /// `getAgentModelId`.
    pub fn model(&self, agent: &str) -> Option<String> {
        self.lock().get(agent).map(|r| r.model_id.clone()).or_else(|| default_model(agent).map(|(m, _)| m.to_string()))
    }

    /// `applyCliConfigProbe` for each probed CLI.
    pub fn apply_cli_probe(&self, probes: Vec<cli_configs::ModelProbe>) {
        let now = util::now_ms();
        let mut records = self.lock();
        for (agent, model, limit) in probes {
            match records.get_mut(agent) {
                None => {
                    let mut rec = Record::new(agent, Some(&model), now);
                    rec.limit_tokens = limit;
                    rec.source = "cli-config".into();
                    records.insert(agent.to_string(), rec);
                }
                Some(rec) => {
                    if rec.source == "cli-config" || rec.source == "session-budget" {
                        rec.model_id = model;
                    }
                    if rec.source != "rate-limit-header" && rec.source != "pty-parsed" {
                        rec.limit_tokens = limit;
                    }
                    rec.updated_at = now;
                }
            }
        }
    }

    /// `refreshProviders`: model and balance of each API agent. `balances` maps a provider id to
    /// its probed balance (probed once per provider by the caller).
    pub fn apply_providers(
        &self,
        agents: &[(String, String)],
        balances: &BTreeMap<String, crate::providers::balance::Balance>,
        provider_of: &BTreeMap<String, String>,
    ) {
        let now = util::now_ms();
        let mut records = self.lock();
        for (agent, model) in agents {
            let limit = infer_context_limit(model);
            let rec = records.entry(agent.clone()).or_insert_with(|| {
                let mut rec = Record::new(agent, Some(model), now);
                rec.source = "session-budget".into();
                rec
            });
            rec.model_id = model.clone();
            if rec.source == "session-budget" || rec.source == "cli-config" {
                rec.limit_tokens = limit;
            }
            if let Some(balance) = provider_of.get(agent).and_then(|p| balances.get(p)) {
                if let Some(label) = &balance.label {
                    rec.remaining_label = Some(label.clone());
                    rec.live_balance_label = true;
                }
                if let Some(p) = balance.percent {
                    rec.remaining_percent = Some(p);
                }
                rec.source = "live-api".into();
            }
            rec.updated_at = now;
        }
    }

    /// `recordPromptTokens` with the estimate of text.rs; persisted at once.
    #[allow(dead_code)] // The API planner and reviewer use it (next step of this stage).
    pub fn record_prompt(&self, agent: &str, text: &str, model: Option<&str>) -> u64 {
        let delta = crate::orchestrator::text::estimate_tokens(text) as u64;
        {
            let mut records = self.lock();
            let rec = records.entry(agent.to_string()).or_insert_with(|| Record::new(agent, model, util::now_ms()));
            if let Some(m) = model.map(str::trim).filter(|m| !m.is_empty()) {
                rec.model_id = m.to_string();
                rec.limit_tokens = infer_context_limit(m);
            }
            if delta > 0 {
                rec.prompt_tokens += delta;
                rec.used_tokens += delta;
                rec.updated_at = util::now_ms();
            }
        }
        if delta > 0 {
            self.flush();
        }
        delta
    }

    /// Replaces the estimate made by [`record_prompt`] with the provider's own figures
    /// (`reconcileApiTelemetry` without rate-limit headers).
    #[allow(dead_code)] // The API planner and reviewer use it (next step of this stage).
    pub fn reconcile(&self, agent: &str, model: &str, prompt: Option<u64>, completion: Option<u64>, estimated_prompt: u64) {
        {
            let mut records = self.lock();
            let rec = records.entry(agent.to_string()).or_insert_with(|| Record::new(agent, Some(model), util::now_ms()));
            if !model.is_empty() {
                rec.model_id = model.to_string();
            }
            let actual_prompt = prompt.unwrap_or(estimated_prompt);
            let actual_completion = completion.unwrap_or(0);
            rec.prompt_tokens = (rec.prompt_tokens + actual_prompt).saturating_sub(estimated_prompt);
            rec.completion_tokens += actual_completion;
            rec.used_tokens = (rec.used_tokens + actual_prompt + actual_completion).saturating_sub(estimated_prompt);
            if rec.source != "live-api" {
                rec.source = "session-budget".into();
            }
            rec.updated_at = util::now_ms();
        }
        self.flush();
    }

    /// `flushPersistence`: records with any usage, in the TypeScript format.
    #[allow(dead_code)] // The API planner and reviewer use it (next step of this stage).
    pub fn flush(&self) {
        let snapshot: Map<String, Value> = self
            .lock()
            .iter()
            .filter(|(_, r)| r.used_tokens > 0 || r.prompt_tokens > 0 || r.completion_tokens > 0)
            .map(|(agent, r)| {
                let mut item = Map::new();
                item.insert("modelId".into(), json!(r.model_id));
                item.insert("usedTokens".into(), json!(r.used_tokens));
                item.insert("promptTokens".into(), json!(r.prompt_tokens));
                item.insert("completionTokens".into(), json!(r.completion_tokens));
                if let Some(t) = &r.thinking_level {
                    item.insert("thinkingLevel".into(), json!(t));
                }
                item.insert("source".into(), json!(r.source));
                item.insert("updatedAt".into(), json!(r.updated_at));
                (agent.clone(), Value::Object(item))
            })
            .collect();
        let text = serde_json::to_string_pretty(&Value::Object(snapshot)).unwrap_or_default();
        if let Some(dir) = self.path.parent() {
            let _ = crate::fsutil::ensure_private_dir(dir);
        }
        let _ = std::fs::write(&self.path, text);
    }
}

// ---------------------------------------------------------------------------------------------
// Refresh (`refreshAll` = `probeLocalCliModels` + `refreshProviders`)

/// Reads each CLI's configured model, only from the config files whose source the user granted.
pub async fn refresh_cli(state: &crate::server::Shared) {
    let grants = match state.db.call(|conn| crate::repo::source_grants(conn)).await {
        Ok(grants) => grants,
        Err(error) => {
            crate::logging::warn("QUOTA", "读取来源授权失败", json!({ "error": error.message }));
            return;
        }
    };
    let home = state.home.clone();
    let probes = tokio::task::spawn_blocking(move || {
        let granted = |id: &str| grants.iter().any(|(g, _)| g == id);
        let env = |name: &str| std::env::var(name).ok();
        cli_configs::quota_models(&home, &granted, &env)
    })
    .await
    .unwrap_or_default();
    state.quotas.apply_cli_probe(probes);
}

/// The model and balance of each custom API agent. Balances are asked once per provider and
/// only from the provider's own balance endpoint (providers/balance.rs).
pub async fn refresh_providers(state: &crate::server::Shared) -> crate::error::ApiResult<()> {
    let secrets = state.secrets.clone();
    let (providers, customs) =
        state.db.call(move |conn| Ok((crate::repo::providers_with_keys(conn, &secrets)?, crate::repo::list_custom_agents(conn)?))).await?;
    let by_id: BTreeMap<&str, &Value> = providers.iter().filter_map(|p| p["id"].as_str().map(|id| (id, p))).collect();
    let mut agents = Vec::new();
    let mut provider_of = BTreeMap::new();
    let mut balances = BTreeMap::new();
    let mut probed = std::collections::BTreeSet::new();
    for custom in &customs {
        let id = custom["id"].as_str().unwrap_or_default().to_string();
        let provider_id = custom["providerId"].as_str().unwrap_or_default();
        let provider = by_id.get(provider_id);
        let model = custom["modelId"]
            .as_str()
            .filter(|m| !m.is_empty())
            .or_else(|| provider.and_then(|p| p["selectedModel"].as_str()).filter(|m| !m.is_empty()))
            .unwrap_or("gpt-4o")
            .to_string();
        if let Some(p) = provider
            && let Some(key) = p["apiKey"].as_str().filter(|k| !k.is_empty())
        {
            provider_of.insert(id.clone(), provider_id.to_string());
            if probed.insert(provider_id.to_string())
                && let Some(balance) = crate::providers::balance::probe(p["baseUrl"].as_str().unwrap_or_default(), key).await
            {
                balances.insert(provider_id.to_string(), balance);
            }
        }
        agents.push((id, model));
    }
    state.quotas.apply_providers(&agents, &balances, &provider_of);
    Ok(())
}

pub async fn refresh_all(state: &crate::server::Shared) -> crate::error::ApiResult<()> {
    refresh_cli(state).await;
    refresh_providers(state).await
}

pub async fn refresh_providers_logged(state: crate::server::Shared) {
    if let Err(error) = refresh_providers(&state).await {
        crate::logging::warn("QUOTA", "刷新模型服务商额度失败", json!({ "error": error.message }));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn probes_providers_and_persistence() {
        let dir = util::test_dir("quota");
        std::fs::write(dir.join("quota-usage.json"), r#"{"codex":{"modelId":"o3","usedTokens":10.4,"promptTokens":4,"completionTokens":6,"source":"cli-config","updatedAt":5},"bad":3}"#).unwrap();
        let tracker = Tracker::load(&dir);
        let codex = tracker.quota("codex").unwrap();
        assert_eq!(codex["modelId"], "o3");
        assert_eq!(codex["usedTokens"], 10);
        assert_eq!(codex["limitTokens"], 200_000);
        assert!(tracker.quota("bad").is_none());
        assert_eq!(tracker.model("gemini").as_deref(), Some("gemini-2.5-pro"));

        tracker.apply_cli_probe(vec![("codex", "gpt-5".into(), 256_000), ("claude", "claude-x".into(), 300_000)]);
        assert_eq!(tracker.quota("codex").unwrap()["modelId"], "gpt-5");
        assert_eq!(tracker.quota("claude").unwrap()["limitTokens"], 300_000);
        assert_eq!(tracker.quota("claude").unwrap()["source"], "cli-config");

        let mut balances = BTreeMap::new();
        balances.insert("p1".to_string(), crate::providers::balance::Balance { label: Some("$1.00".into()), percent: Some(10.0) });
        let mut owners = BTreeMap::new();
        owners.insert("api_a".to_string(), "p1".to_string());
        tracker.apply_providers(&[("api_a".into(), "deepseek-chat".into()), ("api_b".into(), "gpt-4o".into())], &balances, &owners);
        let a = tracker.quota("api_a").unwrap();
        assert_eq!(
            (a["source"].as_str(), a["remainingLabel"].as_str(), a["remainingPercent"].as_f64()),
            (Some("live-api"), Some("$1.00"), Some(10.0))
        );
        assert_eq!(tracker.quota("api_b").unwrap()["source"], "session-budget");

        let est = tracker.record_prompt("api_b", "hello world, hello world", Some("gpt-4o"));
        assert!(est > 0);
        tracker.reconcile("api_b", "gpt-4o", Some(50), Some(7), est);
        let b = tracker.quota("api_b").unwrap();
        assert_eq!((b["promptTokens"].as_u64(), b["completionTokens"].as_u64(), b["usedTokens"].as_u64()), (Some(50), Some(7), Some(57)));
        let saved: Value = serde_json::from_slice(&std::fs::read(dir.join("quota-usage.json")).unwrap()).unwrap();
        assert_eq!(saved["api_b"]["usedTokens"], 57);
        assert!(saved.get("claude").is_none(), "records without usage are not written");
        assert_eq!(Tracker::load(&dir).quota("api_b").unwrap()["usedTokens"], 57);
    }
}
