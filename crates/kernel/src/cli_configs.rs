//! What the kernel reads from other AI tools' own config files, each only after the user agreed
//! to that source (sources.rs) and through `external_read` (documented paths, no symlink out of
//! the documented folder, size bound):
//! - the bindings of the local relay view (`scanCliConfigs` of local-relay-scanner.ts): current
//!   model, endpoint, and whether the tool goes through Magpie;
//! - the current model and context window of the quota view (`probeLocalCliModels` of
//!   model-quota-tracker.ts).
//!
//! Keys found in these files never leave the kernel; the only one kept is Magpie's local access
//! key, used for the probe of Magpie on this machine and for an import the user asks for.

use std::path::Path;

use regex::Regex;
use serde_json::Value;

use crate::external_read::read_text;

/// `normalizeUrl` of local-relay-scanner.ts.
pub fn normalize_url(raw: &str) -> Option<String> {
    let trimmed = raw.trim().trim_end_matches('/');
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

fn escape(key: &str) -> String {
    regex::escape(key)
}

/// The text before the first `[section]` header.
fn top_section(text: &str) -> &str {
    match Regex::new(r"(?m)^\s*\[").ok().and_then(|re| re.find(text)) {
        Some(m) => &text[..m.start()],
        None => text,
    }
}

/// `extractTopLevelTomlValue`.
pub fn toml_top_value(text: &str, key: &str) -> Option<String> {
    toml_field(top_section(text), key)
}

/// `extractTomlSection`: the body of `[header]` up to the next header.
pub fn toml_section<'a>(text: &'a str, header: &str) -> Option<&'a str> {
    let start = Regex::new(&format!(r"(?m)^\s*\[{}\]\s*$", escape(header))).ok()?.find(text)?;
    let rest = &text[start.end()..];
    Some(match Regex::new(r"(?m)^\s*\[").ok().and_then(|re| re.find(rest)) {
        Some(next) => &rest[..next.start()],
        None => rest,
    })
}

/// `extractTomlField`: `key = "value"` or `key = 'value'`.
pub fn toml_field(section: &str, key: &str) -> Option<String> {
    let re = Regex::new(&format!(r#"(?m)^\s*{}\s*=\s*["']([^"']+)["']"#, escape(key))).ok()?;
    let value = re.captures(section)?.get(1)?.as_str().trim();
    (!value.is_empty()).then(|| value.to_string())
}

fn json_file(home: &Path, parts: &[&str]) -> Option<Value> {
    serde_json::from_str(&read_text(home, parts)?).ok()
}

fn non_empty(value: &Value) -> Option<String> {
    value.as_str().map(str::trim).filter(|s| !s.is_empty()).map(str::to_string)
}

/// One tool's binding as the relay view sees it (`ParsedCliConfig`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Binding {
    pub agent_id: &'static str,
    pub agent_name: &'static str,
    pub base_url: Option<String>,
    pub current_model: Option<String>,
    pub magpie_base_url: Option<String>,
    pub magpie_api_key: Option<String>,
    pub via_magpie: bool,
    pub config_path: Option<String>,
}

fn path_text(home: &Path, parts: &[&str]) -> String {
    parts.iter().fold(home.to_path_buf(), |p, part| p.join(part)).to_string_lossy().into_owned()
}

/// `scanCliConfigs`: Claude Code, Codex, OpenCode, Aider, Antigravity and Grok, in that order.
pub fn relay_bindings(home: &Path, granted: &dyn Fn(&str) -> bool) -> Vec<Binding> {
    let mut out = Vec::new();

    let claude_parts = [".claude", "settings.json"];
    let mut claude =
        Binding { agent_id: "claude", agent_name: "Claude Code", config_path: Some(path_text(home, &claude_parts)), ..Default::default() };
    if granted("claude")
        && let Some(parsed) = json_file(home, &claude_parts)
    {
        claude.current_model = non_empty(&parsed["model"]);
        let env = &parsed["env"];
        let url = env["ANTHROPIC_BASE_URL"]
            .as_str()
            .filter(|s| !s.is_empty())
            .or_else(|| env["ANTHROPIC_API_URL"].as_str().filter(|s| !s.is_empty()));
        claude.base_url = url.and_then(normalize_url);
    }
    out.push(claude);

    let codex_parts = [".codex", "config.toml"];
    let mut codex =
        Binding { agent_id: "codex", agent_name: "Codex CLI", config_path: Some(path_text(home, &codex_parts)), ..Default::default() };
    if granted("codex")
        && let Some(raw) = read_text(home, &codex_parts)
    {
        codex.current_model = toml_top_value(&raw, "model");
        let magpie_url = toml_section(&raw, "model_providers.magpie").and_then(|s| toml_field(s, "base_url"));
        codex.magpie_base_url = magpie_url.as_deref().and_then(normalize_url);
        if let Some(active) = toml_top_value(&raw, "model_provider") {
            let url = toml_section(&raw, &format!("model_providers.{active}")).and_then(|s| toml_field(s, "base_url"));
            codex.base_url = url.as_deref().and_then(normalize_url);
        }
        if codex.base_url.is_none() {
            let custom = toml_section(&raw, "model_providers.custom").and_then(|s| toml_field(s, "base_url"));
            codex.base_url = custom.or(magpie_url).as_deref().and_then(normalize_url);
        }
    }
    out.push(codex);

    let mut opencode = Binding { agent_id: "opencode", agent_name: "OpenCode", ..Default::default() };
    if granted("opencode") {
        for parts in [[".config", "opencode", "opencode.json"], [".config", "opencode", "config.json"]] {
            if !crate::external_read::exists(home, &parts) {
                continue;
            }
            opencode.config_path = Some(path_text(home, &parts));
            let Some(parsed) = json_file(home, &parts) else { continue };
            opencode.current_model = non_empty(&parsed["model"]);
            let v1 = &parsed["provider"]["magpie"]["options"];
            let v2 = &parsed["providers"]["magpie"]["settings"];
            let url = v1["baseURL"].as_str().filter(|s| !s.is_empty()).or_else(|| v2["baseURL"].as_str().filter(|s| !s.is_empty()));
            let key = v1["apiKey"].as_str().filter(|s| !s.is_empty()).or_else(|| v2["apiKey"].as_str().filter(|s| !s.is_empty()));
            if let Some(url) = url {
                opencode.magpie_base_url = normalize_url(url);
                opencode.base_url = normalize_url(url);
            }
            opencode.magpie_api_key = key.map(str::to_string);
            break;
        }
    }
    out.push(opencode);

    let aider_parts = [".aider.conf.yml"];
    let mut aider =
        Binding { agent_id: "aider", agent_name: "Aider", config_path: Some(path_text(home, &aider_parts)), ..Default::default() };
    if granted("aider")
        && let Some(raw) = read_text(home, &aider_parts)
    {
        aider.current_model = yaml_value(&raw, "model");
        aider.base_url = yaml_value(&raw, "openai-api-base").as_deref().and_then(normalize_url);
    }
    out.push(aider);

    let agy_settings = [".gemini", "antigravity-cli", "settings.json"];
    let agy_magpie = [".gemini", "antigravity-cli", "magpie-settings.json"];
    let mut agy = Binding {
        agent_id: "antigravity",
        agent_name: "Antigravity CLI",
        config_path: Some(path_text(home, &agy_settings)),
        ..Default::default()
    };
    if granted("antigravity") {
        for parts in [agy_settings, agy_magpie] {
            let Some(parsed) = json_file(home, &parts) else { continue };
            if agy.current_model.is_none() {
                agy.current_model = non_empty(&parsed["model"]).or_else(|| non_empty(&parsed["defaultModel"]));
            }
            let url = non_empty(&parsed["baseUrl"]).or_else(|| non_empty(&parsed["apiEndpoint"]));
            if agy.base_url.is_none() {
                agy.base_url = url.as_deref().and_then(normalize_url);
            }
            let magpie_models =
                parsed["customModelsConfig"]["customModels"].as_object().is_some_and(|m| m.keys().any(|k| k.starts_with("magpie/")));
            if parts == agy_magpie || agy.current_model.as_deref().is_some_and(|m| m.starts_with("magpie/")) || magpie_models {
                agy.via_magpie = true;
                agy.config_path = Some(path_text(home, &parts));
            }
        }
    }
    out.push(agy);

    let grok_toml = [".grok", "config.toml"];
    let grok_json = [".grok", "settings.json"];
    let mut grok =
        Binding { agent_id: "grok", agent_name: "Grok CLI", config_path: Some(path_text(home, &grok_toml)), ..Default::default() };
    if granted("grok") {
        if crate::external_read::exists(home, &grok_toml) {
            if let Some(raw) = read_text(home, &grok_toml) {
                grok.current_model =
                    toml_section(&raw, "models").and_then(|s| toml_field(s, "default")).or_else(|| toml_top_value(&raw, "model"));
                let section_url = grok
                    .current_model
                    .as_ref()
                    .and_then(|m| toml_section(&raw, &format!("model.\"{m}\"")))
                    .and_then(|s| toml_field(s, "base_url"));
                let fallback = toml_field(&raw, "base_url");
                grok.base_url = section_url.or(fallback).as_deref().and_then(normalize_url);
                if grok.base_url.as_deref().is_some_and(|u| u.contains(":3425"))
                    || grok.current_model.as_deref().is_some_and(|m| m.starts_with("magpie/"))
                {
                    grok.via_magpie = true;
                    grok.magpie_base_url = grok.base_url.clone();
                }
            }
        } else if let Some(parsed) = json_file(home, &grok_json) {
            grok.config_path = Some(path_text(home, &grok_json));
            grok.current_model = non_empty(&parsed["model"]);
            grok.base_url = non_empty(&parsed["baseUrl"]).as_deref().and_then(normalize_url);
        }
    }
    out.push(grok);
    out
}

/// `key: value` of a YAML file at the start of a line (the TypeScript kernel's pattern).
fn yaml_value(text: &str, key: &str) -> Option<String> {
    let re = Regex::new(&format!(r#"(?m)^\s*{}\s*:\s*["']?([^\s"'#]+)["']?"#, escape(key))).ok()?;
    let value = re.captures(text)?.get(1)?.as_str().trim();
    (!value.is_empty()).then(|| value.to_string())
}

// ---------------------------------------------------------------------------------------------
// Quota view

/// `DEFAULT_CLI_MODELS`: model and context window used when nothing is configured.
pub const DEFAULT_CLI_MODELS: [(&str, &str, u64); 12] = [
    ("claude", "claude-sonnet-4-20250514", 200_000),
    ("codex", "o4-mini", 200_000),
    ("opencode", "opencode-default", 128_000),
    ("aider", "claude-3-7-sonnet", 128_000),
    ("antigravity", "gemini-2.5-pro", 1_000_000),
    ("grok", "grok-4", 256_000),
    ("cursor", "claude-sonnet-4", 200_000),
    ("codebuddy", "deepseek-v3", 128_000),
    ("gemini", "gemini-2.5-pro", 1_000_000),
    ("qwen", "qwen3-coder-plus", 256_000),
    ("kimi", "kimi-k2", 256_000),
    ("copilot", "claude-sonnet-4", 200_000),
];

pub fn default_model(agent: &str) -> Option<(&'static str, u64)> {
    DEFAULT_CLI_MODELS.iter().find(|(id, _, _)| *id == agent).map(|(_, m, l)| (*m, *l))
}

/// `inferModelContextLimit`.
pub fn infer_context_limit(model: &str) -> u64 {
    let lower = model.to_lowercase();
    let has = |s: &str| lower.contains(s);
    if has("claude") {
        200_000
    } else if has("gpt-5") || has("gpt-6") {
        256_000
    } else if has("o3") || has("o4") {
        200_000
    } else if has("gpt-4o") || has("gpt-4.1") {
        128_000
    } else if has("gemini") {
        1_000_000
    } else if has("grok-4") {
        256_000
    } else if has("grok") {
        131_072
    } else if has("qwen") || has("kimi") || has("moonshot") {
        256_000
    } else {
        128_000
    }
}

/// One probe result: the agent, its model and its context window.
pub type ModelProbe = (&'static str, String, u64);

fn env_model(env: &dyn Fn(&str) -> Option<String>, name: &str) -> Option<String> {
    env(name).filter(|v| !v.is_empty())
}

/// `probeLocalCliModels`: the model and window each CLI is configured with, in the TypeScript
/// kernel's order. `env` reads the kernel's own environment (`ANTHROPIC_MODEL`, …).
pub fn quota_models(home: &Path, granted: &dyn Fn(&str) -> bool, env: &dyn Fn(&str) -> Option<String>) -> Vec<ModelProbe> {
    let default = |id: &str| default_model(id).map(|(m, _)| m.to_string()).unwrap_or_default();
    let mut out: Vec<ModelProbe> = Vec::new();

    let mut claude_model = env_model(env, "ANTHROPIC_MODEL").unwrap_or_else(|| default("claude"));
    let mut claude_window = 200_000;
    if granted("claude")
        && let Some(parsed) = json_file(home, &[".claude", "settings.json"])
    {
        if let Some(m) = non_empty(&parsed["model"]) {
            claude_model = m;
        }
        if let Some(w) = parsed["autoCompactWindow"].as_f64().filter(|w| *w > 1000.0) {
            claude_window = w as u64;
        }
    }
    out.push(("claude", claude_model, claude_window));

    let mut codex_model = env_model(env, "OPENAI_MODEL").unwrap_or_else(|| default("codex"));
    if granted("codex")
        && let Some(raw) = read_text(home, &[".codex", "config.toml"])
        && let Some(m) = Regex::new(r#"(?m)^\s*model\s*=\s*["']([^"']+)["']"#).ok().and_then(|re| re.captures(&raw)).and_then(|c| c.get(1))
        && !m.as_str().trim().is_empty()
    {
        codex_model = m.as_str().trim().to_string();
    }
    let limit = infer_context_limit(&codex_model);
    out.push(("codex", codex_model, limit));

    let mut opencode_model = default("opencode");
    if granted("opencode") {
        for parts in [[".config", "opencode", "config.json"], [".config", "opencode", "opencode.json"]] {
            if let Some(m) = json_file(home, &parts).and_then(|p| non_empty(&p["model"])) {
                opencode_model = m;
                break;
            }
        }
    }
    let limit = infer_context_limit(&opencode_model);
    out.push(("opencode", opencode_model, limit));

    let mut aider_model = default("aider");
    if granted("aider")
        && let Some(m) = read_text(home, &[".aider.conf.yml"]).and_then(|raw| yaml_value(&raw, "model"))
    {
        aider_model = m;
    }
    let limit = infer_context_limit(&aider_model);
    out.push(("aider", aider_model, limit));

    let mut agy_model = env_model(env, "ANTIGRAVITY_MODEL").unwrap_or_default();
    if granted("antigravity") {
        for file in ["settings.json", "magpie-settings.json"] {
            if !agy_model.is_empty() {
                break;
            }
            if let Some(parsed) = json_file(home, &[".gemini", "antigravity-cli", file]) {
                agy_model = non_empty(&parsed["model"]).or_else(|| non_empty(&parsed["defaultModel"])).unwrap_or_default();
            }
        }
    }
    if agy_model.is_empty() {
        agy_model = default("antigravity");
    }
    let limit = infer_context_limit(&agy_model);
    out.push(("antigravity", agy_model, limit));

    let (grok_model, grok_window) = grok_probe(home, granted, env);
    out.push(("grok", grok_model, grok_window));

    let json_probes: [(&'static str, [&str; 2]); 5] = [
        ("cursor", [".cursor", "cli-config.json"]),
        ("codebuddy", [".codebuddy", "settings.json"]),
        ("gemini", [".gemini", "settings.json"]),
        ("qwen", [".qwen", "settings.json"]),
        ("copilot", [".copilot", "config.json"]),
    ];
    for (agent, parts) in json_probes {
        let mut model = default(agent);
        if granted(agent)
            && let Some(m) = json_file(home, &parts).and_then(|p| non_empty(&p["model"]).or_else(|| non_empty(&p["defaultModel"])))
        {
            model = m;
        }
        let limit = infer_context_limit(&model);
        out.push((agent, model, limit));
    }

    let mut kimi_model = env_model(env, "KIMI_MODEL").unwrap_or_else(|| default("kimi"));
    if granted("kimi")
        && let Some(raw) = read_text(home, &[".kimi", "config.toml"])
        && let Some(m) = Regex::new(r#"(?m)^\s*(?:default_model|model)\s*=\s*["']([^"']+)["']"#)
            .ok()
            .and_then(|re| re.captures(&raw))
            .and_then(|c| c.get(1))
        && !m.as_str().trim().is_empty()
    {
        kimi_model = m.as_str().trim().to_string();
    }
    let limit = infer_context_limit(&kimi_model);
    out.push(("kimi", kimi_model, limit));
    out
}

fn grok_probe(home: &Path, granted: &dyn Fn(&str) -> bool, env: &dyn Fn(&str) -> Option<String>) -> (String, u64) {
    let mut model = env_model(env, "GROK_MODEL").unwrap_or_default();
    let mut window = 0u64;
    if granted("grok") {
        if crate::external_read::exists(home, &[".grok", "config.toml"]) {
            if let Some(raw) = read_text(home, &[".grok", "config.toml"]) {
                if model.is_empty() {
                    model = toml_section(&raw, "models")
                        .and_then(|s| toml_field(s, "default"))
                        .or_else(|| {
                            let re = Regex::new(r#"(?m)^\s*(?:default|model)\s*=\s*["']([^"']+)["']"#).ok()?;
                            re.captures(top_section(&raw))?.get(1).map(|m| m.as_str().trim().to_string()).filter(|m| !m.is_empty())
                        })
                        .unwrap_or_default();
                }
                if !model.is_empty()
                    && let Some(section) = toml_section(&raw, &format!("model.\"{model}\""))
                    && let Some(c) = Regex::new(r"(?m)^\s*context_window\s*=\s*(\d+)").ok().and_then(|re| re.captures(section))
                    && let Ok(v) = c[1].parse::<u64>()
                    && v > 1000
                {
                    window = v;
                }
            }
        } else if model.is_empty()
            && let Some(m) = json_file(home, &[".grok", "settings.json"]).and_then(|p| non_empty(&p["model"]))
        {
            model = m;
        }
    }
    if model.is_empty() {
        model = default_model("grok").map(|(m, _)| m.to_string()).unwrap_or_default();
    }
    let limit = if window > 0 { window } else { infer_context_limit(&model) };
    (model, limit)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn toml_helpers_match_the_typescript_patterns() {
        let text = "model = \"gpt-5\"\nmodel_provider = 'relay'\n[model_providers.relay]\nbase_url = \"http://127.0.0.1:8787/v1/\"\n[other]\nmodel = \"x\"\n";
        assert_eq!(toml_top_value(text, "model").as_deref(), Some("gpt-5"));
        assert_eq!(toml_top_value(text, "model_provider").as_deref(), Some("relay"));
        let section = toml_section(text, "model_providers.relay").unwrap();
        assert_eq!(toml_field(section, "base_url").as_deref(), Some("http://127.0.0.1:8787/v1/"));
        assert!(toml_section(text, "missing").is_none());
        assert_eq!(yaml_value("# c\nmodel: 'sonnet' # x\n", "model").as_deref(), Some("sonnet"));
    }

    #[test]
    fn nothing_is_read_without_consent_and_keys_stay_out_of_bindings() {
        let home = crate::util::test_dir("cli-configs");
        fs::create_dir_all(home.join(".codex")).unwrap();
        fs::write(
            home.join(".codex").join("config.toml"),
            "model = \"o3\"\nmodel_provider = \"magpie\"\n[model_providers.magpie]\nbase_url = \"http://127.0.0.1:3425/v1\"\n",
        )
        .unwrap();
        fs::create_dir_all(home.join(".config").join("opencode")).unwrap();
        fs::write(
            home.join(".config").join("opencode").join("opencode.json"),
            r#"{"model":"magpie/x","provider":{"magpie":{"options":{"baseURL":"http://127.0.0.1:3425/v1","apiKey":"mk-1"}}}}"#,
        )
        .unwrap();

        let none = relay_bindings(&home, &|_| false);
        assert_eq!(none.len(), 6);
        assert!(none.iter().all(|b| b.current_model.is_none() && b.base_url.is_none() && b.magpie_api_key.is_none()));

        let all = relay_bindings(&home, &|_| true);
        let codex = &all[1];
        assert_eq!(codex.current_model.as_deref(), Some("o3"));
        assert_eq!(codex.base_url.as_deref(), Some("http://127.0.0.1:3425/v1"));
        assert_eq!(codex.magpie_base_url.as_deref(), Some("http://127.0.0.1:3425/v1"));
        assert_eq!(all[2].magpie_api_key.as_deref(), Some("mk-1"));

        let env = |_: &str| None;
        let models = quota_models(&home, &|_| false, &env);
        assert_eq!(models.len(), 12);
        assert_eq!(models[1], ("codex", "o4-mini".to_string(), 200_000));
        let granted = quota_models(&home, &|id| id == "codex", &env);
        assert_eq!(granted[1], ("codex", "o3".to_string(), 200_000));
        let from_env = quota_models(&home, &|_| false, &|k| (k == "ANTHROPIC_MODEL").then(|| "claude-x".to_string()));
        assert_eq!(from_env[0].1, "claude-x");
    }

    #[test]
    fn context_limits_follow_the_model_family() {
        assert_eq!(infer_context_limit("Claude-Opus"), 200_000);
        assert_eq!(infer_context_limit("gpt-4o-mini"), 128_000);
        assert_eq!(infer_context_limit("grok-3"), 131_072);
        assert_eq!(infer_context_limit("unknown"), 128_000);
    }
}
