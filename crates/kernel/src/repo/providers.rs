//! Providers (API keys sealed with secret.rs, never returned in plain text) and the custom API
//! agents that use them (queries-settings.ts).

use rusqlite::types::ValueRef;
use rusqlite::{Connection, OptionalExtension, Row, params};
use serde_json::{Map, Value, json};

use super::{int, number, opt_text, parse_json, put_opt, text};
use crate::error::{ApiError, ApiResult};
use crate::secret::{SecretBox, mask_api_key};
use crate::util;

fn map_provider(row: &Row, secrets: &SecretBox, masked_only: bool) -> Value {
    let id = text(row, "id");
    let raw_key = secrets.open_or_empty(&id, &text(row, "api_key"));
    let masked = mask_api_key(&raw_key);
    let kind = match row.get_ref("type") {
        Ok(ValueRef::Text(b)) => String::from_utf8_lossy(b).into_owned(),
        _ => "openai-compatible".into(),
    };
    let mut p = Map::new();
    p.insert("id".into(), json!(id));
    p.insert("name".into(), json!(text(row, "name")));
    p.insert("type".into(), json!(kind));
    p.insert("baseUrl".into(), json!(text(row, "base_url")));
    p.insert("apiKey".into(), json!(if masked_only { masked.clone() } else { raw_key }));
    p.insert("maskedApiKey".into(), json!(masked));
    p.insert("models".into(), parse_json(row, "models_json").unwrap_or(json!([])));
    put_opt(&mut p, "selectedModel", opt_text(row, "selected_model"));
    p.insert("isVerified".into(), json!(int(row, "is_verified", 0) != 0));
    p.insert("updatedAt".into(), number(row, "updated_at", 0));
    Value::Object(p)
}

/// Providers with their keys opened, for outbound calls only; never put into an answer or event.
pub fn providers_with_keys(conn: &Connection, secrets: &SecretBox) -> ApiResult<Vec<Value>> {
    let mut stmt = conn.prepare_cached("SELECT * FROM providers ORDER BY updated_at DESC")?;
    let rows = stmt.query_map([], |row| Ok(map_provider(row, secrets, false)))?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// `getProviderRawById`: one provider with its key opened (outbound calls only).
pub fn provider_with_key(conn: &Connection, secrets: &SecretBox, id: &str) -> ApiResult<Option<Value>> {
    Ok(conn.query_row("SELECT * FROM providers WHERE id = ?", [id], |row| Ok(map_provider(row, secrets, false))).optional()?)
}

/// Providers with masked keys only (the only form that leaves the kernel).
pub fn list_providers(conn: &Connection, secrets: &SecretBox) -> ApiResult<Vec<Value>> {
    let mut stmt = conn.prepare_cached("SELECT * FROM providers ORDER BY updated_at DESC")?;
    let rows = stmt.query_map([], |row| Ok(map_provider(row, secrets, true)))?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// Whether a provider can serve an API agent (`apiKey` present or verified) and its selected model.
pub fn provider_readiness(conn: &Connection, secrets: &SecretBox) -> ApiResult<Vec<(String, bool, Option<String>)>> {
    let mut stmt = conn.prepare_cached("SELECT * FROM providers")?;
    let rows = stmt.query_map([], |row| {
        let p = map_provider(row, secrets, false);
        let ready = !p["apiKey"].as_str().unwrap_or_default().is_empty() || p["isVerified"].as_bool().unwrap_or(false);
        Ok((p["id"].as_str().unwrap_or_default().to_string(), ready, p["selectedModel"].as_str().map(str::to_string)))
    })?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// Providers as routing reads them: no key, only `hasKey` beside `isVerified`.
pub fn routing_providers(conn: &Connection, secrets: &SecretBox) -> ApiResult<Vec<Value>> {
    let mut stmt = conn.prepare_cached("SELECT * FROM providers ORDER BY updated_at DESC")?;
    let rows = stmt.query_map([], |row| {
        let mut p = map_provider(row, secrets, false);
        let has_key = !p["apiKey"].as_str().unwrap_or_default().trim().is_empty();
        if let Value::Object(map) = &mut p {
            map.remove("apiKey");
            map.remove("maskedApiKey");
            map.insert("hasKey".into(), json!(has_key));
        }
        Ok(p)
    })?;
    Ok(rows.collect::<Result<_, _>>()?)
}

pub struct ProviderInput {
    pub id: Option<String>,
    pub name: String,
    pub kind: String,
    pub base_url: String,
    pub api_key: String,
    pub models: Option<Vec<String>>,
    pub selected_model: Option<String>,
    pub is_verified: Option<bool>,
}

/// Comparable endpoint: `normalizeProviderEndpoint` without a URL parser (scheme and host lower
/// case, default port and trailing slashes dropped).
pub fn normalize_endpoint(raw: &str) -> String {
    let trimmed = raw.trim();
    let Some((scheme, rest)) = trimmed.split_once("://") else { return trimmed.trim_end_matches('/').to_string() };
    let scheme = scheme.to_ascii_lowercase();
    let (authority, tail) = match rest.find(['/', '?', '#']) {
        Some(i) => rest.split_at(i),
        None => (rest, ""),
    };
    let mut host = authority.rsplit('@').next().unwrap_or_default().to_ascii_lowercase();
    for (s, port) in [("http", ":80"), ("https", ":443")] {
        if scheme == s && host.ends_with(port) {
            host.truncate(host.len() - port.len());
        }
    }
    let tail = tail.split('#').next().unwrap_or_default();
    let (path, query) = match tail.split_once('?') {
        Some((p, q)) => (p, format!("?{q}")),
        None => (tail, String::new()),
    };
    let query = if query == "?" { String::new() } else { query };
    format!("{scheme}://{host}{}{query}", path.trim_end_matches('/'))
}

/// `upsertProvider`: a masked or empty key keeps the stored value, but only for the same endpoint.
pub fn upsert_provider(conn: &Connection, secrets: &SecretBox, input: ProviderInput) -> ApiResult<Value> {
    let now = util::now_ms();
    let existing: Option<(Value, String)> = match &input.id {
        Some(id) => conn
            .query_row("SELECT * FROM providers WHERE id = ?", [id], |row| Ok((map_provider(row, secrets, false), text(row, "api_key"))))
            .optional()?,
        None => None,
    };
    let id = match (&existing, &input.id) {
        (Some((p, _)), _) => p["id"].as_str().unwrap_or_default().to_string(),
        (None, Some(id)) => id.clone(),
        (None, None) => format!("prov_{}", util::uuid_prefix(8)),
    };
    let incoming = input.api_key.trim().to_string();
    let keep = existing.is_some() && (incoming.is_empty() || incoming.contains("****"));
    if let (true, Some((p, _))) = (keep, &existing) {
        let had_key = !p["apiKey"].as_str().unwrap_or_default().is_empty();
        if had_key && normalize_endpoint(p["baseUrl"].as_str().unwrap_or_default()) != normalize_endpoint(&input.base_url) {
            return Err(ApiError::bad_request("更改了 Base URL，请重新填写 API Key", "API_KEY_REQUIRED"));
        }
    }
    let stored_key = match (&existing, keep) {
        (Some((_, stored)), true) => stored.clone(),
        _ => secrets.seal(&incoming).map_err(|e| ApiError::internal(format!("seal: {e}")))?,
    };
    let previous_models: Vec<Value> = existing.as_ref().and_then(|(p, _)| p["models"].as_array().cloned()).unwrap_or_default();
    let models: Vec<Value> = match input.models {
        Some(m) if !m.is_empty() => m.into_iter().map(Value::from).collect(),
        _ => previous_models,
    };
    let selected = input
        .selected_model
        .or_else(|| existing.as_ref().and_then(|(p, _)| p["selectedModel"].as_str().map(str::to_string)))
        .or_else(|| models.first().and_then(Value::as_str).map(str::to_string));
    let verified = input.is_verified.or_else(|| existing.as_ref().and_then(|(p, _)| p["isVerified"].as_bool())).unwrap_or(false);
    let models_json = Value::Array(models).to_string();
    if existing.is_some() {
        conn.execute(
            "UPDATE providers SET name = ?, type = ?, base_url = ?, api_key = ?, models_json = ?, selected_model = ?, is_verified = ?, updated_at = ? WHERE id = ?",
            params![input.name.trim(), input.kind, input.base_url.trim(), stored_key, models_json, selected, i64::from(verified), now, id],
        )?;
    } else {
        conn.execute(
            "INSERT INTO providers (id, name, type, base_url, api_key, models_json, selected_model, is_verified, updated_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
            params![id, input.name.trim(), input.kind, input.base_url.trim(), stored_key, models_json, selected, i64::from(verified), now],
        )?;
    }
    let saved = conn.query_row("SELECT * FROM providers WHERE id = ?", [&id], |row| Ok(map_provider(row, secrets, true)))?;
    Ok(saved)
}

pub fn delete_provider(conn: &Connection, id: &str) -> ApiResult<bool> {
    Ok(conn.execute("DELETE FROM providers WHERE id = ?", [id])? > 0)
}

/// Seals plaintext keys left by older builds (runs on every start, like `sealLegacyProviderKeys`).
pub fn seal_legacy_keys(conn: &Connection, secrets: &SecretBox) -> ApiResult<usize> {
    let rows: Vec<(String, String)> = conn
        .prepare("SELECT id, api_key FROM providers")?
        .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?.unwrap_or_default())))?
        .collect::<Result<_, _>>()?;
    let legacy: Vec<_> = rows.into_iter().filter(|(_, key)| !key.is_empty() && !crate::secret::is_sealed(key)).collect();
    if legacy.is_empty() {
        return Ok(0);
    }
    conn.execute_batch("PRAGMA secure_delete = ON; BEGIN IMMEDIATE;")?;
    let mut changed = 0;
    for (id, key) in legacy {
        let sealed = match secrets.seal(&key) {
            Ok(sealed) => sealed,
            Err(error) => {
                let _ = conn.execute_batch("ROLLBACK;");
                return Err(ApiError::internal(format!("seal: {error}")));
            }
        };
        match conn.execute("UPDATE providers SET api_key = ? WHERE id = ? AND api_key = ?", params![sealed, id, key]) {
            Ok(n) => changed += n,
            Err(error) => {
                let _ = conn.execute_batch("ROLLBACK;");
                return Err(error.into());
            }
        }
    }
    conn.execute_batch("COMMIT;")?;
    let _ = conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);");
    Ok(changed)
}

fn map_custom_agent(row: &Row) -> Value {
    let mut a = Map::new();
    a.insert("id".into(), json!(text(row, "id")));
    a.insert("name".into(), json!(text(row, "name")));
    a.insert("displayName".into(), json!(text(row, "display_name")));
    a.insert("providerId".into(), json!(text(row, "provider_id")));
    a.insert("modelId".into(), json!(text(row, "model_id")));
    put_opt(&mut a, "systemPrompt", opt_text(row, "system_prompt"));
    put_opt(&mut a, "roleTag", opt_text(row, "role_tag"));
    a.insert("createdAt".into(), number(row, "created_at", 0));
    Value::Object(a)
}

pub fn list_custom_agents(conn: &Connection) -> ApiResult<Vec<Value>> {
    let mut stmt = conn.prepare_cached("SELECT * FROM custom_agents ORDER BY created_at ASC")?;
    let rows = stmt.query_map([], |row| Ok(map_custom_agent(row)))?;
    Ok(rows.collect::<Result<_, _>>()?)
}

pub fn get_custom_agent(conn: &Connection, id: &str) -> ApiResult<Option<Value>> {
    Ok(conn.query_row("SELECT * FROM custom_agents WHERE id = ?", [id], |row| Ok(map_custom_agent(row))).optional()?)
}

pub struct CustomAgentInput {
    pub id: Option<String>,
    pub name: String,
    pub display_name: String,
    pub provider_id: String,
    pub model_id: String,
    pub system_prompt: Option<String>,
    pub role_tag: Option<String>,
}

/// `upsertCustomAgent`: a new agent gets `api_` and eight characters of a random id.
pub fn upsert_custom_agent(conn: &Connection, input: CustomAgentInput) -> ApiResult<Value> {
    let existing = match &input.id {
        Some(id) => get_custom_agent(conn, id)?,
        None => None,
    };
    let id = match (&existing, &input.id) {
        (Some(e), _) => e["id"].as_str().unwrap_or_default().to_string(),
        (None, Some(id)) => id.clone(),
        (None, None) => format!("api_{}", util::uuid_prefix(8)),
    };
    let prompt = input.system_prompt.as_deref().map(str::trim);
    let role = input.role_tag.as_deref().map(str::trim);
    if existing.is_some() {
        conn.execute(
            "UPDATE custom_agents SET name = ?, display_name = ?, provider_id = ?, model_id = ?, system_prompt = ?, role_tag = ? WHERE id = ?",
            params![input.name.trim(), input.display_name.trim(), input.provider_id, input.model_id, prompt, role, id],
        )?;
    } else {
        conn.execute(
            "INSERT INTO custom_agents (id, name, display_name, provider_id, model_id, system_prompt, role_tag, created_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
            params![id, input.name.trim(), input.display_name.trim(), input.provider_id, input.model_id, prompt, role, util::now_ms()],
        )?;
    }
    get_custom_agent(conn, &id)?.ok_or_else(|| ApiError::internal("custom agent missing after save"))
}

pub fn delete_custom_agent(conn: &Connection, id: &str) -> ApiResult<bool> {
    Ok(conn.execute("DELETE FROM custom_agents WHERE id = ?", [id])? > 0)
}

// ---------------------------------------------------------------------------------------------
// CLI model overrides (`cli_model_overrides` in app_settings)

const CLI_MODEL_OVERRIDES_KEY: &str = "cli_model_overrides";

/// `getCliModelOverrides`: non-blank string values only, trimmed.
pub fn cli_model_overrides(conn: &Connection) -> ApiResult<Map<String, Value>> {
    let stored = super::read_setting(conn, CLI_MODEL_OVERRIDES_KEY)?.flatten();
    let mut clean = Map::new();
    if let Some(Value::Object(map)) = stored {
        for (agent, model) in map {
            if let Some(m) = model.as_str().map(str::trim).filter(|m| !m.is_empty()) {
                clean.insert(agent, json!(m));
            }
        }
    }
    Ok(clean)
}

/// `setCliModelOverride`: a blank or absent model removes the agent's override.
pub fn set_cli_model_override(conn: &Connection, agent: &str, model: Option<&str>) -> ApiResult<Map<String, Value>> {
    let mut current = cli_model_overrides(conn)?;
    let id = agent.trim();
    if id.is_empty() {
        return Ok(current);
    }
    match model.map(str::trim).filter(|m| !m.is_empty()) {
        Some(m) => {
            current.insert(id.to_string(), json!(m));
        }
        None => {
            current.remove(id);
        }
    }
    super::write_setting(conn, CLI_MODEL_OVERRIDES_KEY, &Value::Object(current.clone()))?;
    Ok(current)
}
