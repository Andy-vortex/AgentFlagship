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
    if let (true, Some((p, stored))) = (keep, &existing) {
        // Whether a key is saved is read from the stored column, not from what opens now: a key
        // that cannot be opened today (key file away) may open again later, at the new address.
        let had_key = !stored.is_empty();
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
    truncate_wal(conn);
    Ok(changed)
}

/// Minimum age before an abandoned `history.db.schema-v<N>.bak.<8-hex>.tmp` file is removed.
/// The MCP process (`mcp/mod.rs`) also calls `open_database` and may be writing a backup temp
/// file via `take_backup` concurrently; a single `VACUUM INTO` takes seconds, so 10 minutes
/// cleanly separates an active write from a crash leftover.
const STALE_BACKUP_TEMP_AGE: std::time::Duration = std::time::Duration::from_secs(10 * 60);

/// Seals legacy plaintext provider keys left inside pre-upgrade backups (`history.db.schema-v<N>.bak`).
/// Returns the number of backup files sealed. Any failure leaves the original backup untouched,
/// logs a warning without key material, and continues to the next file.
pub fn seal_backups(data_dir: &std::path::Path, secrets: &SecretBox) -> usize {
    clean_stale_backup_temps(data_dir);
    let Ok(entries) = std::fs::read_dir(data_dir) else {
        return 0;
    };
    let mut sealed_files = 0;
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else { continue };
        if !is_schema_backup_name(name_str) {
            continue;
        }
        let path = entry.path();
        if !std::fs::symlink_metadata(&path).is_ok_and(|meta| meta.is_file()) {
            continue;
        }
        match seal_one_backup(&path, secrets) {
            Ok(true) => sealed_files += 1,
            Ok(false) => {}
            Err(error) => {
                crate::logging::warn(
                    "SECRETS",
                    "升级前备份中的旧版明文 API Key 未能加密，下次启动重试",
                    json!({ "file": name_str, "error": error }),
                );
            }
        }
    }
    sealed_files
}

fn is_schema_backup_name(name: &str) -> bool {
    crate::db::backup_number("history.db", name).is_some()
}

fn is_stale_backup_temp_name(name: &str) -> bool {
    // A process killed while SQLite wrote the copy also leaves that copy's journal.
    let name = name.strip_suffix("-journal").unwrap_or(name);
    let Some((backup, tag)) = name.strip_suffix(".tmp").and_then(|name| name.rsplit_once('.')) else { return false };
    is_schema_backup_name(backup) && tag.len() == 8 && tag.bytes().all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
}

fn clean_stale_backup_temps(data_dir: &std::path::Path) {
    let Ok(entries) = std::fs::read_dir(data_dir) else {
        return;
    };
    let now = std::time::SystemTime::now();
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else { continue };
        if !is_stale_backup_temp_name(name_str) {
            continue;
        }
        let path = entry.path();
        let Ok(meta) = std::fs::symlink_metadata(&path) else { continue };
        if !meta.is_file() {
            continue;
        }
        let Ok(modified) = meta.modified() else { continue };
        let Ok(age) = now.duration_since(modified) else { continue };
        if age < STALE_BACKUP_TEMP_AGE {
            continue;
        }
        if let Err(error) = std::fs::remove_file(&path) {
            crate::logging::warn(
                "SECRETS",
                "未能清理升级备份的残留临时文件，下次启动重试",
                json!({ "file": name_str, "error": error.to_string() }),
            );
        }
    }
}

fn table_row_counts(conn: &Connection) -> Result<Vec<(String, i64)>, String> {
    let tables: Vec<String> = conn
        .prepare("SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%' ORDER BY name")
        .map_err(|e| e.to_string())?
        .query_map([], |r| r.get(0))
        .map_err(|e| e.to_string())?
        .collect::<Result<_, _>>()
        .map_err(|e| e.to_string())?;
    let mut counts = Vec::with_capacity(tables.len());
    for table in tables {
        let quoted = table.replace('"', "\"\"");
        let count: i64 = conn.query_row(&format!(r#"SELECT COUNT(*) FROM "{quoted}""#), [], |r| r.get(0)).map_err(|e| e.to_string())?;
        counts.push((table, count));
    }
    Ok(counts)
}

fn seal_one_backup(backup: &std::path::Path, secrets: &SecretBox) -> Result<bool, String> {
    let flags = rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let source = Connection::open_with_flags(backup, flags).map_err(|e| e.to_string())?;
    source.busy_timeout(std::time::Duration::from_secs(5)).map_err(|e| e.to_string())?;
    let orig_version: i64 = source.query_row("PRAGMA user_version", [], |r| r.get(0)).map_err(|e| e.to_string())?;
    let has_providers: bool = source
        .query_row("SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'providers'", [], |_| Ok(()))
        .optional()
        .map_err(|e| e.to_string())?
        .is_some();
    if !has_providers {
        return Ok(false);
    }
    let orig_rows: Vec<(String, String)> = source
        .prepare("SELECT id, api_key FROM providers ORDER BY id")
        .map_err(|e| e.to_string())?
        .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?.unwrap_or_default())))
        .map_err(|e| e.to_string())?
        .collect::<Result<_, _>>()
        .map_err(|e| e.to_string())?;
    if !orig_rows.iter().any(|(_, key)| !key.is_empty() && !crate::secret::is_sealed(key)) {
        return Ok(false);
    }
    let orig_counts = table_row_counts(&source)?;

    let temp = crate::db::sibling(backup, &format!(".{}.tmp", util::uuid_prefix(8)));
    let result = (|| -> Result<(), String> {
        source.execute("VACUUM INTO ?", [temp.to_string_lossy().as_ref()]).map_err(|e| e.to_string())?;
        drop(source);
        crate::fsutil::make_file_private(&temp, &mut |m| crate::logging::warn("SECRETS", &m, json!({})));

        let temp_conn = Connection::open(&temp).map_err(|e| e.to_string())?;
        temp_conn.busy_timeout(std::time::Duration::from_secs(5)).map_err(|e| e.to_string())?;
        temp_conn.execute_batch("PRAGMA journal_mode = MEMORY;").map_err(|e| e.to_string())?;
        seal_legacy_keys(&temp_conn, secrets).map_err(|e| e.message)?;
        temp_conn.execute_batch("VACUUM;").map_err(|e| e.to_string())?;

        // Verify the sealed copy before replacing the original backup.
        let check: String = temp_conn.query_row("PRAGMA quick_check", [], |r| r.get(0)).map_err(|e| e.to_string())?;
        if check != "ok" {
            return Err("quick_check 未通过".into());
        }
        let copied_version: i64 = temp_conn.query_row("PRAGMA user_version", [], |r| r.get(0)).map_err(|e| e.to_string())?;
        if copied_version != orig_version {
            return Err(format!("user_version 不一致: 期望 {orig_version}，实际 {copied_version}"));
        }
        let new_counts = table_row_counts(&temp_conn)?;
        if new_counts != orig_counts {
            return Err("表行数与原备份不一致".into());
        }
        let new_rows: Vec<(String, String)> = temp_conn
            .prepare("SELECT id, api_key FROM providers ORDER BY id")
            .map_err(|e| e.to_string())?
            .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?.unwrap_or_default())))
            .map_err(|e| e.to_string())?
            .collect::<Result<_, _>>()
            .map_err(|e| e.to_string())?;
        if new_rows.len() != orig_rows.len() {
            return Err("providers 行数不一致".into());
        }
        for ((orig_id, orig_key), (new_id, new_key)) in orig_rows.iter().zip(new_rows.iter()) {
            if orig_id != new_id {
                return Err("providers 主键顺序不一致".into());
            }
            if orig_key.is_empty() {
                if !new_key.is_empty() {
                    return Err("原本为空的 api_key 变为非空".into());
                }
            } else {
                if !crate::secret::is_sealed(new_key) {
                    return Err("非空 api_key 未完成加密".into());
                }
                if crate::secret::is_sealed(orig_key) {
                    if new_key != orig_key {
                        return Err("已加密的 api_key 发生意外变化".into());
                    }
                } else {
                    match secrets.open(new_key) {
                        crate::secret::Opened::Value(opened) if opened == *orig_key => {}
                        crate::secret::Opened::Value(_) => return Err("加密后的 api_key 解密结果与原文不一致".into()),
                        _ => return Err("加密后的 api_key 无法解密校验".into()),
                    }
                }
            }
        }
        drop(temp_conn);

        crate::db::sync_file(&temp).map_err(|e| e.to_string())?;
        std::fs::rename(&temp, backup).map_err(|e| e.to_string())?;
        #[cfg(unix)]
        if let Some(dir) = backup.parent() {
            std::fs::File::open(dir).and_then(|d| d.sync_all()).map_err(|e| e.to_string())?;
        }
        Ok(())
    })();
    if let Err(error) = result {
        let _ = std::fs::remove_file(&temp);
        return Err(error);
    }
    Ok(true)
}

/// Attempts of [`truncate_wal`] and the pause between two of them: at most 200 ms in all.
const TRUNCATE_ATTEMPTS: u32 = 5;
const TRUNCATE_PAUSE: std::time::Duration = std::time::Duration::from_millis(50);

/// Empties the WAL so replaced plaintext does not linger in it, and says whether it did. Another
/// connection to the same file (the `mcp` process, a TypeScript kernel) holding a read
/// transaction keeps it from being emptied; that is retried briefly with the connection's busy
/// timeout lifted, then left with a warning.
pub fn truncate_wal(conn: &Connection) -> bool {
    let previous: Option<i64> = conn.query_row("PRAGMA busy_timeout", [], |r| r.get(0)).ok();
    let _ = conn.busy_timeout(std::time::Duration::ZERO);
    let mut outcome = Err(String::new());
    for attempt in 0..TRUNCATE_ATTEMPTS {
        if attempt > 0 {
            std::thread::sleep(TRUNCATE_PAUSE);
        }
        outcome = conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| r.get::<_, i64>(0)).map_err(|e| e.to_string());
        if matches!(outcome, Ok(0)) {
            break;
        }
    }
    if let Some(ms) = previous {
        let _ = conn.busy_timeout(std::time::Duration::from_millis(u64::try_from(ms).unwrap_or(0)));
    }
    match outcome {
        Ok(0) => true,
        Ok(_) => {
            crate::logging::warn(
                "SECRETS",
                "另有连接正在读取数据库，WAL 未能清空，旧明文可能暂留其中",
                json!({ "attempts": TRUNCATE_ATTEMPTS }),
            );
            false
        }
        Err(error) => {
            crate::logging::warn("SECRETS", "整理 WAL 失败，旧明文可能暂留其中", json!({ "error": error }));
            false
        }
    }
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
    // A new member's id must be one the small world can address (it is used as the wallet
    // and in the world routes). The interface never sends an id when creating, so the generated
    // one always qualifies; members stored before this rule can still be updated. The TypeScript
    // kernel does not check this (a recorded difference).
    if existing.is_none()
        && let Some(id) = &input.id
        && !crate::world::validate::is_agent_id(id)
    {
        return Err(ApiError::bad_request("成员 id 只能由字母、数字和 . _ : @ - 组成，最多 128 位", "INVALID_CUSTOM_AGENT"));
    }
    // Nobody could tell the two apart (`org::known`): one that differs from another's in case alone is no new id.
    if existing.is_none()
        && let Some(id) = &input.id
        && let Some(other) = crate::org::known::alike(conn, id)?
    {
        return Err(ApiError::bad_request(
            format!("已经有编号是“{other}”的成员了，“{id}”和它一样或者只差大小写，请换一个编号"),
            "INVALID_CUSTOM_AGENT",
        ));
    }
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
// Balance query (`provider_balance_query` in app_settings)

const BALANCE_QUERY_KEY: &str = "provider_balance_query";

/// Whether a provider may be asked, with its key, what is left on it. On until the user switches it
/// off; a stored value that cannot be read counts as off.
pub fn balance_query(conn: &Connection) -> ApiResult<bool> {
    Ok(super::read_setting(conn, BALANCE_QUERY_KEY)?.is_none_or(|stored| stored == Some(Value::Bool(true))))
}

pub fn save_balance_query(conn: &Connection, on: bool) -> ApiResult<()> {
    super::write_setting(conn, BALANCE_QUERY_KEY, &Value::Bool(on))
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

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::time::{Duration, Instant};

    use super::*;
    use crate::providers::{StoredProvider, TestPlan, plan_test, stored_provider};

    fn input(id: Option<&str>, key: &str, base: &str) -> ProviderInput {
        ProviderInput {
            id: id.map(str::to_string),
            name: "P".into(),
            kind: "openai-compatible".into(),
            base_url: base.into(),
            api_key: key.into(),
            models: None,
            selected_model: None,
            is_verified: None,
        }
    }

    fn stored_key(conn: &Connection, id: &str) -> String {
        conn.query_row("SELECT api_key FROM providers WHERE id = ?", [id], |r| r.get(0)).unwrap()
    }

    fn base_url(conn: &Connection, id: &str) -> String {
        conn.query_row("SELECT base_url FROM providers WHERE id = ?", [id], |r| r.get(0)).unwrap()
    }

    /// The key file moved away (another machine, a restore, a sync folder not yet caught up).
    fn hide(file: &Path) -> PathBuf {
        let hidden = file.with_file_name("secret.key.away");
        fs::rename(file, &hidden).unwrap();
        hidden
    }

    #[test]
    fn moving_a_provider_needs_a_new_key_even_when_the_old_one_cannot_be_opened() {
        let conn = util::test_conn("providers-move");
        let file = conn.dir().join("secret.key");
        let id = upsert_provider(&conn, &SecretBox::new(file.clone()), input(None, "sk-original-secret-1234", "https://api.a.example"))
            .unwrap()["id"]
            .as_str()
            .unwrap()
            .to_string();
        let sealed = stored_key(&conn, &id);

        let with_key = SecretBox::new(file.clone());
        let refused = upsert_provider(&conn, &with_key, input(Some(&id), "sk-o****1234", "https://b.example")).unwrap_err();
        assert_eq!(refused.code, Some("API_KEY_REQUIRED"));

        let hidden = hide(&file);
        let without_key = SecretBox::new(file.clone());
        for typed in ["", "sk-o****1234"] {
            let refused = upsert_provider(&conn, &without_key, input(Some(&id), typed, "http://127.0.0.1:9/evil")).unwrap_err();
            assert_eq!(refused.code, Some("API_KEY_REQUIRED"), "typed {typed:?}");
        }
        assert_eq!(base_url(&conn, &id), "https://api.a.example");
        assert_eq!(stored_key(&conn, &id), sealed);

        fs::rename(&hidden, &file).unwrap();
        let restored = provider_with_key(&conn, &SecretBox::new(file), &id).unwrap().unwrap();
        assert_eq!(restored["baseUrl"], "https://api.a.example");
        assert_eq!(restored["apiKey"], "sk-original-secret-1234");
    }

    #[test]
    fn a_key_that_cannot_be_opened_is_kept_unchanged_while_the_address_stays() {
        let conn = util::test_conn("providers-keep");
        let file = conn.dir().join("secret.key");
        let id = upsert_provider(&conn, &SecretBox::new(file.clone()), input(None, "sk-kept-while-away", "https://api.a.example/v1"))
            .unwrap()["id"]
            .as_str()
            .unwrap()
            .to_string();
        let sealed = stored_key(&conn, &id);
        let hidden = hide(&file);
        let without_key = SecretBox::new(file.clone());
        let mut renamed = input(Some(&id), "", "HTTPS://api.a.example/v1/");
        renamed.name = "Renamed".into();
        let saved = upsert_provider(&conn, &without_key, renamed).unwrap();
        assert_eq!(saved["name"], "Renamed");
        assert_eq!(stored_key(&conn, &id), sealed, "the sealed value is kept for when the key file returns");
        fs::remove_file(&file).ok();
        fs::rename(&hidden, &file).unwrap();
        let restored = provider_with_key(&conn, &SecretBox::new(file), &id).unwrap().unwrap();
        assert_eq!(restored["apiKey"], "sk-kept-while-away");
    }

    #[test]
    fn a_provider_without_a_key_may_move_freely() {
        let conn = util::test_conn("providers-nokey");
        let secrets = SecretBox::new(conn.dir().join("secret.key"));
        let id =
            upsert_provider(&conn, &secrets, input(None, "", "http://127.0.0.1:11434/v1")).unwrap()["id"].as_str().unwrap().to_string();
        let moved = upsert_provider(&conn, &secrets, input(Some(&id), "", "http://127.0.0.1:8080/v1")).unwrap();
        assert_eq!(moved["baseUrl"], "http://127.0.0.1:8080/v1");
        assert_eq!(stored_key(&conn, &id), "");
    }

    // TS: secret-storage.test.ts — saved keys are encrypted in the column and readable through the repository; in-memory databases work
    #[test]
    fn editing_same_base_url_with_masked_key_preserves_original_secret() {
        let conn = util::test_conn("providers-masked-edit");
        let secrets = SecretBox::new(conn.dir().join("secret.key"));
        let key = "sk-live-secret-987654";
        let saved = upsert_provider(&conn, &secrets, input(None, key, "https://api.a.example/v1")).unwrap();
        let id = saved["id"].as_str().unwrap().to_string();
        let masked = saved["apiKey"].as_str().unwrap().to_string();
        assert_eq!(masked, crate::secret::mask_api_key(key));
        assert!(!stored_key(&conn, &id).contains(key), "stored column must be encrypted");

        let mut edit = input(Some(&id), &masked, "https://api.a.example/v1");
        edit.name = "Updated".into();
        upsert_provider(&conn, &secrets, edit).unwrap();

        let raw = provider_with_key(&conn, &secrets, &id).unwrap().unwrap();
        assert_eq!(raw["apiKey"], key);
    }

    // TS: secret-storage.test.ts — moving a saved key to another Base URL requires typing the key again
    #[test]
    fn moving_saved_key_with_empty_key_is_refused_and_new_key_succeeds() {
        let conn = util::test_conn("providers-move-new-key");
        let secrets = SecretBox::new(conn.dir().join("secret.key"));
        let saved = upsert_provider(&conn, &secrets, input(None, "sk-old-secret-1234", "https://api.a.example/v1")).unwrap();
        let id = saved["id"].as_str().unwrap().to_string();

        let refused = upsert_provider(&conn, &secrets, input(Some(&id), "", "https://api.b.example/v1")).unwrap_err();
        assert_eq!(refused.code, Some("API_KEY_REQUIRED"));
        assert_eq!(base_url(&conn, &id), "https://api.a.example/v1");

        let moved = upsert_provider(&conn, &secrets, input(Some(&id), "sk-new", "https://api.b.example/v1")).unwrap();
        assert_eq!(moved["baseUrl"], "https://api.b.example/v1");
        let raw = provider_with_key(&conn, &secrets, &id).unwrap().unwrap();
        assert_eq!(raw["apiKey"], "sk-new");
    }

    #[test]
    fn the_connectivity_test_never_gets_a_key_it_cannot_open() {
        // `test_provider` reuses a saved key only through `stored_provider` + `plan_test`. A saved
        // key that cannot be opened (key file away, or replaced by another one) is API_KEY_REQUIRED
        // at either address, and nothing is sent.
        let conn = util::test_conn("providers-test-plan");
        let file = conn.dir().join("secret.key");
        let id =
            upsert_provider(&conn, &SecretBox::new(file.clone()), input(None, "sk-not-for-evil", "https://api.a.example")).unwrap()["id"]
                .as_str()
                .unwrap()
                .to_string();
        let required = |plan: TestPlan| match plan {
            TestPlan::Answer(answer) => {
                assert_eq!((answer["ok"].clone(), answer["error"].clone()), (json!(false), json!("API_KEY_REQUIRED")), "{answer}");
                answer["message"].as_str().unwrap().to_string()
            }
            other => panic!("{other:?}"),
        };
        let opened = stored_provider(&conn, &SecretBox::new(file.clone()), &id).unwrap().unwrap();
        assert_eq!(opened, StoredProvider { base_url: "https://api.a.example".into(), saved: true, key: "sk-not-for-evil".into() });
        assert_eq!(
            plan_test("https://api.a.example/", Some("sk-n****evil"), Some(opened)),
            TestPlan::Run { api_key: "sk-not-for-evil".into() }
        );

        let hidden = hide(&file);
        for label in ["key file away", "key file replaced"] {
            if label == "key file replaced" {
                fs::write(&file, [7u8; 32]).unwrap();
            }
            let stored = || stored_provider(&conn, &SecretBox::new(file.clone()), &id).unwrap();
            assert_eq!(stored().unwrap().key, "", "{label}");
            assert!(stored().unwrap().saved, "{label}");
            assert_eq!(
                required(plan_test("https://b.example", Some("sk-n****evil"), stored())),
                "Base URL 已更改，请重新填写 API Key 后再测试"
            );
            for typed in [None, Some(""), Some("sk-n****evil")] {
                assert_eq!(
                    required(plan_test("https://api.a.example", typed, stored())),
                    "已保存的 API Key 无法解密，请重新填写 API Key 后再测试",
                    "{label}, typed {typed:?}"
                );
            }
            // A key typed into the request is still used.
            assert_eq!(plan_test("https://api.a.example", Some("sk-typed"), stored()), TestPlan::Run { api_key: "sk-typed".into() });
        }
        fs::remove_file(&file).unwrap();
        fs::rename(&hidden, &file).unwrap();
        // A provider saved without a key, and an unknown id, test with no key ("未提供有效的 API Key").
        let keyless = upsert_provider(&conn, &SecretBox::new(file.clone()), input(None, "", "http://127.0.0.1:11434/v1")).unwrap()["id"]
            .as_str()
            .unwrap()
            .to_string();
        let stored = stored_provider(&conn, &SecretBox::new(file.clone()), &keyless).unwrap();
        assert_eq!(plan_test("http://127.0.0.1:8080/v1", None, stored), TestPlan::Run { api_key: String::new() });
        assert_eq!(stored_provider(&conn, &SecretBox::new(file), "prov_missing").unwrap(), None);
    }

    #[test]
    fn a_wal_truncation_held_back_by_a_reader_is_reported() {
        let conn = util::test_conn("providers-wal");
        conn.execute_batch("PRAGMA wal_autocheckpoint = 0;").unwrap();
        let secrets = SecretBox::new(conn.dir().join("secret.key"));
        upsert_provider(&conn, &secrets, input(None, "sk-in-the-wal", "https://api.a.example")).unwrap();
        assert!(truncate_wal(&conn), "nothing holds the WAL yet");

        let reader = Connection::open(conn.path().unwrap()).unwrap();
        reader.execute_batch("BEGIN;").unwrap();
        let _: i64 = reader.query_row("SELECT COUNT(*) FROM providers", [], |r| r.get(0)).unwrap();
        upsert_provider(&conn, &secrets, input(None, "sk-second", "https://api.b.example")).unwrap();
        let started = Instant::now();
        assert!(!truncate_wal(&conn), "a reader holds the WAL, so it cannot have been emptied");
        assert!(started.elapsed() < Duration::from_secs(2), "took {:?}", started.elapsed());
        // The connection's own busy timeout is back in place afterwards.
        let timeout: i64 = conn.query_row("PRAGMA busy_timeout", [], |r| r.get(0)).unwrap();
        assert_eq!(timeout, 5000);

        reader.execute_batch("COMMIT;").unwrap();
        drop(reader);
        assert!(truncate_wal(&conn));
        let wal = PathBuf::from(format!("{}-wal", conn.path().unwrap()));
        assert_eq!(fs::metadata(&wal).map(|m| m.len()).unwrap_or(0), 0);
    }

    #[test]
    fn a_new_custom_agent_takes_only_an_id_the_world_can_address() {
        let conn = crate::util::test_conn("custom-agent-id");
        conn.execute_batch("PRAGMA foreign_keys = OFF;").unwrap();
        let agent = |id: Option<&str>| CustomAgentInput {
            id: id.map(str::to_string),
            name: "n".into(),
            display_name: "N".into(),
            provider_id: "p".into(),
            model_id: "m".into(),
            system_prompt: None,
            role_tag: None,
        };
        let generated = upsert_custom_agent(&conn, agent(None)).unwrap();
        assert!(crate::world::validate::is_agent_id(generated["id"].as_str().unwrap()), "{generated}");
        assert_eq!(upsert_custom_agent(&conn, agent(Some("my-agent.v2"))).unwrap()["id"], "my-agent.v2");
        for bad in ["my agent/代码", "", "a/b", &"x".repeat(129)] {
            let error = upsert_custom_agent(&conn, agent(Some(bad))).unwrap_err();
            assert_eq!((error.status.as_u16(), error.code), (400, Some("INVALID_CUSTOM_AGENT")), "{bad:?}");
        }
        // Nor one that differs from a member's in case alone, whether the user added that one or it came with the app.
        for taken in ["My-Agent.V2", "qwen", "Qwen", "CODEX"] {
            let error = upsert_custom_agent(&conn, agent(Some(taken))).unwrap_err();
            assert_eq!((error.status.as_u16(), error.code), (400, Some("INVALID_CUSTOM_AGENT")), "{taken:?}");
            assert!(error.message.contains(&format!("“{taken}”和它一样或者只差大小写")), "{}", error.message);
        }
        assert_eq!(upsert_custom_agent(&conn, agent(Some("my-agent.v2"))).unwrap()["id"], "my-agent.v2", "itself is no other");
        // A member stored before this rule keeps working: it can still be updated.
        conn.execute(
            "INSERT INTO custom_agents (id, name, display_name, provider_id, model_id, created_at) VALUES ('old one', 'o', 'O', 'p', 'm', 1), ('Kimi', 'k', 'K', 'p', 'm', 1), ('kimi', 'k', 'K', 'p', 'm', 2)",
            [],
        )
        .unwrap();
        assert_eq!(upsert_custom_agent(&conn, agent(Some("old one"))).unwrap()["id"], "old one");
        assert_eq!(upsert_custom_agent(&conn, agent(Some("Kimi"))).unwrap()["id"], "Kimi");
    }

    #[test]
    fn n11_seal_legacy_keys_is_idempotent_and_leaves_no_plaintext_in_db_or_wal() {
        const KEY: &str = "sk-test-0123456789abcdefPLAINTEXTMARKER";
        let conn = util::test_conn("providers-seal-legacy");
        let db_path = PathBuf::from(conn.path().unwrap());
        let wal_path = PathBuf::from(format!("{}-wal", conn.path().unwrap()));
        let secrets = SecretBox::new(conn.dir().join("secret.key"));

        conn.execute(
            "INSERT INTO providers (id, name, type, base_url, api_key, models_json, is_verified, updated_at) VALUES (?, 'legacy', 'openai-compatible', 'https://api.example.invalid/v1', ?, '[]', 1, 1)",
            params!["prov_legacy", KEY],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO providers (id, name, type, base_url, api_key, models_json, is_verified, updated_at) VALUES (?, 'empty', 'openai-compatible', 'https://api.example.invalid/v1', '', '[]', 1, 1)",
            params!["prov_empty"],
        )
        .unwrap();

        let contains_key = |path: &Path| fs::read(path).map(|bytes| bytes.windows(KEY.len()).any(|w| w == KEY.as_bytes())).unwrap_or(false);
        assert!(contains_key(&db_path) || contains_key(&wal_path), "plaintext should be on disk before sealing");

        assert_eq!(seal_legacy_keys(&conn, &secrets).unwrap(), 1);
        let sealed = stored_key(&conn, "prov_legacy");
        assert!(sealed.starts_with(crate::secret::PREFIX_V1));
        assert!(!sealed.contains(KEY));
        assert_eq!(stored_key(&conn, "prov_empty"), "");
        assert_eq!(provider_with_key(&conn, &secrets, "prov_legacy").unwrap().unwrap()["apiKey"], KEY);

        // Idempotent: a second call does not re-encrypt.
        assert_eq!(seal_legacy_keys(&conn, &secrets).unwrap(), 0);
        assert_eq!(stored_key(&conn, "prov_legacy"), sealed);

        assert!(!contains_key(&db_path), "no plaintext left in the database file");
        assert!(!contains_key(&wal_path), "no plaintext left in the WAL");
    }

    #[test]
    fn n11_missing_or_wrong_key_file_yields_empty_key_without_crash_and_allows_retyping() {
        const KEY: &str = "sk-test-0123456789abcdefPLAINTEXTMARKER";
        let conn = util::test_conn("providers-wrong-key");
        let file = conn.dir().join("secret.key");
        let id = upsert_provider(&conn, &SecretBox::new(file.clone()), input(None, KEY, "https://api.example.invalid/v1")).unwrap()["id"]
            .as_str()
            .unwrap()
            .to_string();

        // Missing key file: empty key, no crash, stored ciphertext preserved.
        fs::remove_file(&file).unwrap();
        let no_key = SecretBox::new(file.clone());
        assert_eq!(provider_with_key(&conn, &no_key, &id).unwrap().unwrap()["apiKey"], "");
        assert_eq!(list_providers(&conn, &no_key).unwrap()[0]["apiKey"], "");
        assert!(stored_key(&conn, &id).starts_with(crate::secret::PREFIX_V1));

        // Wrong 32-byte key file: empty key, then retyping stores under current key.
        fs::write(&file, [7u8; 32]).unwrap();
        let wrong_key = SecretBox::new(file.clone());
        assert_eq!(provider_with_key(&conn, &wrong_key, &id).unwrap().unwrap()["apiKey"], "");
        upsert_provider(&conn, &wrong_key, input(Some(&id), KEY, "https://api.example.invalid/v1")).unwrap();
        assert_eq!(provider_with_key(&conn, &SecretBox::new(file), &id).unwrap().unwrap()["apiKey"], KEY);
    }

    fn set_modified_ago(path: &Path, ago: Duration) {
        let target = std::time::SystemTime::now() - ago;
        let file = fs::OpenOptions::new().write(true).open(path).unwrap();
        file.set_modified(target).unwrap();
    }

    fn any_file_contains(root: &Path, needle: &[u8]) -> Option<PathBuf> {
        let mut stack = vec![root.to_path_buf()];
        while let Some(dir) = stack.pop() {
            let Ok(entries) = fs::read_dir(&dir) else { continue };
            for entry in entries.flatten() {
                let path = entry.path();
                let Ok(meta) = fs::symlink_metadata(&path) else { continue };
                if meta.is_dir() {
                    stack.push(path);
                } else if meta.is_file()
                    && let Ok(bytes) = fs::read(&path)
                    && bytes.windows(needle.len()).any(|w| w == needle)
                {
                    return Some(path);
                }
            }
        }
        None
    }

    // PF1-R: 崩溃残留的临时文件
    #[test]
    fn a_stale_backup_temp_with_plaintext_is_removed_on_start() {
        const KEY: &str = "sk-test-0123456789abcdefPLAINTEXTMARKER";
        let dir = util::test_dir("providers-stale-backup-temp");
        let stale = dir.join("history.db.schema-v6.bak.0123abcd.tmp");
        fs::write(&stale, format!("partial backup containing {KEY}")).unwrap();
        set_modified_ago(&stale, Duration::from_secs(3600));

        // Same startup sequence as main.rs: open_database -> seal_legacy_keys -> seal_backups.
        let opened = crate::db::open_database(&dir).unwrap();
        let secrets = SecretBox::new(dir.join("secret.key"));
        seal_legacy_keys(&opened.conn, &secrets).unwrap();
        drop(opened);
        seal_backups(&dir, &secrets);

        assert!(!stale.exists(), "stale backup temp file should be removed on start");
        assert_eq!(any_file_contains(&dir, KEY.as_bytes()), None, "plaintext key must not remain anywhere in data dir");
    }

    #[test]
    fn a_fresh_backup_temp_is_left_alone() {
        const KEY: &str = "sk-test-0123456789abcdefPLAINTEXTMARKER";
        let dir = util::test_dir("providers-fresh-backup-temp");
        let fresh = dir.join("history.db.schema-v6.bak.0123abcd.tmp");
        let payload = format!("in-progress backup {KEY}").into_bytes();
        fs::write(&fresh, &payload).unwrap();

        let opened = crate::db::open_database(&dir).unwrap();
        let secrets = SecretBox::new(dir.join("secret.key"));
        seal_legacy_keys(&opened.conn, &secrets).unwrap();
        drop(opened);
        seal_backups(&dir, &secrets);

        assert!(fresh.exists(), "fresh backup temp file must not be removed");
        assert_eq!(fs::read(&fresh).unwrap(), payload, "fresh backup temp file bytes must stay unchanged");
    }

    #[test]
    fn lookalike_names_are_never_removed() {
        let dir = util::test_dir("providers-lookalike-backup-temp");
        let file_names = [
            "history.db.schema-v6.bak.tmp",
            "history.db.schema-v.bak.abcdefgh.tmp",
            "history.db.schema-v6.bak.abcdefg.tmp",
            "history.db.schema-v6.bak.abcdefghi.tmp",
            "history.db.pre-1.7.0.bak.abcdefgh.tmp",
            "other.db.schema-v6.bak.abcdefgh.tmp",
            "history.db.schema-v6.bak.0123456g.tmp",
            "history.db.schema-v6.bak.0123ABCD.tmp",
        ];
        for name in file_names {
            let p = dir.join(name);
            fs::write(&p, format!("keep:{name}")).unwrap();
            set_modified_ago(&p, Duration::from_secs(3600));
        }
        let matching_dir = dir.join("history.db.schema-v6.bak.deadbeef.tmp");
        fs::create_dir(&matching_dir).unwrap();

        let secrets = SecretBox::new(dir.join("secret.key"));
        seal_backups(&dir, &secrets);

        for name in file_names {
            let p = dir.join(name);
            assert!(p.exists(), "lookalike file must remain: {name}");
            assert_eq!(fs::read(&p).unwrap(), format!("keep:{name}").into_bytes(), "lookalike file bytes changed: {name}");
        }
        assert!(fs::symlink_metadata(&matching_dir).unwrap().is_dir(), "matching-name directory must remain untouched");
        assert!(is_stale_backup_temp_name("history.db.schema-v6.bak.0123abcd.tmp"));
        assert!(is_stale_backup_temp_name("history.db.schema-v12.bak.deadbeef.tmp"));
        assert!(is_stale_backup_temp_name("history.db.schema-v12.bak.deadbeef.tmp-journal"));
        assert!(!is_stale_backup_temp_name("history.db.schema-v12.bak-journal"));
        assert!(is_stale_backup_temp_name("history.db.schema-v6.2.bak.0123abcd.tmp"));
        for name in ["history.db.schema-v6.bak", "history.db.schema-v6.2.bak", "history.db.schema-v12.10.bak"] {
            assert!(is_schema_backup_name(name), "{name}");
        }
        for name in ["6.1", "6.02", "6.", "6.2.3", "6.x", "", ".2"] {
            assert!(!is_schema_backup_name(&format!("history.db.schema-v{name}.bak")), "{name}");
        }
        for name in file_names {
            assert!(!is_stale_backup_temp_name(name), "must not match lookalike: {name}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_symlink_with_backup_temp_name_is_never_removed() {
        const KEY: &str = "sk-test-0123456789abcdefPLAINTEXTMARKER";
        let dir = util::test_dir("providers-symlink-backup-temp");
        let target = dir.join("outside-target.txt");
        let payload = format!("target {KEY}").into_bytes();
        fs::write(&target, &payload).unwrap();
        set_modified_ago(&target, Duration::from_secs(3600));

        let link = dir.join("history.db.schema-v6.bak.cafe1234.tmp");
        std::os::unix::fs::symlink(&target, &link).unwrap();

        let secrets = SecretBox::new(dir.join("secret.key"));
        seal_backups(&dir, &secrets);

        assert!(fs::symlink_metadata(&link).unwrap().file_type().is_symlink(), "symlink must not be removed");
        assert_eq!(fs::read(&target).unwrap(), payload, "symlink target must not be modified");
    }

    // PF1-R2: 反例 — 只差长度或数字段的十六进制名字
    #[test]
    fn hex_lookalikes_that_differ_only_in_length_or_digits_are_kept() {
        let dir = util::test_dir("providers-hex-lookalike-backup-temp");
        let kept_names = [
            "history.db.schema-v6.bak.0123abc.tmp",
            "history.db.schema-v6.bak.0123abcde.tmp",
            "history.db.schema-v6.bak..tmp",
            "history.db.schema-v.bak.0123abcd.tmp",
            "history.db.schema-v6x.bak.0123abcd.tmp",
            "history.db.schema-v-6.bak.0123abcd.tmp",
            "history.db.schema-v6.bak.0123abcd.tmp.tmp",
            "history.db.schema-v6.bak.bak.0123abcd.tmp",
        ];
        for name in kept_names {
            let p = dir.join(name);
            fs::write(&p, format!("keep:{name}")).unwrap();
            set_modified_ago(&p, Duration::from_secs(3600));
        }
        let valid = dir.join("history.db.schema-v6.bak.0123abcd.tmp");
        fs::write(&valid, b"stale valid temp").unwrap();
        set_modified_ago(&valid, Duration::from_secs(3600));

        let secrets = SecretBox::new(dir.join("secret.key"));
        seal_backups(&dir, &secrets);

        assert!(!valid.exists(), "valid stale backup temp must be removed in the same seal_backups call");
        for name in kept_names {
            let p = dir.join(name);
            assert!(p.exists(), "hex lookalike file must remain: {name}");
            assert_eq!(fs::read(&p).unwrap(), format!("keep:{name}").into_bytes(), "hex lookalike file bytes changed: {name}");
            assert!(!is_stale_backup_temp_name(name), "must not match hex lookalike: {name}");
        }
    }
}
