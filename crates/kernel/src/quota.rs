//! The model and usage view of each agent (`ModelQuotaTracker` of model-quota-tracker.ts): the
//! model each CLI is configured with (read only after consent, see cli_configs.rs), the model and
//! balance of API agents, and token usage, kept in `<data>/quota-usage.json` in the TypeScript
//! kernel's format so both kernels read the same file.
//!
//! Usage comes from the prompt estimate of each call (`recordPromptTokens`, written at once), the
//! estimate of streamed output (`recordStreamDeltaTokens`, written 300 ms later), the provider's own
//! figures and rate-limit headers (`reconcileApiTelemetry`) and the figures a CLI prints in its
//! terminal (`ingestPtyChunk`). The MCP stdio process opens the file read-only
//! ([`Tracker::read_only`]): it never writes it, so it cannot put stale figures over the kernel's.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;

use regex::Regex;
use serde_json::{Map, Value, json};

use crate::cli_configs::{self, default_model, infer_context_limit};
use crate::orchestrator::routing::js_number;
use crate::orchestrator::text::{estimate_tokens, js_trim, re, strip_csi};
use crate::providers::balance::Answer;
use crate::util;

/// How long streamed usage waits before it is written (`schedulePersist`).
const PERSIST_DELAY: Duration = Duration::from_millis(300);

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
    /// The model the tool's own configuration names, when it was read: not what the tool printed since, and
    /// not the guess for a tool nobody configured. Read again at every start, never stored.
    pub configured: Option<String>,
    /// True only while this record was created solely by `set_thinking_level` and no other writer
    /// (`apply_cli_probe`, `apply_providers`, usage/telemetry/PTY, or disk load) has touched it.
    thinking_only: bool,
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
            configured: None,
            thinking_only: false,
        }
    }

    /// `getAgentQuota`, in the TypeScript field order; absent figures are left out.
    pub fn to_json(&self) -> Value {
        let mut q = Map::new();
        q.insert("modelId".into(), json!(self.model_id));
        q.insert("unlimited".into(), json!(self.unlimited));
        if let Some(p) = self.remaining_percent {
            q.insert("remainingPercent".into(), js_number(p));
        }
        if let Some(t) = self.remaining_tokens {
            q.insert("remainingTokens".into(), js_number(t));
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

    /// Drops a balance the provider told earlier: nobody asks for it (any more), so it would never
    /// change again and could keep the member out of work for good.
    fn forget_balance(&mut self) {
        if self.source == "live-api" {
            self.remaining_percent = None;
            self.source = "session-budget".into();
        } else if !self.live_balance_label {
            return;
        }
        self.remaining_label = None;
        self.live_balance_label = false;
        self.recompute();
    }

    /// `recomputeBudgetDerivedFields`.
    fn recompute(&mut self) {
        if self.limit_tokens > 0
            && self.source == "rate-limit-header"
            && let Some(remaining) = self.remaining_tokens
        {
            let percent = clamp_percent(remaining / self.limit_tokens as f64 * 100.0);
            self.remaining_percent = Some(percent);
            if !self.live_balance_label {
                self.remaining_label = Some(format!("{}%", js_number(percent)));
            }
        }
    }
}

/// What a model call reported about its usage (`ApiUsageTelemetry` plus the provider layer's
/// `measurement` and `cachedPromptTokens`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Telemetry {
    pub prompt_tokens: Option<u64>,
    pub completion_tokens: Option<u64>,
    pub total_tokens: Option<u64>,
    pub cached_prompt_tokens: Option<u64>,
    /// Response headers, names in lower case.
    pub headers: Vec<(String, String)>,
    /// `api`, `mixed` or `estimated` (`classifyUsage`), when the provider layer set it.
    pub measurement: Option<String>,
}

/// `clampPercent`: one decimal, within 0..=100.
fn clamp_percent(value: f64) -> f64 {
    if !value.is_finite() {
        return 0.0;
    }
    ((value * 10.0 + 0.5).floor() / 10.0).clamp(0.0, 100.0)
}

/// `parseHeaderNumber`: the first candidate header that holds a finite, non-negative number.
fn header_number(headers: &[(String, String)], names: &[&str]) -> Option<f64> {
    names.iter().find_map(|name| {
        let raw = headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())?;
        if raw.is_empty() {
            return None;
        }
        let trimmed = js_trim(raw);
        let n = if trimmed.is_empty() { 0.0 } else { trimmed.parse::<f64>().ok()? };
        (n.is_finite() && n >= 0.0).then_some(n)
    })
}

static RESET_H: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)([0-9]+(?:\.[0-9]+)?)h"));
static RESET_M: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)([0-9]+(?:\.[0-9]+)?)m(s?)"));
static RESET_S: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)([0-9]+(?:\.[0-9]+)?)s"));
static RESET_MS: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)([0-9]+(?:\.[0-9]+)?)ms"));

/// `parseResetTimestamp`: an ISO time, or a relative one such as `12s`, `4m30s`, `1h2m`.
fn reset_at(raw: Option<&str>, now: i64) -> Option<i64> {
    let trimmed = js_trim(raw?);
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(at) = chrono::DateTime::parse_from_rfc3339(trimmed) {
        return Some(at.timestamp_millis());
    }
    let num = |c: regex::Captures| c[1].parse::<f64>().unwrap_or(0.0);
    let mut total = 0.0;
    if let Some(c) = RESET_H.captures(trimmed) {
        total += num(c) * 3_600_000.0;
    }
    // `m(?!s)`: the first `m` not followed by `s`.
    if let Some(c) = RESET_M.captures_iter(trimmed).find(|c| c[2].is_empty()) {
        total += num(c) * 60_000.0;
    }
    if let Some(c) = RESET_S.captures(trimmed) {
        total += num(c) * 1_000.0;
    }
    if let Some(c) = RESET_MS.captures(trimmed) {
        total += num(c);
    }
    (total > 0.0).then(|| now + total as i64)
}

/// `parseTokenScale`.
fn token_scale(raw: &str, suffix: Option<&str>) -> u64 {
    let n = raw.replace(',', "").parse::<f64>().unwrap_or(f64::NAN);
    if !n.is_finite() {
        return 0;
    }
    let scaled = match suffix.map(str::to_lowercase).as_deref() {
        Some("k") => n * 1_000.0,
        Some("m") => n * 1_000_000.0,
        _ => n,
    };
    (scaled + 0.5).floor().max(0.0) as u64
}

static PTY_MODEL: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)(?:^|\s)model(?:\s*[:=]\s*|\s+)([a-zA-Z0-9._/-]{3,64})"));
static PTY_INPUT: LazyLock<Regex> =
    LazyLock::new(|| re(r"(?i)(?:input\s*tokens?|prompt[_\s]*tokens?|输入\s*tokens?)\s*[:=]?\s*([0-9,.]+)\s*([kKmM])?"));
static PTY_OUTPUT: LazyLock<Regex> =
    LazyLock::new(|| re(r"(?i)(?:output\s*tokens?|completion[_\s]*tokens?|输出\s*tokens?)\s*[:=]?\s*([0-9,.]+)\s*([kKmM])?"));
static PTY_TOTAL: LazyLock<Regex> =
    LazyLock::new(|| re(r"(?i)(?:tokens?\s*used|total[_\s]*tokens?|已用\s*tokens?)\s*[:=]?\s*[\r\n]*([0-9,.]+)\s*([kKmM])?"));

fn whole(value: &Value) -> u64 {
    value.as_f64().filter(|n| n.is_finite()).map_or(0, |n| n.max(0.0).round() as u64)
}

struct Inner {
    path: PathBuf,
    /// False in the MCP stdio process: nothing is ever written.
    persist: bool,
    records: Mutex<BTreeMap<String, Record>>,
    /// Streamed usage waits to be written.
    pending: AtomicBool,
    /// A delayed write is scheduled.
    timer: AtomicBool,
    /// One write at a time.
    writing: Mutex<()>,
    /// The last write failed, and that was logged.
    failing: AtomicBool,
    /// One [`refresh_providers`] at a time.
    refreshing: tokio::sync::Mutex<()>,
    #[cfg(test)]
    seen: Seen,
}

/// What the tests see of the writes.
#[cfg(test)]
#[derive(Default)]
struct Seen {
    /// The threads that write later.
    planned: Mutex<Vec<std::thread::JoinHandle<()>>>,
    /// The name of the thread of each write, once the file is there.
    writers: Mutex<Vec<String>>,
    /// Stands in for OpenRouter.
    balance_url: Mutex<Option<String>>,
}

impl Inner {
    fn lock(&self) -> std::sync::MutexGuard<'_, BTreeMap<String, Record>> {
        self.records.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// `flushPersistence`: records with any usage, in the TypeScript format. What could not be written stays
    /// `pending` for the next write, planned or not (the last one is `usage::flush_on_exit`); nothing is
    /// planned for it alone. The log says so once, until a write succeeds again.
    fn write(&self) {
        if !self.persist {
            return;
        }
        let _guard = self.writing.lock().unwrap_or_else(|p| p.into_inner());
        self.pending.store(false, Ordering::SeqCst);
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
        let mut temp = self.path.as_os_str().to_owned();
        temp.push(format!(".{}.tmp", util::hex(&util::random_bytes::<6>())));
        let temp = PathBuf::from(temp);
        let result = crate::fsutil::write_new_private_file(&temp, text.as_bytes()).and_then(|_| std::fs::rename(&temp, &self.path));
        if let Err(error) = &result {
            let _ = std::fs::remove_file(&temp);
            self.pending.store(true, Ordering::SeqCst);
            if !self.failing.swap(true, Ordering::SeqCst) {
                let fields = json!({ "path": self.path.to_string_lossy(), "error": error.to_string() });
                crate::logging::warn("QUOTA", "用量没有写入文件，下次写入时会一并补上", fields);
            }
        } else {
            self.failing.store(false, Ordering::SeqCst);
        }
        #[cfg(test)]
        self.seen.writers.lock().unwrap().push(match result {
            Ok(()) => std::thread::current().name().unwrap_or_default().to_string(),
            Err(error) => format!("not written: {error}"),
        });
    }
}

pub struct Tracker {
    inner: Arc<Inner>,
}

impl Tracker {
    /// Loads `<data>/quota-usage.json` (`loadPersistedUsage`); a damaged file is ignored.
    pub fn load(data_dir: &Path) -> Tracker {
        Tracker::open(data_dir, true)
    }

    /// The same view for a process that must never write the file (the MCP stdio server): every
    /// figure it records stays in memory.
    pub fn read_only(data_dir: &Path) -> Tracker {
        Tracker::open(data_dir, false)
    }

    fn open(data_dir: &Path, persist: bool) -> Tracker {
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
                rec.thinking_level = item["thinkingLevel"].as_str().filter(|t| !t.is_empty()).map(str::to_string);
                if let Some(source) = item["source"].as_str() {
                    rec.source = source.to_string();
                }
                if let Some(at) = item["updatedAt"].as_f64() {
                    rec.updated_at = at as i64;
                }
                records.insert(agent, rec);
            }
        }
        Tracker {
            inner: Arc::new(Inner {
                path,
                persist,
                records: Mutex::new(records),
                pending: AtomicBool::new(false),
                timer: AtomicBool::new(false),
                writing: Mutex::new(()),
                failing: AtomicBool::new(false),
                refreshing: tokio::sync::Mutex::new(()),
                #[cfg(test)]
                seen: Seen::default(),
            }),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, BTreeMap<String, Record>> {
        self.inner.lock()
    }

    pub fn quota(&self, agent: &str) -> Option<Value> {
        self.lock().get(agent).map(Record::to_json)
    }

    /// The model this tool is configured with, when that is known.
    pub fn configured(&self, agent: &str) -> Option<String> {
        self.lock().get(agent).and_then(|r| r.configured.clone())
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
            let configured = Some(model.clone()).filter(|m| default_model(agent).is_none_or(|(guess, _)| guess != m));
            match records.get_mut(agent) {
                None => {
                    let mut rec = Record::new(agent, Some(&model), now);
                    rec.limit_tokens = limit;
                    rec.source = "cli-config".into();
                    rec.configured = configured;
                    records.insert(agent.to_string(), rec);
                }
                Some(rec) => {
                    rec.thinking_only = false;
                    rec.configured = configured;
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

    /// `refreshProviders`: model and balance of each API agent. `provider_of` names the provider of
    /// each agent whose provider is asked for its balance, `balances` what those answered: without
    /// an answer the last balance stays; a key without a limit and an agent nobody asks for have none.
    pub fn apply_providers(
        &self,
        agents: &[(String, String)],
        balances: &BTreeMap<String, crate::providers::balance::Answer>,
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
            rec.thinking_only = false;
            let provider = provider_of.get(agent);
            let answer = provider.and_then(|p| balances.get(p));
            if provider.is_none() || answer == Some(&Answer::NoLimit) {
                rec.forget_balance();
            }
            rec.model_id = model.clone();
            if rec.source == "session-budget" || rec.source == "cli-config" {
                rec.limit_tokens = limit;
            }
            if let Some(Answer::Left(balance)) = answer {
                rec.remaining_label = Some(balance.label.clone());
                rec.live_balance_label = true;
                rec.remaining_percent = Some(balance.percent);
                rec.source = "live-api".into();
            }
            rec.updated_at = now;
        }
    }

    fn balance_url(&self) -> String {
        #[cfg(test)]
        if let Some(url) = self.inner.seen.balance_url.lock().unwrap().clone() {
            return url;
        }
        crate::providers::balance::OPENROUTER_KEY_URL.into()
    }

    /// `recordPromptTokens` with the estimate of text.rs; written at once.
    pub fn record_prompt(&self, agent: &str, text: &str, model: Option<&str>) -> u64 {
        let delta = estimate_tokens(text).max(0) as u64;
        {
            let mut records = self.lock();
            let rec = records.entry(agent.to_string()).or_insert_with(|| Record::new(agent, model, util::now_ms()));
            rec.thinking_only = false;
            if let Some(m) = model.map(js_trim).filter(|m| !m.is_empty()) {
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

    /// `recordStreamDeltaTokens`: the estimate of streamed output; written 300 ms later.
    pub fn record_stream_delta(&self, agent: &str, text: &str, model: Option<&str>) -> u64 {
        let delta = estimate_tokens(text).max(0) as u64;
        {
            let mut records = self.lock();
            let rec = records.entry(agent.to_string()).or_insert_with(|| Record::new(agent, model, util::now_ms()));
            rec.thinking_only = false;
            if delta > 0 {
                rec.completion_tokens += delta;
                rec.used_tokens += delta;
                rec.updated_at = util::now_ms();
            }
        }
        if delta > 0 {
            self.schedule_persist();
        }
        delta
    }

    /// [`Tracker::reconcile_telemetry`] with only prompt and completion figures and no estimate of
    /// the completion.
    #[cfg(test)]
    pub fn reconcile(&self, agent: &str, model: &str, prompt: Option<u64>, completion: Option<u64>, estimated_prompt: u64) {
        let telemetry = Telemetry { prompt_tokens: prompt, completion_tokens: completion, ..Telemetry::default() };
        self.reconcile_telemetry(agent, model, &telemetry, estimated_prompt, 0);
    }

    /// `reconcileApiTelemetry`: the estimates recorded during a call are replaced by the
    /// provider's own figures (each counter moves by "actual minus estimate"), and the rate-limit
    /// headers, when present, give the remaining tokens. Written at once.
    pub fn reconcile_telemetry(
        &self,
        agent: &str,
        model: &str,
        telemetry: &Telemetry,
        estimated_prompt: u64,
        estimated_completion: u64,
    ) -> Value {
        let now = util::now_ms();
        let quota = {
            let mut records = self.lock();
            let rec = records.entry(agent.to_string()).or_insert_with(|| Record::new(agent, Some(model), now));
            rec.thinking_only = false;
            if !model.is_empty() {
                rec.model_id = model.to_string();
            }
            let (est_p, est_c) = (estimated_prompt as i128, estimated_completion as i128);
            let actual_prompt = telemetry.prompt_tokens.map_or(est_p, i128::from);
            let actual_completion = telemetry.completion_tokens.map_or(est_c, i128::from);
            let actual_total = telemetry.total_tokens.map_or(actual_prompt + actual_completion, i128::from);
            let moved = |current: u64, by: i128| (current as i128 + by).max(0) as u64;
            rec.prompt_tokens = moved(rec.prompt_tokens, actual_prompt - est_p);
            rec.completion_tokens = moved(rec.completion_tokens, actual_completion - est_c);
            rec.used_tokens = moved(rec.used_tokens, actual_total - (est_p + est_c));
            rec.unlimited = true;
            let headers = &telemetry.headers;
            let remaining = header_number(headers, &["x-ratelimit-remaining-tokens", "anthropic-ratelimit-tokens-remaining"]);
            let limit = header_number(headers, &["x-ratelimit-limit-tokens", "anthropic-ratelimit-tokens-limit"]);
            match (remaining, limit) {
                (Some(remaining), Some(limit)) if limit > 0.0 => {
                    rec.remaining_tokens = Some(remaining);
                    rec.limit_tokens = limit.round() as u64;
                    rec.remaining_percent = Some(clamp_percent(remaining / limit * 100.0));
                    rec.source = "rate-limit-header".into();
                }
                _ if rec.source != "live-api" => rec.source = "session-budget".into(),
                _ => {}
            }
            let header = |name: &str| headers.iter().find(|(k, v)| k.eq_ignore_ascii_case(name) && !v.is_empty()).map(|(_, v)| v.as_str());
            let reset = header("x-ratelimit-reset-tokens").or_else(|| header("anthropic-ratelimit-tokens-reset"));
            if let Some(at) = reset_at(reset, now).filter(|at| *at != 0) {
                rec.reset_at = Some(at);
            }
            rec.updated_at = now;
            rec.to_json()
        };
        self.flush();
        quota
    }

    /// `ingestPtyChunk`: the model name and token figures a CLI prints in its terminal; without
    /// any, the text's estimate counts as output. `true` when the record changed.
    pub fn ingest_pty_chunk(&self, agent: &str, raw: &str) -> bool {
        if raw.is_empty() {
            return false;
        }
        let stripped = strip_csi(raw);
        let clean = js_trim(&stripped);
        if clean.is_empty() {
            return false;
        }
        let mut changed = false;
        {
            let mut records = self.lock();
            let rec = records.entry(agent.to_string()).or_insert_with(|| Record::new(agent, None, util::now_ms()));
            if let Some(c) = PTY_MODEL.captures(clean) {
                let candidate = c[1].trim_end_matches(['.', ',', ';', ':', '\'', '"']);
                if !candidate.is_empty()
                    && !["is", "to", "the", "name", "default"].contains(&candidate.to_lowercase().as_str())
                    && candidate != rec.model_id
                {
                    rec.model_id = candidate.to_string();
                    rec.limit_tokens = infer_context_limit(candidate);
                    changed = true;
                }
            }
            let input = PTY_INPUT.captures(clean);
            let output = PTY_OUTPUT.captures(clean);
            if input.is_some() || output.is_some() {
                let scale = |c: &Option<regex::Captures>| c.as_ref().map_or(0, |c| token_scale(&c[1], c.get(2).map(|m| m.as_str())));
                let (in_tok, out_tok) = (scale(&input), scale(&output));
                if in_tok > 0 {
                    rec.prompt_tokens = rec.prompt_tokens.max(in_tok);
                }
                if out_tok > 0 {
                    rec.completion_tokens = rec.completion_tokens.max(out_tok);
                }
                rec.used_tokens = rec.used_tokens.max(rec.prompt_tokens + rec.completion_tokens);
                rec.source = "pty-parsed".into();
                changed = true;
            } else if let Some(c) = PTY_TOTAL.captures(clean) {
                let reported = token_scale(&c[1], c.get(2).map(|m| m.as_str()));
                if reported > 0 {
                    rec.used_tokens = rec.used_tokens.max(reported);
                    rec.source = "pty-parsed".into();
                    changed = true;
                }
            } else {
                let delta = estimate_tokens(clean).max(0) as u64;
                rec.completion_tokens += delta;
                rec.used_tokens += delta;
                changed = true;
            }
            if changed {
                rec.thinking_only = false;
                rec.updated_at = util::now_ms();
            }
        }
        if changed {
            self.schedule_persist();
        }
        changed
    }

    /// `setAgentThinkingLevel`: the thinking level of an agent's latest dispatch and the model it
    /// actually uses. Not written by itself (as in the TypeScript kernel).
    pub fn set_thinking_level(&self, agent: &str, level: &str, model: Option<&str>) {
        let mut records = self.lock();
        let rec = records.entry(agent.to_string()).or_insert_with(|| {
            let mut rec = Record::new(agent, model, util::now_ms());
            rec.thinking_only = true;
            rec
        });
        rec.thinking_level = Some(level.to_string());
        if let Some(m) = model.filter(|m| !js_trim(m).is_empty() && *m != rec.model_id) {
            rec.model_id = js_trim(m).to_string();
            rec.limit_tokens = infer_context_limit(&rec.model_id);
            rec.recompute();
        }
        rec.updated_at = util::now_ms();
    }

    /// Clears `thinking_level` back to unset without touching other fields or scheduling persistence.
    /// When `drop_empty` is true (no record existed before `set_thinking_level`), removes the record
    /// only if it was created solely by `set_thinking_level` and no other writer has updated it since.
    pub fn clear_thinking_level(&self, agent: &str, drop_empty: bool) {
        let mut records = self.lock();
        if let Some(rec) = records.get_mut(agent) {
            rec.thinking_level = None;
            if drop_empty && rec.thinking_only {
                records.remove(agent);
            }
        }
    }

    /// `flushPersistence`: writes now and drops a scheduled write. Nothing in a read-only view.
    pub fn flush(&self) {
        self.inner.write();
    }

    /// `schedulePersist`: one write 300 ms after the first unwritten change.
    fn schedule_persist(&self) {
        if !self.inner.persist {
            return;
        }
        self.inner.pending.store(true, Ordering::SeqCst);
        if self.inner.timer.swap(true, Ordering::SeqCst) {
            return;
        }
        let inner = self.inner.clone();
        let spawned = std::thread::Builder::new().name("quota-persist".into()).spawn(move || {
            std::thread::sleep(PERSIST_DELAY);
            inner.timer.store(false, Ordering::SeqCst);
            if inner.pending.load(Ordering::SeqCst) {
                inner.write();
            }
        });
        match spawned {
            #[cfg(test)]
            Ok(thread) => self.inner.seen.planned.lock().unwrap().push(thread),
            #[cfg(not(test))]
            Ok(_) => {}
            Err(_) => {
                self.inner.timer.store(false, Ordering::SeqCst);
                self.inner.write();
            }
        }
    }

    /// Waits until every write planned so far is done; how many were planned.
    #[cfg(test)]
    pub(crate) fn planned_writes_done(&self) -> usize {
        let planned = std::mem::take(&mut *self.inner.seen.planned.lock().unwrap());
        planned.into_iter().map(|thread| thread.join().unwrap()).count()
    }

    /// Balances are asked at `url` from now on, not at OpenRouter.
    #[cfg(test)]
    pub(crate) fn ask_balances_at(&self, url: String) {
        *self.inner.seen.balance_url.lock().unwrap() = Some(url);
    }

    /// The names of the threads that wrote the file.
    #[cfg(test)]
    pub(crate) fn writers(&self) -> Vec<String> {
        self.inner.seen.writers.lock().unwrap().clone()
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

/// The model and balance of each custom API agent. A balance is asked once per provider, only of
/// one on OpenRouter (providers/balance.rs) and only while the user has the query switched on: that
/// is read again before each query. One refresh runs at a time, so once the one that follows
/// switching off (`provider_routes::save_balance_query`) is done, none is on its way any more.
pub async fn refresh_providers(state: &crate::server::Shared) -> crate::error::ApiResult<()> {
    let _turn = state.quotas.inner.refreshing.lock().await;
    let secrets = state.secrets.clone();
    let (providers, customs) =
        state.db.call(move |conn| Ok((crate::repo::providers_with_keys(conn, &secrets)?, crate::repo::list_custom_agents(conn)?))).await?;
    let by_id: BTreeMap<&str, &Value> = providers.iter().filter_map(|p| p["id"].as_str().map(|id| (id, p))).collect();
    let mut agents = Vec::new();
    let mut provider_of = BTreeMap::new();
    let mut balances = BTreeMap::new();
    let mut asked = std::collections::BTreeSet::new();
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
            && crate::providers::balance::asks(p["baseUrl"].as_str().unwrap_or_default())
        {
            provider_of.insert(id.clone(), provider_id.to_string());
            if asked.insert(provider_id.to_string())
                && state.db.call(|conn| crate::repo::balance_query(conn)).await?
                && let Some(balance) = crate::providers::balance::query(&state.quotas.balance_url(), key).await
            {
                balances.insert(provider_id.to_string(), balance);
            }
        }
        agents.push((id, model));
    }
    if !state.db.call(|conn| crate::repo::balance_query(conn)).await? {
        provider_of.clear();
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

    fn saved(dir: &Path) -> Value {
        serde_json::from_slice(&std::fs::read(dir.join("quota-usage.json")).unwrap()).unwrap()
    }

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
        balances.insert("p1".to_string(), Answer::Left(crate::providers::balance::Balance { label: "$1.00".into(), percent: 10.0 }));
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
        assert_eq!(saved(&dir)["api_b"]["usedTokens"], 57);
        assert!(saved(&dir).get("claude").is_none(), "records without usage are not written");
        assert_eq!(Tracker::load(&dir).quota("api_b").unwrap()["usedTokens"], 57);
    }

    #[test]
    fn a_balance_nobody_asks_for_any_more_is_dropped() {
        let dir = util::test_dir("quota-forget");
        // As an older version left it: DeepSeek's answer, of which only the source was stored.
        std::fs::write(dir.join("quota-usage.json"), r#"{"api_old":{"modelId":"deepseek-chat","usedTokens":7,"source":"live-api"}}"#)
            .unwrap();
        let tracker = Tracker::load(&dir);
        let balance = |percent| Answer::Left(crate::providers::balance::Balance { label: "$0.00".into(), percent });
        let agents: Vec<(String, String)> = ["api_a", "api_b", "api_old"].map(|a| (a.to_string(), "m".to_string())).to_vec();
        let owners = BTreeMap::from([("api_a".to_string(), "p".to_string()), ("api_b".to_string(), "p".to_string())]);
        tracker.apply_providers(&agents, &BTreeMap::from([("p".to_string(), balance(0.0))]), &owners);
        assert_eq!(tracker.quota("api_old").unwrap()["source"], "session-budget");
        let header = || Telemetry {
            headers: vec![("x-ratelimit-remaining-tokens".into(), "50".into()), ("x-ratelimit-limit-tokens".into(), "100".into())],
            ..Telemetry::default()
        };
        tracker.reconcile_telemetry("api_b", "m", &header(), 0, 0);

        // Asked without an answer: the last balance stays.
        tracker.apply_providers(&agents, &BTreeMap::new(), &owners);
        let a = tracker.quota("api_a").unwrap();
        assert_eq!((a["source"].as_str(), a["remainingPercent"].as_f64()), (Some("live-api"), Some(0.0)));

        // The key has no limit any more: the 0 % goes, though the provider is still asked.
        let before = tracker.quota("api_b").unwrap();
        tracker.apply_providers(&agents, &BTreeMap::from([("p".to_string(), Answer::NoLimit)]), &owners);
        let a = tracker.quota("api_a").unwrap();
        assert_eq!((a["source"].as_str(), a.get("remainingPercent"), a.get("remainingLabel")), (Some("session-budget"), None, None));
        assert_eq!(tracker.quota("api_b").unwrap()["remainingPercent"], before["remainingPercent"], "the header's figure is its own");
        tracker.apply_providers(&agents, &BTreeMap::from([("p".to_string(), balance(0.0))]), &owners);
        assert_eq!(tracker.quota("api_a").unwrap()["remainingPercent"], 0.0);
        tracker.reconcile_telemetry("api_b", "m", &header(), 0, 0);

        // Not asked: no balance, so none left to keep the member out of work; the header's figure is its own.
        tracker.apply_providers(&agents, &BTreeMap::new(), &BTreeMap::new());
        let a = tracker.quota("api_a").unwrap();
        assert_eq!((a["source"].as_str(), a.get("remainingPercent"), a.get("remainingLabel")), (Some("session-budget"), None, None));
        let b = tracker.quota("api_b").unwrap();
        assert_eq!(
            (b["source"].as_str(), b["remainingPercent"].as_f64(), b["remainingLabel"].as_str()),
            (Some("rate-limit-header"), Some(50.0), Some("50%"))
        );
    }

    #[test]
    fn reconcile_replaces_both_estimates_and_reads_rate_limit_headers() {
        let dir = util::test_dir("quota-reconcile");
        let tracker = Tracker::load(&dir);
        let est_prompt = tracker.record_prompt("api_x", &"word ".repeat(40), Some("gpt-4o"));
        let est_out = tracker.record_stream_delta("api_x", &"out ".repeat(20), Some("gpt-4o"));
        assert_eq!(tracker.quota("api_x").unwrap()["usedTokens"].as_u64(), Some(est_prompt + est_out));
        let telemetry = Telemetry {
            prompt_tokens: Some(100),
            completion_tokens: None,
            total_tokens: Some(130),
            headers: vec![
                ("x-ratelimit-remaining-tokens".into(), "2500".into()),
                ("x-ratelimit-limit-tokens".into(), "10000".into()),
                ("x-ratelimit-reset-tokens".into(), "1m30s".into()),
            ],
            ..Telemetry::default()
        };
        let before = util::now_ms();
        let q = tracker.reconcile_telemetry("api_x", "gpt-4o-2", &telemetry, est_prompt, est_out);
        // Completion falls back to its estimate; the total is the provider's.
        assert_eq!(
            (q["promptTokens"].as_u64(), q["completionTokens"].as_u64(), q["usedTokens"].as_u64()),
            (Some(100), Some(est_out), Some(130))
        );
        assert_eq!((q["modelId"].as_str(), q["source"].as_str()), (Some("gpt-4o-2"), Some("rate-limit-header")));
        assert_eq!(
            (q["remainingTokens"].as_u64(), q["limitTokens"].as_u64(), q["remainingPercent"].as_f64()),
            (Some(2500), Some(10_000), Some(25.0))
        );
        let reset = q["resetAt"].as_i64().unwrap();
        assert!(reset >= before + 90_000 && reset <= util::now_ms() + 90_000, "{reset}");
        assert_eq!(saved(&dir)["api_x"]["usedTokens"], 130, "reconciled usage is written at once");

        // Without headers the source falls back to the session budget, a live balance stays.
        let q = tracker.reconcile_telemetry("api_y", "m", &Telemetry::default(), 0, 0);
        assert_eq!(q["source"], "session-budget");
        assert_eq!(reset_at(Some("2030-01-01T00:00:00Z"), 0), Some(1_893_456_000_000));
        assert_eq!(reset_at(Some("250ms"), 1_000), Some(1_250));
        assert_eq!(reset_at(Some("soon"), 1_000), None);
    }

    #[test]
    fn terminal_output_gives_model_and_tokens() {
        let dir = util::test_dir("quota-pty");
        let tracker = Tracker::load(&dir);
        assert!(tracker.ingest_pty_chunk("codex", "\x1b[1mmodel: stub-codex-9\x1b[0m\n"));
        let q = tracker.quota("codex").unwrap();
        assert_eq!(q["modelId"], "stub-codex-9");
        assert_eq!(q["source"], "cli-config", "a line without figures is only an estimate");
        let estimated = q["usedTokens"].as_u64().unwrap();
        assert!(estimated > 0);
        assert!(tracker.ingest_pty_chunk("codex", "tokens used\n123,456"));
        let q = tracker.quota("codex").unwrap();
        assert_eq!((q["usedTokens"].as_u64(), q["source"].as_str()), (Some(123_456), Some("pty-parsed")));
        assert!(tracker.ingest_pty_chunk("codex", "input tokens: 2.5k output tokens = 1M"));
        let q = tracker.quota("codex").unwrap();
        assert_eq!(
            (q["promptTokens"].as_u64(), q["completionTokens"].as_u64(), q["usedTokens"].as_u64()),
            (Some(2_500), Some(1_000_000), Some(1_002_500))
        );
        assert!(!tracker.ingest_pty_chunk("codex", "  \x1b[0m "));
        assert!(tracker.ingest_pty_chunk("codex", "the model is ready"), "an estimate still counts");
        assert_eq!(tracker.quota("codex").unwrap()["modelId"], "stub-codex-9", "'is' is not a model");
        // Streamed usage is written after the delay, not at once: never by the thread that streams.
        assert!(tracker.planned_writes_done() > 0, "no write was planned");
        let writers = tracker.writers();
        assert!(!writers.is_empty() && writers.iter().all(|w| w == "quota-persist"), "{writers:?}");
        assert_eq!(saved(&dir)["codex"]["source"], "pty-parsed");
        assert_eq!(saved(&dir)["codex"]["modelId"], "stub-codex-9");
    }

    #[test]
    fn thinking_level_sets_the_model_and_recomputes_the_header_percent() {
        let dir = util::test_dir("quota-thinking");
        let tracker = Tracker::load(&dir);
        let telemetry = Telemetry {
            headers: vec![
                ("anthropic-ratelimit-tokens-remaining".into(), "50".into()),
                ("anthropic-ratelimit-tokens-limit".into(), "200".into()),
            ],
            ..Telemetry::default()
        };
        tracker.reconcile_telemetry("claude", "claude-a", &telemetry, 0, 0);
        tracker.set_thinking_level("claude", "high", Some("claude-b"));
        let q = tracker.quota("claude").unwrap();
        assert_eq!(
            (q["thinkingLevel"].as_str(), q["modelId"].as_str(), q["limitTokens"].as_u64()),
            (Some("high"), Some("claude-b"), Some(200_000))
        );
        assert_eq!((q["remainingPercent"].as_f64(), q["remainingLabel"].as_str()), (Some(0.0), Some("0%")));
        tracker.set_thinking_level("codex", "low", None);
        assert_eq!(tracker.quota("codex").unwrap()["thinkingLevel"], "low");
    }

    #[test]
    fn the_read_only_view_never_writes_the_file() {
        let dir = util::test_dir("quota-read-only");
        let original =
            r#"{"codex":{"modelId":"o3","usedTokens":5000,"promptTokens":1,"completionTokens":2,"source":"pty-parsed","updatedAt":5}}"#;
        std::fs::write(dir.join("quota-usage.json"), original).unwrap();
        let mcp = Tracker::read_only(&dir);
        assert_eq!(mcp.quota("codex").unwrap()["usedTokens"], 5000, "it reads the kernel's figures");
        mcp.record_prompt("codex", "a prompt the MCP process saw", Some("o4"));
        mcp.record_stream_delta("codex", "streamed", None);
        mcp.reconcile("codex", "o4", Some(1), Some(1), 0);
        mcp.ingest_pty_chunk("codex", "tokens used 999999");
        mcp.flush();
        assert_eq!((mcp.planned_writes_done(), mcp.writers()), (0, vec![]), "no write now and none later");
        assert_eq!(std::fs::read_to_string(dir.join("quota-usage.json")).unwrap(), original);
        assert!(mcp.quota("codex").unwrap()["usedTokens"].as_u64().unwrap() >= 999_999, "figures stay in memory");

        let empty = util::test_dir("quota-read-only-empty");
        Tracker::read_only(&empty).record_prompt("claude", "hello", None);
        assert!(!empty.join("quota-usage.json").exists());
    }

    /// A write that fails is logged once and made up for by the next one, whoever does that.
    #[test]
    fn usage_that_could_not_be_written_is_logged_and_written_next_time() {
        let dir = util::test_dir("quota-fails");
        let file = dir.join("quota-usage.json");
        let tracker = Tracker::load(&dir);
        let pending = || tracker.inner.pending.load(Ordering::SeqCst);
        // Nothing can take the place of a folder that is not empty.
        let block = || std::fs::create_dir_all(file.join("in the way")).unwrap();
        crate::logging::taken_for_test();
        let mut used = 0;
        for next in ["flush", "planned"] {
            block();
            used += tracker.record_prompt("codex", "a prompt that was paid for", Some("o3"));
            assert!(pending(), "it waits for the next write");
            used += tracker.record_prompt("codex", "and another", None);
            let logged = crate::logging::taken_for_test();
            assert_eq!(logged.len(), 1, "once: {logged:?}");
            assert_eq!((&logged[0]["level"], &logged[0]["component"]), (&json!("WARN"), &json!("QUOTA")));
            assert_eq!(logged[0]["fields"]["path"], json!(file.to_string_lossy()));
            assert!(!logged[0]["fields"]["error"].as_str().unwrap().is_empty());
            assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1, "no temporary files left behind");
            assert_eq!(tracker.planned_writes_done(), 0, "nothing is planned for it alone");
            std::fs::remove_dir_all(&file).unwrap();
            if next == "flush" {
                tracker.flush();
            } else {
                used += tracker.record_stream_delta("codex", "streamed", None);
                assert_eq!(tracker.planned_writes_done(), 1);
            }
            assert_eq!(saved(&dir)["codex"]["usedTokens"], json!(used), "{next}");
            assert!(!pending());
            std::fs::remove_file(&file).unwrap();
        }
        assert!(crate::logging::taken_for_test().is_empty());
    }

    #[test]
    fn atomic_write_leaves_no_temp_files_and_reloads() {
        let dir = util::test_dir("quota-atomic");
        let tracker = Tracker::load(&dir);
        let est = tracker.record_prompt("claude", "first prompt", Some("claude-sonnet-4"));
        tracker.reconcile_telemetry(
            "claude",
            "claude-sonnet-4",
            &Telemetry { prompt_tokens: Some(42), completion_tokens: Some(18), total_tokens: Some(60), ..Telemetry::default() },
            est,
            0,
        );
        let files: Vec<String> =
            std::fs::read_dir(&dir).unwrap().filter_map(|e| e.ok()).map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        assert_eq!(files, vec!["quota-usage.json".to_string()], "no temporary files left behind");
        let reloaded = Tracker::load(&dir);
        let q = reloaded.quota("claude").unwrap();
        assert_eq!(
            (q["modelId"].as_str(), q["promptTokens"].as_u64(), q["completionTokens"].as_u64(), q["usedTokens"].as_u64()),
            (Some("claude-sonnet-4"), Some(42), Some(18), Some(60))
        );
    }

    #[test]
    fn clear_thinking_level_only_clears_thinking_level_without_persisting() {
        let dir = util::test_dir("quota-clear-thinking");
        let tracker = Tracker::load(&dir);
        tracker.clear_thinking_level("unknown", true);
        assert!(tracker.quota("unknown").is_none());

        // When no record existed before, drop_empty = true removes the empty record.
        tracker.set_thinking_level("qwen", "high", None);
        assert!(tracker.quota("qwen").is_some());
        tracker.clear_thinking_level("qwen", true);
        assert!(tracker.quota("qwen").is_none(), "empty record created solely for thinkingLevel must be removed");

        // When a record already existed (even with 0 usage), drop_empty = false keeps it.
        tracker.apply_cli_probe(vec![("codex", "o3".into(), 200_000)]);
        tracker.set_thinking_level("codex", "high", None);
        tracker.clear_thinking_level("codex", false);
        let codex = tracker.quota("codex").expect("prior 0-usage record must not be deleted");
        assert!(codex.get("thinkingLevel").is_none());

        let est = tracker.record_prompt("gemini", "hello", Some("gemini-2.5-pro"));
        assert!(est > 0);
        tracker.set_thinking_level("gemini", "high", None);
        let before = tracker.quota("gemini").unwrap();
        assert_eq!(before["thinkingLevel"], json!("high"));

        tracker.clear_thinking_level("gemini", false);
        let after = tracker.quota("gemini").unwrap();
        assert!(after.get("thinkingLevel").is_none(), "thinkingLevel must be cleared: {after}");
        assert_eq!(after["modelId"], before["modelId"]);
        assert_eq!(after["usedTokens"], before["usedTokens"]);
        assert_eq!(after["updatedAt"], before["updatedAt"]);
        assert!(!tracker.inner.pending.load(Ordering::SeqCst));
        assert_eq!(tracker.planned_writes_done(), 0);
    }

    #[test]
    fn clear_thinking_level_drop_empty_keeps_records_written_by_concurrent_refresh() {
        let dir = util::test_dir("quota-clear-concurrent");
        let tracker = Tracker::load(&dir);

        // 1. Concurrent apply_providers with Answer::NoLimit (0 usage, no balance, custom model/limit).
        tracker.set_thinking_level("api_nolimit", "high", None);
        let balances = BTreeMap::from([("p1".to_string(), Answer::NoLimit)]);
        let owners = BTreeMap::from([("api_nolimit".to_string(), "p1".to_string())]);
        tracker.apply_providers(&[("api_nolimit".into(), "deepseek-chat".into())], &balances, &owners);
        tracker.clear_thinking_level("api_nolimit", true);
        let q = tracker.quota("api_nolimit").expect("concurrent apply_providers (NoLimit) write must not be dropped");
        assert!(q.get("thinkingLevel").is_none());
        assert_eq!(q["modelId"], json!("deepseek-chat"));
        assert_eq!(q["source"], json!("session-budget"));

        // 2. Concurrent apply_providers without a provider (no balance queried).
        tracker.set_thinking_level("api_plain", "medium", None);
        tracker.apply_providers(&[("api_plain".into(), "custom-model".into())], &BTreeMap::new(), &BTreeMap::new());
        tracker.clear_thinking_level("api_plain", true);
        let q = tracker.quota("api_plain").expect("concurrent apply_providers (no provider) write must not be dropped");
        assert!(q.get("thinkingLevel").is_none());
        assert_eq!(q["modelId"], json!("custom-model"));

        // 3. Concurrent apply_cli_probe with the default model name (so `configured` stays None) and custom limit.
        let (default_codex, _) = default_model("codex").expect("codex has a default model");
        tracker.set_thinking_level("codex", "high", None);
        tracker.apply_cli_probe(vec![("codex", default_codex.to_string(), 321_000)]);
        tracker.clear_thinking_level("codex", true);
        let q = tracker.quota("codex").expect("concurrent apply_cli_probe write must not be dropped");
        assert!(q.get("thinkingLevel").is_none());
        assert_eq!(q["limitTokens"], json!(321_000));

        // 4. Pure thinking_level-only record (nobody else wrote to it) IS still dropped.
        tracker.set_thinking_level("pure_mention", "high", None);
        tracker.clear_thinking_level("pure_mention", true);
        assert!(tracker.quota("pure_mention").is_none());
    }
}
