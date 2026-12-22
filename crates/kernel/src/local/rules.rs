//! What the user chose for one local folder project: rules of their own, left-out files they ticked
//! to bring in one by one (ruling D7), default rules they switched off, and the per-file limit.
//! Stored in `local_projects.ignore_user` (the rules) and `local_projects.limits` (the rest).

use ignore::gitignore::GitignoreBuilder;
use serde_json::{Map, Value, json};

use super::registry::LocalProject;
use super::scan::{DEFAULT_RULES, LOCKED_RULES, SINGLE_FILE_CEILING, SINGLE_FILE_DEFAULT};

const MAX_RULES: usize = 500;
const MAX_INCLUDE: usize = 2_000;
const MAX_TEXT: usize = 1_024;

#[derive(Debug, Clone, PartialEq)]
pub struct Rules {
    pub ignore: Vec<String>,
    /// Paths relative to the folder, with `/`; a folder ends in `/`.
    pub include: Vec<String>,
    pub disabled: Vec<String>,
    pub single_file_bytes: u64,
}

impl Default for Rules {
    fn default() -> Self {
        Rules { ignore: Vec::new(), include: Vec::new(), disabled: Vec::new(), single_file_bytes: SINGLE_FILE_DEFAULT }
    }
}

fn strings(value: Option<&Value>) -> Vec<String> {
    value.and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect()).unwrap_or_default()
}

/// The strings of a request field, trimmed of nothing; `Err` when it is not a list of short strings.
fn list(value: &Value, what: &str, max: usize) -> Result<Vec<String>, String> {
    let bad = || format!("{what}必须是文字列表");
    let items = value.as_array().ok_or_else(bad)?;
    if items.len() > max {
        return Err(format!("{what}最多 {max} 条"));
    }
    let mut out: Vec<String> = Vec::new();
    for item in items {
        let text = item.as_str().ok_or_else(bad)?;
        if text.trim().is_empty() || text.chars().count() > MAX_TEXT || text.chars().any(char::is_control) {
            return Err(format!("{what}里有一条是空的、太长或含有控制字符"));
        }
        if !out.iter().any(|o| o == text) {
            out.push(text.to_string());
        }
    }
    Ok(out)
}

/// A left-out path as the report lists it: relative, with `/`, no empty, `.` or `..` part.
fn plain_relative(path: &str) -> bool {
    path.strip_suffix('/').unwrap_or(path).split('/').all(|part| !part.is_empty() && part != "." && part != "..")
}

/// The rule that brings back exactly `path`: anchored at the folder, every special character escaped.
pub fn include_rule(path: &str) -> String {
    let mut out = String::from("!/");
    for c in path.chars() {
        if matches!(c, '\\' | '*' | '?' | '[' | ']' | '{' | '}' | ' ') {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

impl Rules {
    pub fn of(project: &LocalProject) -> Rules {
        let limits = &project.limits;
        Rules {
            ignore: project.ignore_user.clone(),
            include: strings(limits.get("include")),
            disabled: strings(limits.get("disabledRules")),
            single_file_bytes: limits
                .get("singleFileBytes")
                .and_then(Value::as_u64)
                .filter(|n| (1..=SINGLE_FILE_CEILING).contains(n))
                .unwrap_or(SINGLE_FILE_DEFAULT),
        }
    }

    /// Replaces the fields present in `request` (`ignore`, `include`, `disabledRules`,
    /// `singleFileBytes`); each list is replaced as a whole. The error is for the user.
    pub fn change(&mut self, request: &Map<String, Value>) -> Result<(), String> {
        if let Some(value) = request.get("ignore") {
            let ignore = list(value, "忽略规则", MAX_RULES)?;
            for rule in &ignore {
                // Sensitive files come in one by one, by a tick, never by a pattern (D7).
                if rule.trim_start().starts_with('!') {
                    return Err(format!("忽略规则不能以 ! 开头，要纳入某个文件请逐个勾选: {rule}"));
                }
                if GitignoreBuilder::new("").add_line(None, rule).is_err() {
                    return Err(format!("忽略规则写法不对: {rule}"));
                }
            }
            self.ignore = ignore;
        }
        if let Some(value) = request.get("include") {
            let include = list(value, "要纳入的文件", MAX_INCLUDE)?;
            if let Some(bad) = include.iter().find(|p| !plain_relative(p)) {
                return Err(format!("要纳入的文件必须是项目文件夹里的路径: {bad}"));
            }
            self.include = include;
        }
        if let Some(value) = request.get("disabledRules") {
            let disabled = list(value, "要关闭的默认规则", MAX_RULES)?;
            for rule in &disabled {
                if LOCKED_RULES.contains(&rule.as_str()) {
                    return Err(format!("这一条默认忽略规则不能关闭: {rule}"));
                }
                if !DEFAULT_RULES.contains(&rule.as_str()) {
                    return Err(format!("默认忽略清单里没有这一条: {rule}"));
                }
            }
            self.disabled = disabled;
        }
        if let Some(value) = request.get("singleFileBytes") {
            self.single_file_bytes = match value {
                Value::Null => SINGLE_FILE_DEFAULT,
                value => value
                    .as_u64()
                    .filter(|n| (1..=SINGLE_FILE_CEILING).contains(n))
                    .ok_or("单个文件上限必须是 1 字节到 200 MB 之间的整数")?,
            };
        }
        Ok(())
    }

    /// The scanner's user rules: the user's own, then one line per ticked file (the last match wins).
    pub fn scan_rules(&self) -> Vec<String> {
        self.ignore.iter().cloned().chain(self.include.iter().map(|p| include_rule(p))).collect()
    }

    /// `local_projects.limits` with these rules; a rule at its default is left out, other keys of
    /// `old` stay.
    pub fn limits(&self, old: &Value) -> Value {
        let mut limits = old.as_object().cloned().unwrap_or_default();
        let mut keep = |key: &str, value: Value, default: bool| {
            if default {
                limits.remove(key);
            } else {
                limits.insert(key.into(), value);
            }
        };
        keep("include", json!(self.include), self.include.is_empty());
        keep("disabledRules", json!(self.disabled), self.disabled.is_empty());
        keep("singleFileBytes", json!(self.single_file_bytes), self.single_file_bytes == SINGLE_FILE_DEFAULT);
        Value::Object(limits)
    }
}
