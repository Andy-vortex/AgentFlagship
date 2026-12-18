//! Local relays: Magpie, CC Switch and other gateways on this machine that the CLIs are pointed
//! at (`LocalRelayScanner` of scanner/local-relay-scanner.ts), the import of one as a provider and
//! the per-CLI model override.
//!
//! Other tools' files are read only after the user granted their source, and only inside the
//! documented folders (external_read.rs). Model lists are asked only from addresses on this
//! machine (loopback http or https): the TypeScript scanner also asks an address it finds in a
//! config file elsewhere, which this kernel does not (open-questions.md). Keys found in those files
//! are never part of an answer or event.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use serde_json::{Map, Value, json};

use crate::cli_configs::{self, Binding};
use crate::net::{self, Request};
use crate::orchestrator::routing;
use crate::util;

pub mod ccswitch;
mod routes;

pub use routes::routes;

const PROBE_TIMEOUT: Duration = Duration::from_millis(2500);
const CACHE_MS: i64 = 5_000;
/// Scans voided by a consent change before one is kept.
const SCAN_ATTEMPTS: usize = 3;

pub use cli_configs::normalize_url;

/// `extractOrigin`: scheme, host and a non-default port.
pub fn origin(raw: Option<&str>) -> Option<String> {
    let norm = normalize_url(raw?)?;
    let url = reqwest::Url::parse(&norm).ok()?;
    let host = url.host_str()?;
    Some(match url.port() {
        Some(port) => format!("{}://{host}:{port}", url.scheme()),
        None => format!("{}://{host}", url.scheme()),
    })
}

/// `toOpenAiV1BaseUrl`.
pub fn openai_v1(raw: &str) -> String {
    let norm = normalize_url(raw).unwrap_or_else(|| raw.trim().to_string());
    if norm.to_lowercase().ends_with("/v1") {
        return norm;
    }
    match origin(Some(&norm)) {
        Some(o) => format!("{o}/v1"),
        None => format!("{norm}/v1"),
    }
}

/// `isLocalHostnameUrl`.
fn is_local_name(raw: Option<&str>) -> bool {
    let Some(o) = origin(raw) else { return false };
    reqwest::Url::parse(&o)
        .ok()
        .and_then(|u| u.host_str().map(str::to_lowercase))
        .is_some_and(|h| matches!(h.as_str(), "127.0.0.1" | "localhost" | "::1" | "[::1]"))
}

/// Whether a relay address is on this machine (loopback, `*.localhost` included).
/// Magpie and other relays are used with a key, and the consent text speaks of relays on this
/// machine, so an address elsewhere is never probed, sent a key or imported.
fn on_this_machine(raw: &str) -> bool {
    origin(Some(raw)).and_then(|o| reqwest::Url::parse(&o).ok()).and_then(|u| u.host_str().map(net::is_loopback_host)).unwrap_or(false)
}

/// The summary of a relay whose address is elsewhere.
fn elsewhere_summary(name: &str, address: &str) -> String {
    let host = origin(Some(address)).unwrap_or_else(|| address.to_string());
    format!("{name} 的地址不在本机（{host}），不会探测，也不会把密钥发过去")
}

/// `inferModelInfo`.
pub fn model_info(model: &str) -> Value {
    let (tier, _) = routing::classify(model);
    let label = match tier {
        "free" => "免费模型",
        "flagship" => "旗舰思考模型",
        "cheap" => "便宜经济模型",
        _ => "标准模型",
    };
    let mut m = Map::new();
    m.insert("modelId".into(), json!(model));
    m.insert("tier".into(), json!(tier));
    m.insert("label".into(), json!(label));
    if let Some(slash) = model.find('/').filter(|i| *i > 0)
        && let group = model[..slash].trim()
        && !group.is_empty()
    {
        m.insert("sourceGroup".into(), json!(group));
    }
    Value::Object(m)
}

/// `probeOpenAiModels`, asked only of an address on this machine.
async fn probe(base_url: &str, key: Option<&str>) -> (bool, Vec<Value>) {
    let endpoint = format!("{}/models", openai_v1(base_url));
    let local = net::check_address(&endpoint).ok().is_some_and(|u| u.host_str().is_some_and(net::is_loopback_host));
    if !local {
        return (false, Vec::new());
    }
    let mut request = Request::get(&endpoint, PROBE_TIMEOUT);
    if let Some(key) = key.filter(|k| !k.is_empty()) {
        request = request.header("authorization", format!("Bearer {key}"));
    }
    let Ok(answer) = net::send(request).await else { return (false, Vec::new()) };
    if !answer.ok() {
        return (false, Vec::new());
    }
    let Some(payload) = answer.json() else { return (false, Vec::new()) };
    let mut ids: Vec<String> = Vec::new();
    for item in payload["data"].as_array().into_iter().flatten() {
        let id = match item {
            Value::String(s) => s.trim().to_string(),
            other => match &other["id"] {
                Value::Null => String::new(),
                Value::String(s) => s.trim().to_string(),
                v => v.to_string(),
            },
        };
        if !id.is_empty() && !ids.contains(&id) {
            ids.push(id);
        }
    }
    (true, ids.iter().map(|m| model_info(m)).collect())
}

fn relay(
    id: &str,
    kind: &str,
    name: &str,
    installed: bool,
    online: bool,
    base_url: Option<&str>,
    config_path: Option<&str>,
) -> Map<String, Value> {
    let mut m = Map::new();
    m.insert("id".into(), json!(id));
    m.insert("kind".into(), json!(kind));
    m.insert("name".into(), json!(name));
    m.insert("installed".into(), json!(installed));
    m.insert("online".into(), json!(online));
    if let Some(url) = base_url {
        m.insert("baseUrl".into(), json!(url));
    }
    if let Some(path) = config_path {
        m.insert("configPath".into(), json!(path));
    }
    m
}

fn finish(mut m: Map<String, Value>, models: Vec<Value>, channels: Vec<Value>, bound: Vec<&str>, summary: String, at: i64) -> Value {
    m.insert("models".into(), Value::Array(models));
    m.insert("channels".into(), Value::Array(channels));
    m.insert("boundClis".into(), json!(bound));
    m.insert("summary".into(), json!(summary));
    m.insert("scannedAt".into(), json!(at));
    Value::Object(m)
}

/// Where application bundles are looked for (`/Applications` on macOS only).
fn applications_dir() -> Option<PathBuf> {
    cfg!(target_os = "macos").then(|| PathBuf::from("/Applications"))
}

fn app_exists(name: &str) -> bool {
    applications_dir().is_some_and(|d| d.join(name).exists())
}

/// A raw scan: relays and bindings before the providers and overrides are laid over them.
#[derive(Clone)]
struct Raw {
    relays: Vec<Value>,
    bindings: Vec<Value>,
    scanned_at: i64,
}

/// The last scan (reused for five seconds) and the Magpie key seen in OpenCode's config.
#[derive(Default)]
pub struct Cache {
    last: Mutex<Option<Raw>>,
    magpie_key: Mutex<Option<String>>,
    /// Bumped by every consent change.
    generation: AtomicU64,
}

impl Cache {
    /// `forget`: after a consent change nothing read under the old consent is reused.
    /// A scan still running keeps nothing (its generation is past).
    pub fn forget(&self) {
        let mut last = self.last.lock().unwrap_or_else(|p| p.into_inner());
        self.generation.fetch_add(1, Ordering::SeqCst);
        *last = None;
        *self.magpie_key.lock().unwrap_or_else(|p| p.into_inner()) = None;
    }

    fn generation(&self) -> u64 {
        self.generation.load(Ordering::SeqCst)
    }

    /// Keeps a scan begun at `generation`, unless the consent changed since: then what it read
    /// is dropped and `false` returned. Checked and stored under the same lock as [`Cache::forget`].
    fn keep(&self, generation: u64, raw: Raw, magpie_key: Option<String>) -> bool {
        let mut last = self.last.lock().unwrap_or_else(|p| p.into_inner());
        if self.generation.load(Ordering::SeqCst) != generation {
            return false;
        }
        if let Some(key) = magpie_key {
            *self.magpie_key.lock().unwrap_or_else(|p| p.into_inner()) = Some(key);
        }
        *last = Some(raw);
        true
    }

    fn has_snapshot(&self) -> bool {
        self.last.lock().unwrap_or_else(|p| p.into_inner()).is_some()
    }

    fn magpie_key(&self) -> String {
        self.magpie_key.lock().unwrap_or_else(|p| p.into_inner()).clone().unwrap_or_else(|| "magpie".into())
    }
}

struct Files {
    bindings: Vec<Binding>,
    ccswitch: Option<ccswitch::Contents>,
    ccswitch_exists: bool,
    ccswitch_granted: bool,
    ccswitch_path: String,
}

fn read_files(home: &Path, grants: &[String]) -> Files {
    let granted = |id: &str| grants.iter().any(|g| g == id);
    let bindings = cli_configs::relay_bindings(home, &granted);
    let path = ccswitch::db_path(home);
    let exists = path.exists();
    let ccswitch_granted = granted("cc-switch");
    Files {
        bindings,
        ccswitch: (exists && ccswitch_granted).then(|| ccswitch::read(home)),
        ccswitch_exists: exists,
        ccswitch_granted,
        ccswitch_path: path.to_string_lossy().into_owned(),
    }
}

async fn scan_magpie(bindings: &[Binding], key: &str, at: i64) -> Value {
    let app = app_exists("magpie.app");
    let port = regex::Regex::new(r":3425\b").expect("port pattern");
    let discovered = bindings
        .iter()
        .find_map(|b| b.magpie_base_url.clone())
        .or_else(|| bindings.iter().find_map(|b| b.base_url.clone().filter(|u| port.is_match(u))));
    let origin_url = origin(discovered.as_deref()).or_else(|| app.then(|| "http://127.0.0.1:3425".to_string()));
    let v1 = origin_url.as_ref().map(|o| format!("{o}/v1"));
    let key = bindings.iter().find_map(|b| b.magpie_api_key.clone()).unwrap_or_else(|| key.to_string());
    let elsewhere = v1.as_deref().filter(|url| !on_this_machine(url));
    let (online, models) = match &v1 {
        Some(url) if elsewhere.is_none() => probe(url, Some(&key)).await,
        _ => (false, Vec::new()),
    };
    let bound: Vec<&str> = bindings
        .iter()
        .filter(|b| b.via_magpie || (origin_url.is_some() && origin(b.base_url.as_deref()) == origin_url))
        .map(|b| b.agent_id)
        .collect();
    let installed = app || discovered.is_some() || online;
    let summary = if let Some(address) = elsewhere {
        elsewhere_summary("Magpie", address)
    } else if !installed {
        "未检测到本机安装 Magpie".to_string()
    } else if online {
        format!("在线运行中 · 探测到 {} 个可调度模型 · 已接管 {} 个 CLI", models.len(), bound.len())
    } else {
        "已安装配置但网关当前未响应，请确认 Magpie 是否已启动".to_string()
    };
    let config = bindings.iter().find(|b| b.agent_id == "opencode").and_then(|b| b.config_path.clone());
    finish(relay("magpie", "magpie", "Magpie", installed, online, v1.as_deref(), config.as_deref()), models, Vec::new(), bound, summary, at)
}

async fn scan_ccswitch(files: &Files, at: i64) -> Value {
    let app = app_exists("CC Switch.app");
    let installed = app || files.ccswitch_exists;
    let path = Some(files.ccswitch_path.as_str());
    let empty = |summary: &str| {
        finish(relay("cc-switch", "cc-switch", "CC Switch", installed, false, None, path), vec![], vec![], vec![], summary.into(), at)
    };
    if files.ccswitch_exists && !files.ccswitch_granted {
        return empty("检测到 CC Switch；你同意读取它的数据后才会显示渠道");
    }
    let Some(contents) = files.ccswitch.as_ref().filter(|_| files.ccswitch_exists) else {
        return empty(if app { "已安装 CC Switch，但尚未生成本地数据库" } else { "未检测到 CC Switch" });
    };
    let mut models: Vec<String> = Vec::new();
    for ch in &contents.channels {
        for m in ch.model_id.iter().chain(ch.models.iter()) {
            if !models.contains(m) {
                models.push(m.clone());
            }
        }
    }
    let elsewhere = contents.proxy_base_url.as_deref().filter(|url| contents.proxy_enabled && !on_this_machine(url));
    let online = match (&contents.proxy_base_url, contents.proxy_enabled) {
        (Some(url), true) if elsewhere.is_none() => probe(url, None).await.0,
        _ => false,
    };
    let cc_origin = origin(contents.proxy_base_url.as_deref());
    let bound: Vec<&str> =
        files.bindings.iter().filter(|b| cc_origin.is_some() && origin(b.base_url.as_deref()) == cc_origin).map(|b| b.agent_id).collect();
    let active = contents.channels.iter().filter(|c| c.is_current).count();
    let total = contents.channels.len();
    let summary = if let Some(address) = elsewhere {
        format!("{} · {total} 个渠道 ({active} 个当前激活)", elsewhere_summary("CC Switch 接管代理", address))
    } else if contents.proxy_enabled {
        format!("本地接管代理{} · {total} 个渠道 ({active} 个当前激活)", if online { "在线" } else { "未响应" })
    } else {
        format!("已管理 {total} 个渠道 ({active} 个当前激活 · 直连管理模式)")
    };
    let channels = contents.channels.iter().map(ccswitch::Channel::to_json).collect();
    let base = relay("cc-switch", "cc-switch", "CC Switch", true, online, contents.proxy_base_url.as_deref(), path);
    finish(base, models.iter().map(|m| model_info(m)).collect(), channels, bound, summary, at)
}

async fn scan_generic(bindings: &[Binding], known: Vec<String>, at: i64) -> Vec<Value> {
    let mut seen = known;
    let mut out = Vec::new();
    for b in bindings {
        if !is_local_name(b.base_url.as_deref()) {
            continue;
        }
        let Some(o) = origin(b.base_url.as_deref()) else { continue };
        if seen.contains(&o) {
            continue;
        }
        seen.push(o.clone());
        let v1 = format!("{o}/v1");
        let (online, models) = probe(&v1, None).await;
        let bound: Vec<&str> =
            bindings.iter().filter(|c| origin(c.base_url.as_deref()).as_deref() == Some(o.as_str())).map(|c| c.agent_id).collect();
        let url = reqwest::Url::parse(&o).ok();
        let port = url.as_ref().and_then(reqwest::Url::port).map_or_else(|| "80".to_string(), |p| p.to_string());
        let host = url
            .as_ref()
            .and_then(|u| u.host_str().map(|h| u.port().map_or_else(|| h.to_string(), |p| format!("{h}:{p}"))))
            .unwrap_or_default();
        let summary = if online {
            format!("在线 · 探测到 {} 个模型", models.len())
        } else {
            "在 CLI 配置中检测到本地代理地址，当前未响应".to_string()
        };
        let base = relay(&format!("local-{port}"), "generic-local", &format!("本地代理 ({host})"), true, online, Some(&v1), None);
        out.push(finish(base, models, Vec::new(), bound, summary, at));
    }
    out
}

/// A full scan; files are read off the async threads.
async fn scan_now(state: &crate::server::Shared) -> crate::error::ApiResult<Raw> {
    // A consent change during the scan voids it; scan again under the new consent.
    for _ in 0..SCAN_ATTEMPTS {
        let generation = state.relays.generation();
        let (raw, key) = scan_once(state).await?;
        if state.relays.keep(generation, raw.clone(), key) {
            return Ok(raw);
        }
    }
    Err(crate::error::ApiError::internal("本地中转扫描期间读取授权一直在变化，请稍后重新扫描"))
}

/// One scan under the consent of the moment, and the Magpie key it found.
async fn scan_once(state: &crate::server::Shared) -> crate::error::ApiResult<(Raw, Option<String>)> {
    let grants: Vec<String> = state.db.call(|conn| crate::repo::source_grants(conn)).await?.into_iter().map(|(id, _)| id).collect();
    let home = state.home.clone();
    let files = tokio::task::spawn_blocking(move || read_files(&home, &grants))
        .await
        .map_err(|e| crate::error::ApiError::internal(format!("relay scan: {e}")))?;
    let found = files.bindings.iter().find_map(|b| b.magpie_api_key.clone());
    let key = found.clone().unwrap_or_else(|| state.relays.magpie_key());
    Ok((build(&files, &key).await, found))
}

/// The relays and bindings for what was read.
async fn build(files: &Files, magpie_key: &str) -> Raw {
    let at = util::now_ms();
    let magpie = scan_magpie(&files.bindings, magpie_key, at).await;
    let cc = scan_ccswitch(files, at).await;
    let known: Vec<String> = [&magpie, &cc].iter().filter_map(|r| origin(r["baseUrl"].as_str())).collect();
    let generic = scan_generic(&files.bindings, known, at).await;
    let mut relays = vec![magpie.clone(), cc];
    relays.extend(generic);
    let bindings = files
        .bindings
        .iter()
        .map(|b| {
            let resolved = b.base_url.clone().or_else(|| b.via_magpie.then(|| magpie["baseUrl"].as_str().map(str::to_string)).flatten());
            let cli_origin = origin(resolved.as_deref());
            let matched = match &cli_origin {
                Some(o) => relays.iter().find(|r| origin(r["baseUrl"].as_str()).as_ref() == Some(o)).map(|r| r["id"].clone()),
                None => b.via_magpie.then(|| magpie["id"].clone()),
            };
            let mut m = Map::new();
            m.insert("agentId".into(), json!(b.agent_id));
            m.insert("agentName".into(), json!(b.agent_name));
            if let Some(url) = resolved {
                m.insert("baseUrl".into(), json!(url));
            }
            if let Some(model) = &b.current_model {
                m.insert("currentModel".into(), json!(model));
            }
            if let Some(id) = matched {
                m.insert("viaRelayId".into(), id);
            }
            Value::Object(m)
        })
        .collect();
    Raw { relays, bindings, scanned_at: at }
}

/// `enrichSnapshot`: which relay a saved provider already points at, and the CLI overrides.
fn enrich(raw: &Raw, providers: &[Value], overrides: &Map<String, Value>) -> Value {
    let mut by_url: HashMap<String, String> = HashMap::new();
    for p in providers {
        let id = p["id"].as_str().unwrap_or_default().to_string();
        let base = p["baseUrl"].as_str();
        if let Some(norm) = base.and_then(normalize_url) {
            by_url.insert(norm, id.clone());
        }
        if let Some(o) = origin(base) {
            by_url.entry(o).or_insert(id);
        }
    }
    let relays: Vec<Value> = raw
        .relays
        .iter()
        .map(|relay| {
            let base = relay["baseUrl"].as_str();
            let imported =
                base.and_then(normalize_url).and_then(|n| by_url.get(&n)).or_else(|| origin(base).and_then(|o| by_url.get(&o))).or_else(
                    || {
                        relay["channels"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .find_map(|ch| ch["baseUrl"].as_str().and_then(normalize_url).and_then(|n| by_url.get(&n)))
                    },
                );
            let mut out = relay.clone();
            if let Some(id) = imported {
                out["importedProviderId"] = json!(id);
            }
            out
        })
        .collect();
    let bindings: Vec<Value> = raw
        .bindings
        .iter()
        .map(|b| {
            let mut out = b.clone();
            if let Some(model) = b["agentId"].as_str().and_then(|id| overrides.get(id)) {
                out["overrideModel"] = model.clone();
            }
            out
        })
        .collect();
    json!({ "relays": relays, "cliBindings": bindings, "cliModelOverrides": overrides, "scannedAt": raw.scanned_at })
}

/// `scan`: the cached scan when it is under five seconds old and `force` is not set.
pub async fn snapshot(state: &crate::server::Shared, force: bool) -> crate::error::ApiResult<Value> {
    let cached = state.relays.last.lock().unwrap_or_else(|p| p.into_inner()).clone();
    let raw = match cached {
        Some(raw) if !force && util::now_ms() - raw.scanned_at < CACHE_MS => raw,
        _ => scan_now(state).await?,
    };
    let secrets = state.secrets.clone();
    let (providers, overrides) =
        state.db.call(move |conn| Ok((crate::repo::list_providers(conn, &secrets)?, crate::repo::cli_model_overrides(conn)?))).await?;
    Ok(enrich(&raw, &providers, &overrides))
}

/// A rescan in the background (after `POST /api/agents/scan`); failures are only logged.
pub async fn rescan(state: crate::server::Shared) {
    if let Err(error) = scan_now(&state).await {
        crate::logging::warn("RELAY", "本地中转扫描失败", json!({ "error": error.message }));
    }
}

#[cfg(test)]
mod tests;
