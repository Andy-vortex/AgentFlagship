//! Read-only view of CC Switch's database `~/.cc-switch/cc-switch.db` (`scanCcSwitch`,
//! `readCcSwitchChannelRaw`, `parseCcSwitchProviderRow` of local-relay-scanner.ts). The file is
//! opened read-only, only after consent, and only when its real path stays inside
//! `~/.cc-switch` (external_read.rs). Channel keys stay inside the kernel: the snapshot only says
//! whether a channel has one.

use std::path::{Path, PathBuf};

use regex::Regex;
use rusqlite::types::ValueRef;
use rusqlite::{Connection, OpenFlags, Row};
use serde_json::{Map, Value, json};

use super::normalize_url;
use crate::external_read;

pub const DB_PARTS: [&str; 2] = [".cc-switch", "cc-switch.db"];

pub struct Channel {
    pub id: String,
    pub app_type: String,
    pub name: String,
    pub base_url: Option<String>,
    pub model_id: Option<String>,
    pub is_current: bool,
    pub api_key: Option<String>,
    pub protocol: &'static str,
    pub models: Vec<String>,
}

impl Channel {
    pub fn to_json(&self) -> Value {
        let mut m = Map::new();
        m.insert("id".into(), json!(self.id));
        m.insert("appType".into(), json!(self.app_type));
        m.insert("name".into(), json!(self.name));
        if let Some(url) = &self.base_url {
            m.insert("baseUrl".into(), json!(url));
        }
        if let Some(model) = &self.model_id {
            m.insert("modelId".into(), json!(model));
        }
        m.insert("isCurrent".into(), json!(self.is_current));
        m.insert("hasCredential".into(), json!(self.api_key.is_some()));
        m.insert("protocol".into(), json!(self.protocol));
        Value::Object(m)
    }
}

/// What the database holds: the proxy address (if any), whether a proxy is on, and the channels.
#[derive(Default)]
pub struct Contents {
    pub proxy_base_url: Option<String>,
    pub proxy_enabled: bool,
    pub channels: Vec<Channel>,
}

pub fn db_path(home: &Path) -> PathBuf {
    DB_PARTS.iter().fold(home.to_path_buf(), |p, part| p.join(part))
}

fn open(home: &Path) -> Option<Connection> {
    let path = external_read::resolve(home, &DB_PARTS, external_read::DB_LIMIT)?;
    Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX).ok()
}

/// A column as JavaScript sees it after `String(value)` / `Number(value)`.
fn cell(row: &Row, index: usize) -> Value {
    match row.get_ref(index) {
        Ok(ValueRef::Integer(i)) => json!(i),
        Ok(ValueRef::Real(f)) => json!(f),
        Ok(ValueRef::Text(t)) => json!(String::from_utf8_lossy(t)),
        _ => Value::Null,
    }
}

fn js_string(v: &Value) -> String {
    match v {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        Value::Number(n) => crate::orchestrator::routing::js_number(n.as_f64().unwrap_or(0.0)).to_string(),
        other => other.to_string(),
    }
}

/// JavaScript truthiness of a column value.
fn truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::String(s) => !s.is_empty(),
        Value::Number(n) => n.as_f64().is_some_and(|f| f != 0.0 && !f.is_nan()),
        _ => true,
    }
}

fn is_one(v: &Value) -> bool {
    match v {
        Value::Number(n) => n.as_f64() == Some(1.0),
        Value::String(s) => s.trim().parse::<f64>().ok() == Some(1.0),
        _ => false,
    }
}

/// `a ?? b ?? c` over object fields.
fn first_present<'a>(obj: &'a Value, keys: &[&str]) -> Option<&'a Value> {
    keys.iter().filter_map(|k| obj.get(*k)).find(|v| !v.is_null())
}

fn non_blank(v: Option<&Value>) -> Option<String> {
    v.and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).map(str::to_string)
}

fn push_unique(list: &mut Vec<String>, item: String) {
    if !list.contains(&item) {
        list.push(item);
    }
}

/// `Object.keys` of an object or array.
fn keys(v: &Value) -> Vec<String> {
    match v {
        Value::Object(m) => m.keys().cloned().collect(),
        Value::Array(a) => (0..a.len()).map(|i| i.to_string()).collect(),
        _ => Vec::new(),
    }
}

fn toml_value(text: &str, key: &str) -> Option<String> {
    let re = Regex::new(&format!(r#"(?m)^\s*{key}\s*=\s*["']([^"']+)["']"#)).ok()?;
    re.captures(text).map(|c| c[1].to_string())
}

/// `parseCcSwitchProviderRow` for (id, app_type, name, is_current, settings_config).
pub fn parse_row(id: &Value, app_type: &Value, name: &Value, is_current: &Value, settings: &Value) -> Channel {
    let app_type = js_string(app_type).trim().to_string();
    let protocol = if app_type == "claude" || app_type == "claude-desktop" { "anthropic" } else { "openai-compatible" };
    let mut base_url: Option<String> = None;
    let mut model_id: Option<String> = None;
    let mut api_key: Option<String> = None;
    let mut models: Vec<String> = Vec::new();
    let raw = if truthy(settings) { js_string(settings) } else { "{}".into() };
    let cfg: Value = serde_json::from_str(&raw).unwrap_or(Value::Null);
    if cfg.is_object() || cfg.is_array() {
        if let Some(env) = cfg.get("env").filter(|e| e.is_object() || e.is_array()) {
            if let Some(url) = non_blank(first_present(env, &["ANTHROPIC_BASE_URL", "ANTHROPIC_API_URL", "OPENAI_BASE_URL"])) {
                base_url = normalize_url(&url);
            }
            api_key = non_blank(first_present(env, &["ANTHROPIC_AUTH_TOKEN", "ANTHROPIC_API_KEY", "OPENAI_API_KEY"]));
            for key in [
                "ANTHROPIC_MODEL",
                "ANTHROPIC_DEFAULT_OPUS_MODEL",
                "ANTHROPIC_DEFAULT_SONNET_MODEL",
                "ANTHROPIC_DEFAULT_HAIKU_MODEL",
                "OPENAI_MODEL",
            ] {
                if let Some(m) = non_blank(env.get(key)) {
                    model_id.get_or_insert_with(|| m.clone());
                    push_unique(&mut models, m);
                }
            }
        }
        if let Some(config) = cfg.get("config").and_then(Value::as_str).filter(|c| !c.trim().is_empty()) {
            if base_url.is_none()
                && let Some(url) = toml_value(config, "base_url")
            {
                base_url = normalize_url(&url);
            }
            if let Some(model) = toml_value(config, "model") {
                model_id.get_or_insert_with(|| model.trim().to_string());
                push_unique(&mut models, model.trim().to_string());
            }
        }
        if let Some(auth) = cfg.get("auth").filter(|a| a.is_object() || a.is_array())
            && api_key.is_none()
        {
            api_key = non_blank(first_present(auth, &["OPENAI_API_KEY", "api_key", "apiKey"]));
        }
        if let Some(catalog) = cfg.get("modelCatalog").filter(|c| c.is_object() || c.is_array()) {
            for key in keys(catalog) {
                if !key.trim().is_empty() {
                    push_unique(&mut models, key.trim().to_string());
                }
            }
        }
        let options_url = cfg.get("options").filter(|o| o.is_object() || o.is_array()).and_then(|o| o.get("baseURL"));
        let direct_url = first_present(&cfg, &["base_url", "baseUrl", "url"]).or(options_url.filter(|v| !v.is_null()));
        if base_url.is_none()
            && let Some(url) = non_blank(direct_url)
        {
            base_url = normalize_url(&url);
        }
        if api_key.is_none() {
            api_key = non_blank(first_present(&cfg, &["api_key", "apiKey"]));
        }
        if model_id.is_none()
            && let Some(model) = non_blank(cfg.get("model"))
        {
            push_unique(&mut models, model.clone());
            model_id = Some(model);
        }
        match cfg.get("models") {
            Some(Value::Array(list)) => {
                for m in list {
                    if let Some(s) = non_blank(Some(m)) {
                        push_unique(&mut models, s);
                    } else if let Some(id) = m.get("id").and_then(Value::as_str) {
                        push_unique(&mut models, id.trim().to_string());
                    }
                }
            }
            Some(obj @ Value::Object(_)) => {
                for key in keys(obj) {
                    if !key.trim().is_empty() {
                        push_unique(&mut models, key.trim().to_string());
                    }
                }
            }
            _ => {}
        }
    }
    let id_text = js_string(id);
    Channel {
        name: if truthy(name) { js_string(name) } else { id_text.clone() },
        id: id_text,
        app_type,
        base_url,
        model_id,
        is_current: truthy(is_current),
        api_key,
        protocol,
        models,
    }
}

fn read_channel(row: &Row) -> rusqlite::Result<Channel> {
    Ok(parse_row(&cell(row, 0), &cell(row, 1), &cell(row, 2), &cell(row, 3), &cell(row, 4)))
}

/// Proxy settings and channels; a missing table or a locked or damaged file gives what could be read.
pub fn read(home: &Path) -> Contents {
    let mut contents = Contents::default();
    let Some(conn) = open(home) else { return contents };
    let proxies: Vec<(Value, Value, Value, Value)> = conn
        .prepare("SELECT app_type, proxy_enabled, listen_address, listen_port, live_takeover_active FROM proxy_config")
        .and_then(|mut stmt| stmt.query_map([], |r| Ok((cell(r, 1), cell(r, 2), cell(r, 3), cell(r, 4))))?.collect())
        .unwrap_or_default();
    let address = |(_, addr, port, _): &(Value, Value, Value, Value)| {
        let host = if truthy(addr) { js_string(addr) } else { "127.0.0.1".into() };
        let port = if truthy(port) { js_string(port) } else { "15721".into() };
        format!("http://{host}:{port}")
    };
    if let Some(active) = proxies.iter().find(|p| is_one(&p.0) || is_one(&p.3)) {
        contents.proxy_enabled = true;
        contents.proxy_base_url = Some(address(active));
    } else if let Some(first) = proxies.first() {
        contents.proxy_base_url = Some(address(first));
    }
    let sql =
        "SELECT id, app_type, name, is_current, settings_config FROM providers ORDER BY is_current DESC, sort_index ASC, created_at ASC";
    if let Ok(mut stmt) = conn.prepare(sql)
        && let Ok(rows) = stmt.query_map([], read_channel)
    {
        contents.channels = rows.flatten().collect();
    }
    contents
}

/// One channel by id, with its key, for an import.
pub fn channel(home: &Path, id: &str) -> Option<Channel> {
    let conn = open(home)?;
    conn.query_row("SELECT id, app_type, name, is_current, settings_config FROM providers WHERE id = ? LIMIT 1", [id], read_channel).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn channel_rows_read_like_the_typescript_scanner() {
        let settings = json!(
            r#"{"env":{"ANTHROPIC_BASE_URL":"https://relay.example/api/","ANTHROPIC_AUTH_TOKEN":" tok ","ANTHROPIC_MODEL":"m1","OPENAI_MODEL":"m2"},"modelCatalog":{"m3":{}},"models":[" m4 ",{"id":"m5"}]}"#
        );
        let ch = parse_row(&json!(7), &json!(" claude "), &Value::Null, &json!(1), &settings);
        assert_eq!((ch.id.as_str(), ch.name.as_str(), ch.app_type.as_str(), ch.protocol), ("7", "7", "claude", "anthropic"));
        assert_eq!(ch.base_url.as_deref(), Some("https://relay.example/api"));
        assert_eq!((ch.model_id.as_deref(), ch.api_key.as_deref(), ch.is_current), (Some("m1"), Some("tok"), true));
        assert_eq!(ch.models, ["m1", "m2", "m3", "m4", "m5"]);
        let json = ch.to_json().to_string();
        assert!(json.contains("\"hasCredential\":true") && !json.contains("tok"), "the key never leaves");

        let codex = parse_row(
            &json!("c"),
            &json!("codex"),
            &json!("n"),
            &json!(0),
            &json!("{\"config\":\"model = \\\"x\\\"\\nbase_url = 'http://127.0.0.1:9/v1/'\",\"auth\":{\"OPENAI_API_KEY\":\"k\"}}"),
        );
        assert_eq!(
            (codex.base_url.as_deref(), codex.model_id.as_deref(), codex.protocol),
            (Some("http://127.0.0.1:9/v1"), Some("x"), "openai-compatible")
        );
        assert!(codex.api_key.is_some());
        let broken = parse_row(&json!("b"), &Value::Null, &json!(""), &json!("0"), &json!("not json"));
        assert!(broken.base_url.is_none() && broken.models.is_empty() && broken.is_current, "\"0\" is truthy in JavaScript");
    }

    #[test]
    fn database_is_read_only_and_must_stay_in_its_folder() {
        let home = crate::util::test_dir("ccswitch");
        std::fs::create_dir_all(home.join(".cc-switch")).unwrap();
        {
            let conn = Connection::open(db_path(&home)).unwrap();
            conn.execute_batch(
                "CREATE TABLE proxy_config (app_type TEXT, proxy_enabled INTEGER, listen_address TEXT, listen_port INTEGER, live_takeover_active INTEGER);
                 INSERT INTO proxy_config VALUES ('claude', 0, '', 0, 1);
                 CREATE TABLE providers (id TEXT, app_type TEXT, name TEXT, is_current INTEGER, settings_config TEXT, sort_index INTEGER, created_at INTEGER);
                 INSERT INTO providers VALUES ('a', 'codex', 'A', 0, '{\"base_url\":\"https://a.example\"}', 2, 1);
                 INSERT INTO providers VALUES ('b', 'claude', 'B', 1, '{}', 1, 1);",
            )
            .unwrap();
        }
        let contents = read(&home);
        assert_eq!(contents.proxy_base_url.as_deref(), Some("http://127.0.0.1:15721"));
        assert!(contents.proxy_enabled);
        assert_eq!(contents.channels.iter().map(|c| c.id.as_str()).collect::<Vec<_>>(), ["b", "a"]);
        assert_eq!(channel(&home, "a").unwrap().base_url.as_deref(), Some("https://a.example"));
        assert!(channel(&home, "zz").is_none());
        let before = std::fs::read(db_path(&home)).unwrap();
        let _ = read(&home);
        assert_eq!(std::fs::read(db_path(&home)).unwrap(), before, "nothing is written");
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_database_linked_from_elsewhere_is_not_opened() {
        let home = crate::util::test_dir("ccswitch-link");
        let outside = crate::util::test_dir("ccswitch-outside");
        Connection::open(outside.join("other.db")).unwrap().execute_batch("CREATE TABLE providers (id TEXT);").unwrap();
        std::fs::create_dir_all(home.join(".cc-switch")).unwrap();
        std::os::unix::fs::symlink(outside.join("other.db"), db_path(&home)).unwrap();
        assert!(open(&home).is_none());
        std::fs::remove_dir_all(&home).unwrap();
        std::fs::remove_dir_all(&outside).unwrap();
    }
}
