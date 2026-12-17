//! The skill library: Markdown files with a small front matter in `<data>/skills` and, per project,
//! `<workspace>/.agenthub/skills` (`SkillManager` of supervisor/skill-manager.ts). The file format,
//! the seeded default skills, the `.seeded-defaults.json` manifest and the skill ids
//! (`skill_` + the first ten hex digits of the SHA-1 of the file name) are the TypeScript kernel's,
//! so both kernels read and write the same library.

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use regex::Regex;
use serde_json::{Map, Value, json};
use sha1::{Digest, Sha1};

use crate::error::{ApiError, ApiResult};
use crate::orchestrator::routing::js_number;

mod defaults;

#[derive(Debug, Clone, PartialEq)]
pub struct Skill {
    pub id: String,
    pub filename: String,
    pub name: String,
    pub description: String,
    pub triggers: Vec<String>,
    pub content: String,
    pub enabled: bool,
    pub is_prerequisite: bool,
    pub scope: Option<String>,
    pub source: &'static str,
    pub updated_at: f64,
}

impl Skill {
    /// A `SkillItem`; the scope is present only on prerequisite skills.
    pub fn to_json(&self) -> Value {
        let mut m = Map::new();
        m.insert("id".into(), json!(self.id));
        m.insert("filename".into(), json!(self.filename));
        m.insert("name".into(), json!(self.name));
        m.insert("description".into(), json!(self.description));
        m.insert("triggers".into(), json!(self.triggers));
        m.insert("content".into(), json!(self.content));
        m.insert("enabled".into(), json!(self.enabled));
        m.insert("isPrerequisite".into(), json!(self.is_prerequisite));
        if let Some(scope) = &self.scope {
            m.insert("prerequisiteScope".into(), json!(scope));
        }
        m.insert("source".into(), json!(self.source));
        m.insert("updatedAt".into(), js_number(self.updated_at));
        Value::Object(m)
    }
}

pub fn skill_id(filename: &str) -> String {
    let digest = Sha1::digest(filename.as_bytes());
    let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
    format!("skill_{}", &hex[..10])
}

fn normalize_scope(raw: &str) -> &'static str {
    match raw.trim().to_lowercase().as_str() {
        "supervisor" => "supervisor",
        "worker" => "worker",
        _ => "both",
    }
}

/// `path.basename` of a trimmed name, characters outside the TypeScript pattern replaced by `-`,
/// then `.md` appended. The pattern is mirrored exactly, including its range quirk (open-questions.md).
pub fn sanitize_filename(raw: &str, now_ms: i64) -> String {
    let trimmed = raw.trim();
    let separators: &[char] = if cfg!(windows) { &['/', '\\'] } else { &['/'] };
    let stripped = trimmed.trim_end_matches(separators);
    let base = stripped.rsplit(separators).next().unwrap_or("");
    let mut out = String::new();
    for ch in base.chars() {
        let code = ch as u32;
        let allowed = ch.is_ascii_alphanumeric() || ch == '.' || (0x5F..=0x4E00).contains(&code) || ch == '-' || code == 0x9FA5;
        if allowed {
            out.push(ch);
        } else if code > 0xFFFF {
            // JavaScript replaces each half of a surrogate pair.
            out.push_str("--");
        } else {
            out.push('-');
        }
    }
    let with_ext = if out.to_lowercase().ends_with(".md") { out } else { format!("{out}.md") };
    if with_ext == ".md" { format!("skill-{now_ms}.md") } else { with_ext }
}

#[derive(Debug, Default, Clone, PartialEq)]
struct Parsed {
    name: Option<String>,
    description: String,
    triggers: Vec<String>,
    enabled: bool,
    prerequisite: bool,
    scope: &'static str,
    body: String,
}

fn strip_quotes(value: &str) -> String {
    let mut s = value;
    if let Some(rest) = s.strip_prefix(['\'', '"']) {
        s = rest;
    }
    if let Some(rest) = s.strip_suffix(['\'', '"']) {
        s = rest;
    }
    s.to_string()
}

/// Splits `---\n<block>\n---\n?<body>` (the TypeScript pattern, lazy on the block).
fn split_front_matter(text: &str) -> Option<(&str, &str)> {
    let rest = text.strip_prefix("---\n")?;
    let end = rest.find("\n---")?;
    let after = &rest[end + 4..];
    Some((&rest[..end], after.strip_prefix('\n').unwrap_or(after)))
}

fn heading(text: &str) -> Option<String> {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| Regex::new(r"(?m)^#\s+(.+)$").expect("heading pattern"));
    re.captures(text).map(|c| c[1].trim().to_string())
}

fn parse_front_matter(raw: &str, fallback: &str) -> Parsed {
    let normalized = raw.replace("\r\n", "\n");
    let Some((block, body)) = split_front_matter(&normalized) else {
        return Parsed {
            name: Some(heading(&normalized).unwrap_or_else(|| fallback.to_string())),
            enabled: true,
            scope: "both",
            body: normalized.clone(),
            ..Parsed::default()
        };
    };
    let body = body.trim_start().to_string();
    let mut p = Parsed { enabled: true, scope: "both", ..Parsed::default() };
    let mut reading_list = false;
    for line in block.split('\n') {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if reading_list && let Some(item) = trimmed.strip_prefix("- ") {
            let value = strip_quotes(item.trim());
            if !value.is_empty() {
                p.triggers.push(value);
            }
            continue;
        }
        reading_list = false;
        let Some(colon) = trimmed.find(':') else { continue };
        let key = trimmed[..colon].trim().to_lowercase();
        let value = trimmed[colon + 1..].trim();
        match key.as_str() {
            "name" => p.name = Some(strip_quotes(value)),
            "description" => p.description = strip_quotes(value),
            "enabled" => p.enabled = value.to_lowercase() != "false",
            "prerequisite" | "isprerequisite" | "alwaysapply" => p.prerequisite = value.to_lowercase() == "true",
            "scope" | "prerequisitescope" => p.scope = normalize_scope(&strip_quotes(value)),
            "triggers" => {
                let list = if value.starts_with('[') && value.ends_with(']') && value.len() >= 2 {
                    Some(&value[1..value.len() - 1])
                } else if value.is_empty() {
                    reading_list = true;
                    None
                } else {
                    Some(value)
                };
                for item in list.into_iter().flat_map(|l| l.split(',')) {
                    let clean = strip_quotes(item.trim());
                    if !clean.is_empty() {
                        p.triggers.push(clean);
                    }
                }
            }
            _ => {}
        }
    }
    if p.name.is_none() {
        p.name = Some(heading(&body).unwrap_or_else(|| fallback.to_string()));
    }
    p.body = body;
    p
}

struct Fields<'a> {
    name: &'a str,
    description: &'a str,
    triggers: &'a [String],
    enabled: bool,
    prerequisite: bool,
    scope: &'a str,
    body: &'a str,
}

fn serialize(f: &Fields) -> String {
    let body = match f.body.strip_prefix("---\n").and_then(|rest| rest.find("\n---").map(|end| &rest[end + 4..])) {
        Some(after) => after.strip_prefix('\n').unwrap_or(after),
        None => f.body,
    };
    let escape = |s: &str| s.replace('"', "\\\"");
    let triggers: Vec<String> = f.triggers.iter().map(|t| format!("\"{}\"", escape(t))).collect();
    let mut lines = vec![
        "---".to_string(),
        format!("name: \"{}\"", escape(f.name)),
        format!("description: \"{}\"", escape(f.description)),
        format!("triggers: [{}]", triggers.join(", ")),
        format!("enabled: {}", f.enabled),
    ];
    if f.prerequisite {
        lines.push("prerequisite: true".into());
        lines.push(format!("scope: {}", normalize_scope(f.scope)));
    }
    lines.push("---".into());
    lines.push(String::new());
    lines.push(body.trim_start().to_string());
    lines.push(String::new());
    lines.join("\n")
}

fn utf16_key(s: &str) -> Vec<u16> {
    s.encode_utf16().collect()
}

/// An approximation of `localeCompare` for file names: case-insensitive first, then exact.
fn locale_order(a: &str, b: &str) -> std::cmp::Ordering {
    a.to_lowercase().cmp(&b.to_lowercase()).then_with(|| a.cmp(b))
}

fn mtime_ms(meta: &std::fs::Metadata) -> f64 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0.0, |d| (d.as_secs_f64() * 1000.0 * 1000.0).floor() / 1000.0)
}

fn read_dir(dir: &Path, source: &'static str) -> Vec<Skill> {
    let Ok(entries) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut names: Vec<String> =
        entries.flatten().filter_map(|e| e.file_name().into_string().ok()).filter(|n| n.to_lowercase().ends_with(".md")).collect();
    names.sort_by_key(|n| utf16_key(n));
    let mut out = Vec::new();
    for filename in names {
        let full = dir.join(&filename);
        let Ok(meta) = std::fs::metadata(&full) else { continue };
        if !meta.is_file() {
            continue;
        }
        let Ok(raw) = std::fs::read_to_string(&full) else { continue };
        let fallback = filename.get(..filename.len() - 3).unwrap_or(&filename).to_string();
        let parsed = parse_front_matter(&raw, &fallback);
        out.push(Skill {
            id: skill_id(&filename),
            name: parsed.name.unwrap_or(fallback),
            description: parsed.description,
            triggers: parsed.triggers,
            content: raw,
            enabled: parsed.enabled,
            is_prerequisite: parsed.prerequisite,
            scope: parsed.prerequisite.then(|| parsed.scope.to_string()),
            source,
            updated_at: mtime_ms(&meta),
            filename,
        });
    }
    out
}

pub struct Library {
    dir: PathBuf,
    write: Mutex<()>,
}

fn opt_str<'a>(body: &'a Value, key: &str) -> Option<&'a str> {
    body.get(key).and_then(Value::as_str)
}

fn opt_bool(body: &Value, key: &str) -> Option<bool> {
    body.get(key).and_then(Value::as_bool)
}

fn opt_list(body: &Value, key: &str) -> Option<Vec<String>> {
    body.get(key).and_then(Value::as_array).map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_string)).collect())
}

/// A thrown `Error` in the TypeScript handlers: answered 500 with its message (open-questions.md).
fn thrown(message: &str) -> ApiError {
    ApiError::new(axum::http::StatusCode::INTERNAL_SERVER_ERROR, message, Some("INTERNAL_ERROR"))
}

impl Library {
    /// Opens `<data>/skills`, seeding the default skills once (`ensureDefaultSkills`).
    pub fn open(data_dir: &Path) -> Library {
        let library = Library { dir: data_dir.join("skills"), write: Mutex::new(()) };
        if let Err(error) = library.seed() {
            crate::logging::warn("SKILLS", "技能库初始化失败", json!({ "error": error.to_string() }));
        }
        library
    }

    fn seed(&self) -> std::io::Result<()> {
        std::fs::create_dir_all(&self.dir)?;
        let manifest = self.dir.join(".seeded-defaults.json");
        let existing: Vec<String> = std::fs::read_dir(&self.dir)?
            .flatten()
            .filter_map(|e| e.file_name().into_string().ok())
            .filter(|n| n.to_lowercase().ends_with(".md"))
            .collect();
        let manifest_exists = manifest.exists();
        let mut seeded: Vec<String> = if manifest_exists {
            match std::fs::read(&manifest).ok().and_then(|b| serde_json::from_slice::<Value>(&b).ok()) {
                Some(Value::Array(items)) => items.into_iter().filter_map(|v| v.as_str().map(str::to_string)).collect(),
                Some(_) => Vec::new(),
                None => existing.clone(),
            }
        } else {
            existing.clone()
        };
        let mut dedup: HashSet<String> = HashSet::new();
        seeded.retain(|s| dedup.insert(s.clone()));
        let mut dirty = !manifest_exists;
        for item in defaults::DEFAULT_SKILLS {
            let target = self.dir.join(item.filename);
            let on_disk = target.exists();
            let known = seeded.iter().any(|s| s == item.filename);
            if !on_disk && !known {
                let triggers: Vec<String> = item.triggers.iter().map(|s| s.to_string()).collect();
                std::fs::write(
                    &target,
                    serialize(&Fields {
                        name: item.name,
                        description: item.description,
                        triggers: &triggers,
                        enabled: true,
                        prerequisite: item.prerequisite,
                        scope: item.scope,
                        body: item.body,
                    }),
                )?;
                seeded.push(item.filename.to_string());
                dirty = true;
            } else if on_disk {
                if let Some(text) = defaults::upgrade(item, &target) {
                    let _ = std::fs::write(&target, text);
                }
                if !known {
                    seeded.push(item.filename.to_string());
                    dirty = true;
                }
            }
        }
        if dirty {
            let text = serde_json::to_string_pretty(&seeded).unwrap_or_else(|_| "[]".into());
            std::fs::write(&manifest, text)?;
        }
        Ok(())
    }

    /// `discover`: the global library merged with the project's own skills (same file name wins),
    /// prerequisite skills first, then by file name.
    pub fn list(&self, workspace: Option<&Path>) -> Vec<Skill> {
        let mut merged: BTreeMap<String, Skill> = BTreeMap::new();
        let mut order: Vec<String> = Vec::new();
        let mut put = |skill: Skill| {
            let key = skill.filename.to_lowercase();
            if !merged.contains_key(&key) {
                order.push(key.clone());
            }
            merged.insert(key, skill);
        };
        for skill in read_dir(&self.dir, "global") {
            put(skill);
        }
        if let Some(ws) = workspace {
            let ws_dir = ws.join(".agenthub").join("skills");
            if ws_dir != self.dir && ws_dir.exists() {
                for skill in read_dir(&ws_dir, "workspace") {
                    put(skill);
                }
            }
        }
        let mut items: Vec<Skill> = order.into_iter().filter_map(|k| merged.remove(&k)).collect();
        items.sort_by(|a, b| b.is_prerequisite.cmp(&a.is_prerequisite).then_with(|| locale_order(&a.filename, &b.filename)));
        items
    }

    pub fn list_json(&self) -> Value {
        Value::Array(self.list(None).iter().map(Skill::to_json).collect())
    }

    pub fn by_id(&self, id: &str) -> Option<Skill> {
        self.list(None).into_iter().find(|s| s.id == id)
    }

    /// `POST /api/skills` (`upsertSkill`); the caller has checked the name and content.
    pub fn upsert(&self, body: &Value, now_ms: i64) -> ApiResult<Skill> {
        let _guard = self.write.lock().unwrap_or_else(|p| p.into_inner());
        std::fs::create_dir_all(&self.dir)?;
        let name = opt_str(body, "name").unwrap_or("");
        let content = opt_str(body, "content").unwrap_or("");
        let existing = opt_str(body, "id").filter(|id| !id.is_empty()).and_then(|id| self.by_id(id));
        let filename = match &existing {
            Some(s) => s.filename.clone(),
            None => {
                let raw = opt_str(body, "filename").filter(|f| !f.is_empty()).unwrap_or(name);
                sanitize_filename(raw, now_ms)
            }
        };
        if existing.is_none() && self.dir.join(&filename).exists() {
            return Err(thrown("同名技能已存在，请编辑原有技能"));
        }
        let parsed = parse_front_matter(content, name);
        let merged_name = match name.trim() {
            "" => parsed.name.clone().unwrap_or_else(|| filename.trim_end_matches(".md").to_string()),
            n => n.to_string(),
        };
        let description = opt_str(body, "description").map(str::to_string).unwrap_or_else(|| parsed.description.clone());
        let triggers = opt_list(body, "triggers").unwrap_or_else(|| {
            if parsed.triggers.is_empty() {
                existing.as_ref().map(|s| s.triggers.clone()).unwrap_or_default()
            } else {
                parsed.triggers.clone()
            }
        });
        let enabled = opt_bool(body, "enabled").unwrap_or_else(|| existing.as_ref().is_none_or(|s| s.enabled));
        let prerequisite =
            opt_bool(body, "isPrerequisite").unwrap_or_else(|| parsed.prerequisite || existing.as_ref().is_some_and(|s| s.is_prerequisite));
        let scope = opt_str(body, "prerequisiteScope").map(str::to_string).unwrap_or_else(|| {
            if parsed.scope != "both" {
                parsed.scope.to_string()
            } else {
                existing.as_ref().and_then(|s| s.scope.clone()).unwrap_or_else(|| "both".into())
            }
        });
        let text_body = if parsed.body.is_empty() { content } else { &parsed.body };
        let text = serialize(&Fields {
            name: &merged_name,
            description: &description,
            triggers: &triggers,
            enabled,
            prerequisite,
            scope: &scope,
            body: text_body,
        });
        std::fs::write(self.dir.join(&filename), text)?;
        self.by_id(&skill_id(&filename)).ok_or_else(|| thrown("Failed to load saved skill"))
    }

    /// `POST /api/skills/import` (`importSkill`); the caller has checked the file name and content.
    pub fn import(&self, body: &Value, now_ms: i64) -> ApiResult<Skill> {
        let _guard = self.write.lock().unwrap_or_else(|p| p.into_inner());
        std::fs::create_dir_all(&self.dir)?;
        let content = opt_str(body, "content").unwrap_or("");
        let filename = sanitize_filename(opt_str(body, "filename").unwrap_or(""), now_ms);
        let fallback = filename.get(..filename.len() - 3).unwrap_or(&filename).to_string();
        if self.dir.join(&filename).exists() {
            return Err(thrown("同名技能已存在，请更换文件名或编辑原有技能"));
        }
        let parsed = parse_front_matter(content, &fallback);
        let name = parsed.name.clone().filter(|n| !n.is_empty()).unwrap_or_else(|| fallback.clone());
        let description = if parsed.description.is_empty() { format!("导入技能 ({filename})") } else { parsed.description.clone() };
        let scope = opt_str(body, "prerequisiteScope").unwrap_or(parsed.scope).to_string();
        let text_body = if parsed.body.is_empty() { content } else { &parsed.body };
        let text = serialize(&Fields {
            name: &name,
            description: &description,
            triggers: &parsed.triggers,
            enabled: opt_bool(body, "enabled").unwrap_or(parsed.enabled),
            prerequisite: opt_bool(body, "isPrerequisite").unwrap_or(parsed.prerequisite),
            scope: &scope,
            body: text_body,
        });
        std::fs::write(self.dir.join(&filename), text)?;
        self.by_id(&skill_id(&filename)).ok_or_else(|| thrown("Failed to load imported skill"))
    }

    /// `deleteSkill`: only files of the global library are removed.
    pub fn delete(&self, id: &str) -> bool {
        let _guard = self.write.lock().unwrap_or_else(|p| p.into_inner());
        let Some(target) = self.by_id(id) else { return false };
        let path = self.dir.join(&target.filename);
        path.exists() && std::fs::remove_file(&path).is_ok()
    }

    /// `matchAndLoadSkill` without an explicit name: the enabled domain skill whose name, triggers
    /// and description words best match the task, if it scores at least 2.
    #[allow(dead_code)] // The planning prompt uses it (stage 4 leftover, later in this stage).
    pub fn best_match(skills: &[Skill], task: &str) -> Option<Skill> {
        let query = task.to_lowercase();
        let mut best: Option<&Skill> = None;
        let mut best_score = 0;
        for skill in skills.iter().filter(|s| s.enabled && !s.is_prerequisite) {
            let mut score = 0;
            if query.contains(&skill.name.to_lowercase()) {
                score += 5;
            }
            for trigger in &skill.triggers {
                if !trigger.is_empty() && query.contains(&trigger.to_lowercase()) {
                    score += 3;
                }
            }
            let description = skill.description.to_lowercase();
            for token in description.split(|c: char| c.is_whitespace() || matches!(c, ',' | '，' | '。' | '、')) {
                if token.encode_utf16().count() >= 2 && query.contains(token) {
                    score += 1;
                }
            }
            if score > best_score {
                best_score = score;
                best = Some(skill);
            }
        }
        best.filter(|_| best_score >= 2).cloned()
    }
}

#[cfg(test)]
mod tests;
