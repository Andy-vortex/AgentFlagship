//! Dispatch transcripts with their backfill from older thread rows (queries-transcripts.ts), the
//! token efficiency summary (queries-telemetry.ts) and the 3D office settings (queries-office.ts).

use std::collections::HashMap;

use regex::Regex;
use rusqlite::{Connection, Row, params};
use serde_json::{Map, Value, json};

use super::{number, opt_text, parse_json, text};
use crate::error::ApiResult;
use crate::orchestrator::routing::js_number;
use crate::util;

const STAGES: [&str; 5] = ["supervisor-flagship", "worker-free", "worker-cheap", "worker-fallback", "worker-default"];

fn map_transcript(row: &Row) -> Value {
    let mut m = Map::new();
    m.insert("id".into(), json!(text(row, "id")));
    m.insert("sessionId".into(), json!(text(row, "session_id")));
    m.insert("threadId".into(), json!(text(row, "thread_id")));
    m.insert("timestamp".into(), number(row, "timestamp", 0));
    m.insert("supervisorId".into(), json!(text(row, "supervisor_id")));
    m.insert("supervisorName".into(), json!(text(row, "supervisor_name")));
    m.insert("workerAgentId".into(), json!(text(row, "worker_agent_id")));
    m.insert("workerAgentName".into(), json!(text(row, "worker_agent_name")));
    m.insert("modelId".into(), json!(text(row, "model_id")));
    if let Some(stage) = opt_text(row, "route_stage").filter(|s| STAGES.contains(&s.as_str())) {
        m.insert("routeStage".into(), json!(stage));
    }
    m.insert("taskTitle".into(), json!(text(row, "task_title")));
    m.insert("dispatchedPrompt".into(), json!(text(row, "dispatched_prompt")));
    if let Some(system) = opt_text(row, "system_prompt").filter(|s| !s.is_empty()) {
        m.insert("systemPrompt".into(), json!(system));
    }
    m.insert("prerequisiteSkills".into(), parse_json(row, "prerequisite_skills_json").filter(Value::is_array).unwrap_or(json!([])));
    m.insert("isDirectMention".into(), json!(row.get::<_, Option<f64>>("is_direct_mention").ok().flatten() == Some(1.0)));
    Value::Object(m)
}

/// `resolveSupervisorDisplayName`.
pub fn supervisor_display_name(id: &str) -> String {
    match id {
        "claude" => "Claude Code",
        "codex" => "Codex CLI",
        "gemini" => "Gemini CLI",
        "opencode" => "OpenCode",
        "antigravity" | "agy" => "Antigravity CLI",
        "grok" => "Grok CLI",
        "cursor" => "Cursor CLI",
        "codebuddy" | "workbuddy" => "CodeBuddy / WorkBuddy",
        "qwen" => "Qwen Code",
        "kimi" => "Kimi Code CLI",
        "copilot" => "GitHub Copilot CLI",
        "" => "Claude Code",
        other => other,
    }
    .to_string()
}

fn ts(v: &Value) -> f64 {
    v["timestamp"].as_f64().unwrap_or(0.0)
}

/// `listDispatchTranscripts`: stored transcripts, topped up from older thread rows.
pub fn list_dispatch_transcripts(conn: &Connection, limit: i64, session: Option<&str>) -> ApiResult<Vec<Value>> {
    let limit = limit.clamp(1, 100);
    let persisted: Vec<Value> = match session {
        Some(s) => {
            let mut stmt =
                conn.prepare_cached("SELECT * FROM dispatch_transcripts WHERE session_id = ? ORDER BY timestamp DESC LIMIT ?")?;
            stmt.query_map(params![s, limit], |row| Ok(map_transcript(row)))?.collect::<Result<_, _>>()?
        }
        None => {
            let mut stmt = conn.prepare_cached("SELECT * FROM dispatch_transcripts ORDER BY timestamp DESC LIMIT ?")?;
            stmt.query_map(params![limit], |row| Ok(map_transcript(row)))?.collect::<Result<_, _>>()?
        }
    };
    if persisted.len() as i64 >= limit {
        return Ok(persisted);
    }
    let seen: Vec<String> = persisted.iter().filter_map(|p| p["threadId"].as_str().map(str::to_string)).collect();
    let base = "SELECT t.id, t.session_id, t.agent_id, t.agent_name, t.title, t.execution_spec, t.receipt_json, t.log_snapshot, \
                t.created_at, s.supervisor_agent_id FROM thread_nodes t LEFT JOIN sessions s ON s.id = t.session_id";
    let model_re = Regex::new(r"模型:\s*([^\s·\r\n]+)").expect("model pattern");
    let legacy = |row: &Row| -> rusqlite::Result<Option<Value>> {
        let thread = text(row, "id");
        if thread.is_empty() || seen.contains(&thread) {
            return Ok(None);
        }
        let supervisor = Some(text(row, "supervisor_agent_id")).filter(|s| !s.is_empty()).unwrap_or_else(|| "claude".into());
        let receipt = parse_json(row, "receipt_json");
        let test_output = receipt.as_ref().and_then(|r| r["testOutput"].as_str()).unwrap_or_default().to_string();
        let source = format!("{test_output}\n{}", text(row, "log_snapshot"));
        let model =
            model_re.captures(&source).map(|c| c[1].trim().to_string()).filter(|m| !m.is_empty()).unwrap_or_else(|| "历史派单记录".into());
        let spec = text(row, "execution_spec");
        let prompt = if spec.trim().is_empty() { text(row, "title") } else { spec.trim().to_string() };
        Ok(Some(json!({
            "id": format!("legacy_{thread}"), "sessionId": text(row, "session_id"), "threadId": thread,
            "timestamp": number(row, "created_at", 0), "supervisorId": supervisor, "supervisorName": supervisor_display_name(&supervisor),
            "workerAgentId": text(row, "agent_id"), "workerAgentName": text(row, "agent_name"), "modelId": model,
            "taskTitle": text(row, "title"), "dispatchedPrompt": prompt, "prerequisiteSkills": [], "isDirectMention": false,
        })))
    };
    let backfilled: Vec<Option<Value>> = match session {
        Some(s) => {
            let mut stmt = conn.prepare(&format!("{base} WHERE t.session_id = ? ORDER BY t.created_at DESC LIMIT ?"))?;
            stmt.query_map(params![s, limit], |r| legacy(r))?.collect::<Result<_, _>>()?
        }
        None => {
            let mut stmt = conn.prepare(&format!("{base} ORDER BY t.created_at DESC LIMIT ?"))?;
            stmt.query_map(params![limit], |r| legacy(r))?.collect::<Result<_, _>>()?
        }
    };
    let mut all: Vec<Value> = persisted.into_iter().chain(backfilled.into_iter().flatten()).collect();
    all.sort_by(|a, b| ts(b).partial_cmp(&ts(a)).unwrap_or(std::cmp::Ordering::Equal));
    all.truncate(limit as usize);
    Ok(all)
}

pub fn clear_dispatch_transcripts(conn: &Connection, session: Option<&str>) -> ApiResult<usize> {
    Ok(match session {
        Some(s) => conn.execute("DELETE FROM dispatch_transcripts WHERE session_id = ?", [s])?,
        None => conn.execute("DELETE FROM dispatch_transcripts", [])?,
    })
}

fn n(row: &Row, column: &str) -> f64 {
    number(row, column, 0).as_f64().unwrap_or(0.0)
}

fn map_telemetry(row: &Row) -> Value {
    let phase = match text(row, "phase").as_str() {
        "planning" => "planning",
        "rework" => "rework",
        _ => "worker",
    };
    let thread = opt_text(row, "thread_id");
    json!({
        "id": text(row, "id"), "sessionId": text(row, "session_id"), "threadId": thread, "agentId": text(row, "agent_id"),
        "agentName": text(row, "agent_name"), "modelId": text(row, "model_id"), "phase": phase, "attempt": number(row, "attempt", 1),
        "promptTokens": number(row, "prompt_tokens", 0), "completionTokens": number(row, "completion_tokens", 0),
        "cachedPromptTokens": number(row, "cached_prompt_tokens", 0), "staticPrefixTokens": number(row, "static_prefix_tokens", 0),
        "contextPackTokens": number(row, "context_pack_tokens", 0), "reworkWasteTokens": number(row, "rework_waste_tokens", 0),
        "savedDiagChars": number(row, "saved_diag_chars", 0), "prefixHash": text(row, "prefix_hash"), "createdAt": number(row, "created_at", 0),
    })
}

/// `Number(x.toFixed(4))` for a non-negative ratio.
fn four_places(x: f64) -> f64 {
    (x * 10_000.0).round() / 10_000.0
}

/// `getTokenEfficiencySummary` over the latest 500 records.
pub fn token_efficiency(conn: &Connection, session: Option<&str>) -> ApiResult<Value> {
    struct Rec {
        json: Value,
        prompt: f64,
        completion: f64,
        cached: f64,
        prefix: f64,
        pack: f64,
        waste: f64,
        diag: f64,
    }
    let read = |row: &Row| -> rusqlite::Result<Rec> {
        Ok(Rec {
            json: map_telemetry(row),
            prompt: n(row, "prompt_tokens"),
            completion: n(row, "completion_tokens"),
            cached: n(row, "cached_prompt_tokens"),
            prefix: n(row, "static_prefix_tokens"),
            pack: n(row, "context_pack_tokens"),
            waste: n(row, "rework_waste_tokens"),
            diag: n(row, "saved_diag_chars"),
        })
    };
    let records: Vec<Rec> = match session {
        Some(s) => {
            let mut stmt =
                conn.prepare_cached("SELECT * FROM task_token_telemetry WHERE session_id = ? ORDER BY created_at DESC LIMIT 500")?;
            stmt.query_map([s], read)?.collect::<Result<_, _>>()?
        }
        None => {
            let mut stmt = conn.prepare_cached("SELECT * FROM task_token_telemetry ORDER BY created_at DESC LIMIT 500")?;
            stmt.query_map([], read)?.collect::<Result<_, _>>()?
        }
    };
    let (mut prompt, mut completion, mut cached, mut prefix, mut waste, mut diag, mut pack_sum, mut pack_calls) =
        (0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0u64);
    let mut phases: Vec<(&str, u64, f64, f64)> = vec![("planning", 0, 0.0, 0.0), ("worker", 0, 0.0, 0.0), ("rework", 0, 0.0, 0.0)];
    let mut prefixes: HashMap<String, u64> = HashMap::new();
    for r in &records {
        prompt += r.prompt;
        completion += r.completion;
        cached += r.cached;
        prefix += r.prefix;
        waste += r.waste;
        diag += r.diag;
        if r.pack > 0.0 {
            pack_sum += r.pack;
            pack_calls += 1;
        }
        if let Some(hash) = r.json["prefixHash"].as_str().filter(|h| !h.is_empty()) {
            *prefixes.entry(hash.to_string()).or_default() += 1;
        }
        if let Some(bucket) = phases.iter_mut().find(|p| r.json["phase"] == p.0) {
            bucket.1 += 1;
            bucket.2 += r.prompt;
            bucket.3 += r.completion;
        }
    }
    let repeats: u64 = prefixes.values().filter(|c| **c > 1).map(|c| c - 1).sum();
    let total = prompt + completion;
    let cacheable = if prompt > 0.0 { four_places(prefix / prompt).min(1.0) } else { 0.0 };
    let waste_ratio = if total > 0.0 { four_places(waste / total).min(1.0) } else { 0.0 };
    let phase_total = |name: &str| phases.iter().find(|p| p.0 == name).map_or(0.0, |p| p.2 + p.3);
    let mut out = Map::new();
    if let Some(s) = session {
        out.insert("sessionId".into(), json!(s));
    }
    out.insert("totalCalls".into(), json!(records.len()));
    out.insert("totalTokens".into(), js_number(total));
    out.insert("promptTokens".into(), js_number(prompt));
    out.insert("completionTokens".into(), js_number(completion));
    out.insert("cachedPromptTokens".into(), js_number(cached));
    out.insert("staticPrefixTokens".into(), js_number(prefix));
    out.insert("cacheablePrefixRatio".into(), js_number(cacheable));
    out.insert("prefixRepeatHits".into(), json!(repeats));
    out.insert("planningTokens".into(), js_number(phase_total("planning")));
    out.insert("workerTokens".into(), js_number(phase_total("worker")));
    out.insert("reworkWasteTokens".into(), js_number(waste));
    out.insert("reworkWasteRatio".into(), js_number(waste_ratio));
    out.insert("avgContextPackTokens".into(), js_number(if pack_calls > 0 { (pack_sum / pack_calls as f64).round() } else { 0.0 }));
    out.insert("totalSavedDiagChars".into(), js_number(diag));
    let by_phase: Vec<Value> = phases
        .iter()
        .map(|(name, calls, p, c)| {
            json!({"phase": name, "calls": calls, "promptTokens": js_number(*p), "completionTokens": js_number(*c), "totalTokens": js_number(p + c)})
        })
        .collect();
    out.insert("byPhase".into(), json!(by_phase));
    out.insert("recent".into(), Value::Array(records.into_iter().take(15).map(|r| r.json).collect()));
    Ok(Value::Object(out))
}

/// Stored dispatch transcripts kept (`MAX_DISPATCH_TRANSCRIPTS`).
const MAX_DISPATCH_TRANSCRIPTS: i64 = 50;
/// UTF-16 units of a transcript's prompt and system prompt kept (`MAX_TRANSCRIPT_*_CHARS`).
const MAX_TRANSCRIPT_PROMPT_CHARS: usize = 4_000;
const MAX_TRANSCRIPT_SYSTEM_CHARS: usize = 1_500;

fn truncated(text: &str, units: usize) -> String {
    if crate::orchestrator::text::js_len(text) > units {
        format!("{}\n...(truncated)", crate::orchestrator::text::js_head(text, units))
    } else {
        text.to_string()
    }
}

/// `addDispatchTranscript`: stores one transcript (a `DispatchTranscriptItem`; `id` and
/// `timestamp` are made when missing) and keeps the latest 50. Answers the item as stored.
pub fn add_dispatch_transcript(conn: &Connection, item: &Value) -> ApiResult<Value> {
    let s = |k: &str| item[k].as_str().unwrap_or_default().to_string();
    let id = item["id"].as_str().filter(|i| !i.is_empty()).map_or_else(|| format!("disp_{}", util::uuid_prefix(8)), str::to_string);
    let timestamp = item["timestamp"].as_i64().unwrap_or_else(util::now_ms);
    let prompt = truncated(&s("dispatchedPrompt"), MAX_TRANSCRIPT_PROMPT_CHARS);
    let system = item["systemPrompt"].as_str().filter(|p| !p.is_empty()).map(|p| truncated(p, MAX_TRANSCRIPT_SYSTEM_CHARS));
    let skills = item.get("prerequisiteSkills").filter(|v| v.is_array()).cloned().unwrap_or(json!([]));
    let stage = item["routeStage"].as_str().filter(|r| !r.is_empty());
    let mention = item["isDirectMention"] == true;
    conn.execute(
        "INSERT OR REPLACE INTO dispatch_transcripts (id, session_id, thread_id, timestamp, supervisor_id, supervisor_name, \
         worker_agent_id, worker_agent_name, model_id, route_stage, task_title, dispatched_prompt, system_prompt, \
         prerequisite_skills_json, is_direct_mention) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        params![
            id,
            s("sessionId"),
            s("threadId"),
            timestamp,
            s("supervisorId"),
            s("supervisorName"),
            s("workerAgentId"),
            s("workerAgentName"),
            s("modelId"),
            stage,
            s("taskTitle"),
            prompt,
            system,
            skills.to_string(),
            i64::from(mention)
        ],
    )?;
    conn.execute(
        "DELETE FROM dispatch_transcripts WHERE id NOT IN (SELECT id FROM dispatch_transcripts ORDER BY timestamp DESC LIMIT ?)",
        [MAX_DISPATCH_TRANSCRIPTS],
    )?;
    let mut stored = item.as_object().cloned().unwrap_or_default();
    stored.insert("id".into(), json!(id));
    stored.insert("timestamp".into(), json!(timestamp));
    stored.insert("dispatchedPrompt".into(), json!(prompt));
    match system {
        Some(system) => stored.insert("systemPrompt".into(), json!(system)),
        None => stored.remove("systemPrompt"),
    };
    stored.insert("prerequisiteSkills".into(), skills);
    Ok(Value::Object(stored))
}

/// One row of `task_token_telemetry` (`recordTelemetryMetric`).
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct TelemetryRow {
    pub session_id: String,
    pub thread_id: Option<String>,
    pub agent_id: String,
    pub agent_name: String,
    pub model_id: String,
    /// `planning`, `worker` or `rework`.
    pub phase: String,
    pub attempt: i64,
    pub prompt_tokens: f64,
    pub completion_tokens: f64,
    pub cached_prompt_tokens: f64,
    pub static_prefix_tokens: f64,
    pub context_pack_tokens: f64,
    pub saved_diag_chars: f64,
    pub prefix_hash: String,
}

/// `Math.max(0, Math.round(n))`.
fn tokens(n: f64) -> i64 {
    if n.is_finite() { (n + 0.5).floor().max(0.0) as i64 } else { 0 }
}

/// `recordTelemetryMetric` with `recordTaskTokenTelemetry`: id `tel_` + 12 characters, the
/// model `default-model` when blank, a rework row's whole usage as rework waste; only the latest
/// 500 rows are kept. Answers the id.
#[cfg(test)]
pub fn record_telemetry(conn: &Connection, row: &TelemetryRow) -> ApiResult<String> {
    let id = format!("tel_{}", util::uuid_prefix(12));
    record_telemetry_as(conn, &id, util::now_ms(), row)?;
    Ok(id)
}

/// The same under an id and a time given beforehand, so that a second time changes nothing.
pub fn record_telemetry_as(conn: &Connection, id: &str, at: i64, row: &TelemetryRow) -> ApiResult<()> {
    let (prompt, completion) = (tokens(row.prompt_tokens), tokens(row.completion_tokens));
    let waste = if row.phase == "rework" { prompt + completion } else { 0 };
    let model = if row.model_id.is_empty() { "default-model" } else { row.model_id.as_str() };
    conn.execute(
        "INSERT OR REPLACE INTO task_token_telemetry (id, session_id, thread_id, agent_id, agent_name, model_id, phase, attempt, \
         prompt_tokens, completion_tokens, cached_prompt_tokens, static_prefix_tokens, context_pack_tokens, rework_waste_tokens, \
         saved_diag_chars, prefix_hash, created_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        params![
            id,
            row.session_id,
            row.thread_id,
            row.agent_id,
            row.agent_name,
            model,
            row.phase,
            row.attempt,
            prompt,
            completion,
            tokens(row.cached_prompt_tokens),
            tokens(row.static_prefix_tokens),
            tokens(row.context_pack_tokens),
            waste,
            tokens(row.saved_diag_chars),
            row.prefix_hash,
            at
        ],
    )?;
    conn.execute(
        "DELETE FROM task_token_telemetry WHERE id NOT IN (SELECT id FROM task_token_telemetry ORDER BY created_at DESC LIMIT 500)",
        [],
    )?;
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// 3D office settings

const OFFICE3D_KEY: &str = "office3d_diy_config";
const SHAPES: [&str; 12] =
    ["box", "cylinder", "sphere", "cone", "torus", "pyramid", "server_rack", "big_screen", "cat_bed", "trophy", "floor_lamp", "glb"];

/// JavaScript's `Number(v)` for the values JSON can carry.
fn js_to_number(v: &Value) -> f64 {
    match v {
        Value::Null => 0.0,
        Value::Bool(b) => f64::from(u8::from(*b)),
        Value::Number(n) => n.as_f64().unwrap_or(f64::NAN),
        Value::String(s) => js_string_number(s),
        Value::Array(a) if a.is_empty() => 0.0,
        Value::Array(a) if a.len() == 1 && !a[0].is_array() && !a[0].is_object() => match &a[0] {
            Value::Null => 0.0,
            Value::Bool(_) => f64::NAN,
            other => js_to_number(other),
        },
        _ => f64::NAN,
    }
}

/// `Number(string)`: decimal (with exponent), `0x`/`0o`/`0b` integers and `Infinity`.
pub fn js_string_number(s: &str) -> f64 {
    let t = s.trim();
    if t.is_empty() {
        return 0.0;
    }
    let (sign, body) = match t.strip_prefix('-') {
        Some(rest) => (-1.0, rest),
        None => (1.0, t.strip_prefix('+').unwrap_or(t)),
    };
    if body == "Infinity" {
        return sign * f64::INFINITY;
    }
    for (prefix, radix) in [("0x", 16), ("0X", 16), ("0o", 8), ("0O", 8), ("0b", 2), ("0B", 2)] {
        if let Some(digits) = t.strip_prefix(prefix) {
            return u64::from_str_radix(digits, radix).map_or(f64::NAN, |v| v as f64);
        }
    }
    let plain = body.chars().all(|c| c.is_ascii_digit() || matches!(c, '.' | 'e' | 'E' | '+' | '-'));
    if plain { t.parse::<f64>().unwrap_or(f64::NAN) } else { f64::NAN }
}

/// The first `n` UTF-16 units of a string, as `String.prototype.slice(0, n)` keeps them.
fn utf16_prefix(s: &str, n: usize) -> String {
    let mut units = 0;
    let mut out = String::new();
    for ch in s.chars() {
        units += ch.len_utf16();
        if units > n {
            break;
        }
        out.push(ch);
    }
    out
}

fn trimmed(v: &Value, max: usize) -> Option<String> {
    v.as_str().map(str::trim).filter(|s| !s.is_empty()).map(|s| utf16_prefix(s, max))
}

/// `sanitizeOffice3DDiyItems`: at most 60 items, unknown values replaced, numbers clamped.
pub fn sanitize_items(raw: &Value) -> Vec<Value> {
    let Some(items) = raw.as_array() else { return Vec::new() };
    let color_re = Regex::new("^#[0-9a-fA-F]{6}$").expect("color pattern");
    let mut out = Vec::new();
    for obj in items.iter().take(60).filter(|e| e.is_object() || e.is_array()) {
        let pick =
            |key: &str, allowed: &[&str], fallback: &str| obj[key].as_str().filter(|s| allowed.contains(s)).unwrap_or(fallback).to_string();
        let shape = pick("shape", &SHAPES, "box");
        let mut item = Map::new();
        item.insert("id".into(), json!(trimmed(&obj["id"], 48).unwrap_or_else(|| format!("diy_{}", util::uuid_prefix(8)))));
        item.insert("name".into(), json!(trimmed(&obj["name"], 48).unwrap_or_else(|| shape.clone())));
        item.insert("shape".into(), json!(shape));
        for (key, min, max, fallback) in [
            ("x", 0.2, 15.8, 8.0),
            ("y", 0.0, 4.0, 0.0),
            ("z", 0.2, 11.8, 6.0),
            ("sx", 0.2, 5.0, 1.0),
            ("sy", 0.2, 5.0, 1.0),
            ("sz", 0.2, 5.0, 1.0),
            ("rotationY", -360.0, 360.0, 0.0),
        ] {
            let value = obj.get(key).map_or(fallback, |v| {
                let n = js_to_number(v);
                if n.is_finite() { n.clamp(min, max) } else { fallback }
            });
            item.insert(key.into(), js_number(value));
        }
        let color = obj["color"].as_str().map(str::trim).filter(|c| color_re.is_match(c)).unwrap_or("#38bdf8");
        item.insert("color".into(), json!(color));
        item.insert("material".into(), json!(pick("material", &["matte", "metal", "glass", "neon"], "matte")));
        item.insert("animation".into(), json!(pick("animation", &["none", "spin", "float"], "none")));
        if let Some(url) = trimmed(&obj["glbUrl"], 500) {
            item.insert("glbUrl".into(), json!(url));
        }
        item.insert("visible".into(), json!(obj["visible"] != Value::Bool(false)));
        out.push(Value::Object(item));
    }
    out
}

fn lighting(v: &Value) -> Option<&'static str> {
    match v.as_str() {
        Some("auto") => Some("auto"),
        Some("on") => Some("on"),
        Some("off") => Some("off"),
        _ => None,
    }
}

fn config(lighting_mode: &str, items: Vec<Value>, avatar: Option<String>, updated_at: Option<Value>) -> Value {
    let mut m = Map::new();
    m.insert("lightingMode".into(), json!(lighting_mode));
    m.insert("items".into(), Value::Array(items));
    if let Some(url) = avatar {
        m.insert("avatarGlbUrl".into(), json!(url));
    }
    if let Some(at) = updated_at {
        m.insert("updatedAt".into(), at);
    }
    Value::Object(m)
}

/// `getOffice3DDiyConfig`.
pub fn office3d_config(conn: &Connection) -> ApiResult<Value> {
    let row = conn
        .query_row("SELECT value_json, updated_at FROM app_settings WHERE key = ?", [OFFICE3D_KEY], |row| {
            Ok((parse_json(row, "value_json"), number(row, "updated_at", 0)))
        })
        .ok();
    let Some((parsed, updated_at)) = row else { return Ok(config("auto", Vec::new(), None, None)) };
    let parsed = parsed.filter(|p| p.is_object()).unwrap_or(json!({}));
    let mode = match parsed["lightingMode"].as_str() {
        Some("on") => "on",
        Some("off") => "off",
        _ => "auto",
    };
    Ok(config(mode, sanitize_items(&parsed["items"]), trimmed(&parsed["avatarGlbUrl"], 500), Some(updated_at)))
}

/// `saveOffice3DDiyConfig`: fields left out keep their stored value.
pub fn save_office3d_config(conn: &Connection, input: &Value) -> ApiResult<Value> {
    let current = office3d_config(conn)?;
    let mode = lighting(&input["lightingMode"]).or_else(|| lighting(&current["lightingMode"])).unwrap_or("auto");
    let items = match input.get("items") {
        Some(items) => sanitize_items(items),
        None => current["items"].as_array().cloned().unwrap_or_default(),
    };
    let avatar = match input.get("avatarGlbUrl") {
        Some(v) => trimmed(v, 500),
        None => current["avatarGlbUrl"].as_str().map(str::to_string),
    };
    let now = util::now_ms();
    let next = config(mode, items, avatar, Some(json!(now)));
    conn.execute(
        "INSERT OR REPLACE INTO app_settings (key, value_json, updated_at) VALUES (?, ?, ?)",
        params![OFFICE3D_KEY, next.to_string(), now],
    )?;
    Ok(next)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn telemetry_rows_are_written_rounded_and_pruned_to_500() {
        let conn = util::test_conn("telemetry-write");
        let row = TelemetryRow {
            session_id: "s1".into(),
            thread_id: Some("t1".into()),
            agent_id: "codex".into(),
            agent_name: "Codex CLI".into(),
            phase: "rework".into(),
            attempt: 2,
            prompt_tokens: 10.6,
            completion_tokens: -4.0,
            static_prefix_tokens: 3.0,
            prefix_hash: "abc".into(),
            ..TelemetryRow::default()
        };
        let id = record_telemetry(&conn, &row).unwrap();
        assert!(id.starts_with("tel_") && id.len() == 16, "{id}");
        let summary = token_efficiency(&conn, Some("s1")).unwrap();
        let recent = &summary["recent"][0];
        assert_eq!(
            (recent["modelId"].as_str(), recent["phase"].as_str(), recent["attempt"].as_i64()),
            (Some("default-model"), Some("rework"), Some(2))
        );
        assert_eq!(
            (recent["promptTokens"].as_i64(), recent["completionTokens"].as_i64(), recent["reworkWasteTokens"].as_i64()),
            (Some(11), Some(0), Some(11))
        );
        assert_eq!(recent["threadId"], "t1");
        let worker = TelemetryRow { phase: "worker".into(), model_id: "o4".into(), thread_id: None, ..row };
        for _ in 0..505 {
            record_telemetry(&conn, &worker).unwrap();
        }
        let count: i64 = conn.query_row("SELECT COUNT(*) FROM task_token_telemetry", [], |r| r.get(0)).unwrap();
        assert_eq!(count, 500);
        let waste: i64 =
            conn.query_row("SELECT MAX(rework_waste_tokens) FROM task_token_telemetry WHERE phase = 'worker'", [], |r| r.get(0)).unwrap();
        assert_eq!(waste, 0, "only rework rows count as waste");
    }

    #[test]
    fn dispatch_transcripts_are_written_trimmed_and_pruned_to_50() {
        let conn = util::test_conn("transcript-write");
        let long = "长".repeat(4_100);
        let item = json!({"sessionId": "s1", "threadId": "t1", "supervisorId": "claude", "supervisorName": "Claude Code",
            "workerAgentId": "codex", "workerAgentName": "Codex CLI", "modelId": "o4-mini", "routeStage": "worker-cheap",
            "taskTitle": "写入", "dispatchedPrompt": long, "systemPrompt": "", "prerequisiteSkills": ["tdd"], "isDirectMention": true});
        let stored = add_dispatch_transcript(&conn, &item).unwrap();
        assert!(stored["id"].as_str().unwrap().starts_with("disp_"));
        assert!(stored.get("systemPrompt").is_none(), "an empty system prompt is left out");
        let listed = list_dispatch_transcripts(&conn, 10, Some("s1")).unwrap();
        assert_eq!(listed.len(), 1);
        let first = &listed[0];
        assert_eq!(first["dispatchedPrompt"].as_str().unwrap(), format!("{}\n...(truncated)", "长".repeat(4_000)));
        assert_eq!((first["routeStage"].as_str(), first["isDirectMention"].as_bool()), (Some("worker-cheap"), Some(true)));
        assert_eq!(first["prerequisiteSkills"], json!(["tdd"]));
        for i in 0..55 {
            let mut next = item.clone();
            next["threadId"] = json!(format!("t{i}"));
            next["timestamp"] = json!(1_000 + i);
            next["dispatchedPrompt"] = json!("短");
            add_dispatch_transcript(&conn, &next).unwrap();
        }
        let count: i64 = conn.query_row("SELECT COUNT(*) FROM dispatch_transcripts", [], |r| r.get(0)).unwrap();
        assert_eq!(count, 50);
    }

    #[test]
    fn office_items_are_sanitized_like_the_typescript_kernel() {
        let items = sanitize_items(&json!([
            {"id": " a ", "shape": "torus", "x": "3", "y": 99, "z": null, "sx": "x", "color": "#ABCDEF", "material": "gold", "visible": false},
            5,
            {"glbUrl": "  u  "}
        ]));
        assert_eq!(items.len(), 2);
        assert_eq!(items[0]["id"], "a");
        assert_eq!(items[0]["name"], "torus");
        assert_eq!(
            (items[0]["x"].clone(), items[0]["y"].clone(), items[0]["z"].clone(), items[0]["sx"].clone()),
            (json!(3), json!(4), json!(0.2), json!(1))
        );
        assert_eq!(
            (items[0]["color"].clone(), items[0]["material"].clone(), items[0]["visible"].clone()),
            (json!("#ABCDEF"), json!("matte"), json!(false))
        );
        assert!(items[1]["id"].as_str().unwrap().starts_with("diy_"));
        assert_eq!((items[1]["glbUrl"].clone(), items[1]["x"].clone()), (json!("u"), json!(8)));
        assert_eq!(sanitize_items(&json!((0..70).map(|_| json!({})).collect::<Vec<_>>())).len(), 60);
        assert_eq!(utf16_prefix("😀abc", 3), "😀a");
        assert_eq!((js_string_number(" 0x10 "), js_string_number("1e2"), js_string_number("-Infinity")), (16.0, 100.0, f64::NEG_INFINITY));
        assert!(js_string_number("inf").is_nan() && js_string_number("1_0").is_nan());
    }
}
