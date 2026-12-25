//! Structured kernel log: one JSON object per line in `<data>/logs/kernel.log`, owner-only,
//! rotated by size. Every line passes through [`redact`] before it is written, so the session
//! token, `Bearer` values, sealed secrets and API-key-like values never reach the file.

use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use serde_json::{Map, Value, json};

use crate::fsutil;

/// Size at which `kernel.log` is rotated.
pub const MAX_FILE_BYTES: u64 = 5 * 1024 * 1024;
/// Files kept in total: `kernel.log` plus `kernel.1.log` … `kernel.4.log`.
pub const KEPT_FILES: usize = 5;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    Info,
    Warn,
    Error,
}

impl Level {
    pub fn as_str(self) -> &'static str {
        match self {
            Level::Info => "INFO",
            Level::Warn => "WARN",
            Level::Error => "ERROR",
        }
    }
}

struct Sink {
    dir: PathBuf,
    file: Option<File>,
    size: u64,
}

struct Logger {
    sink: Mutex<Option<Sink>>,
    secrets: Mutex<Vec<String>>,
    min_level: Level,
}

static LOGGER: OnceLock<Logger> = OnceLock::new();

#[cfg(test)]
thread_local! {
    static WRITTEN: std::cell::RefCell<Vec<String>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// The lines this thread has logged since the last call.
#[cfg(test)]
pub fn taken_for_test() -> Vec<Value> {
    WRITTEN.take().iter().map(|line| serde_json::from_str(line).unwrap()).collect()
}

fn logger() -> &'static Logger {
    LOGGER.get_or_init(|| Logger { sink: Mutex::new(None), secrets: Mutex::new(Vec::new()), min_level: Level::Info })
}

/// Point the log at `<data>/logs`. Creates the folder owner-only; failures are reported on
/// stderr only, because a kernel must keep working without a log file.
pub fn init(data_dir: &Path) {
    let dir = data_dir.join("logs");
    if let Err(error) = fsutil::ensure_private_dir(&dir) {
        eprintln!("[AgentFlagship Kernel] 无法创建日志目录: {error}");
        return;
    }
    fsutil::tighten_files_in(&dir, &mut |message| eprintln!("[AgentFlagship Kernel] {message}"));
    let mut guard = lock(&logger().sink);
    *guard = Some(Sink { dir, file: None, size: 0 });
}

/// Register a value that must never appear in a log line (the session token).
pub fn add_secret(secret: &str) {
    if secret.len() >= 8 {
        lock(&logger().secrets).push(secret.to_string());
    }
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    // A panic while holding the lock must not stop later lines (the fatal path logs too).
    mutex.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

pub fn info(component: &str, message: &str, fields: Value) {
    write(Level::Info, component, message, fields);
}
pub fn warn(component: &str, message: &str, fields: Value) {
    write(Level::Warn, component, message, fields);
}
pub fn error(component: &str, message: &str, fields: Value) {
    write(Level::Error, component, message, fields);
}

/// Format and write one line. Never panics and never returns an error to the caller.
pub fn write(level: Level, component: &str, message: &str, fields: Value) {
    let log = logger();
    if level < log.min_level {
        return;
    }
    let line = format_line(level, component, message, fields);
    let secrets = lock(&log.secrets).clone();
    let line = redact(&line, &secrets);
    #[cfg(test)]
    WRITTEN.with_borrow_mut(|lines| lines.push(line.clone()));
    let mut guard = lock(&log.sink);
    if let Some(sink) = guard.as_mut() {
        let _ = append(sink, &line);
    }
}

/// The line as written (before redaction): `{"time","level","pid","component","message","fields"?}`.
pub fn format_line(level: Level, component: &str, message: &str, fields: Value) -> String {
    let mut object = Map::new();
    object.insert("time".into(), json!(rfc3339_now()));
    object.insert("level".into(), json!(level.as_str()));
    object.insert("pid".into(), json!(std::process::id()));
    object.insert("component".into(), json!(component));
    object.insert("message".into(), json!(message));
    let empty = matches!(&fields, Value::Null) || matches!(&fields, Value::Object(map) if map.is_empty());
    if !empty {
        object.insert("fields".into(), fields);
    }
    let mut text = Value::Object(object).to_string();
    text.push('\n');
    text
}

fn append(sink: &mut Sink, line: &str) -> std::io::Result<()> {
    let live = sink.dir.join("kernel.log");
    if sink.file.is_none() {
        let file = open_private_append(&live)?;
        sink.size = file.metadata().map(|m| m.len()).unwrap_or(0);
        sink.file = Some(file);
    }
    if sink.size >= MAX_FILE_BYTES {
        sink.file = None;
        rotate(&sink.dir);
        let file = open_private_append(&live)?;
        sink.size = 0;
        sink.file = Some(file);
    }
    if let Some(file) = sink.file.as_mut() {
        file.write_all(line.as_bytes())?;
        sink.size += line.len() as u64;
    }
    Ok(())
}

fn open_private_append(path: &Path) -> std::io::Result<File> {
    let mut options = OpenOptions::new();
    options.create(true).append(true);
    fsutil::owner_only_create(&mut options);
    let file = options.open(path)?;
    fsutil::make_file_private(path, &mut |_| {});
    Ok(file)
}

/// `kernel.log` → `kernel.1.log` → … → `kernel.4.log`; the oldest is dropped.
pub fn rotate(dir: &Path) {
    let name = |index: usize| {
        if index == 0 { dir.join("kernel.log") } else { dir.join(format!("kernel.{index}.log")) }
    };
    let _ = fs::remove_file(name(KEPT_FILES - 1));
    for index in (0..KEPT_FILES - 1).rev() {
        let from = name(index);
        if from.exists() {
            let _ = fs::rename(&from, name(index + 1));
        }
    }
}

const MASK: &str = "[已隐藏]";

/// Remove secrets from a text: registered values (the session token), the value after
/// `Bearer `, sealed values (`afsec:vN:…`), `auth.<value>` sub-protocol entries and values that
/// look like API keys (`sk-…`, `sk-ant-…`, `AIza…`, `xai-…`, `ghp_…`).
pub fn redact(text: &str, secrets: &[String]) -> String {
    let mut out = text.to_string();
    for secret in secrets {
        if secret.len() >= 8 && out.contains(secret.as_str()) {
            out = out.replace(secret.as_str(), MASK);
        }
    }
    out = mask_after(&out, "Bearer ", true, 1);
    out = mask_after(&out, "bearer ", true, 1);
    out = mask_after(&out, "afsec:", false, 1);
    out = mask_after(&out, "auth.", false, 8);
    for prefix in ["sk-", "AIza", "xai-", "ghp_", "github_pat_"] {
        out = mask_after(&out, prefix, false, 12);
    }
    out
}

fn is_token_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '~' | '+' | '/' | '=' | ':')
}

/// Replace the run of token characters that follows each `prefix` (at a word start), when the run
/// is at least `min_len` long. With `keep_prefix` the prefix itself stays visible.
fn mask_after(text: &str, prefix: &str, keep_prefix: bool, min_len: usize) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(index) = rest.find(prefix) {
        let before = &rest[..index];
        let at_word_start = before.chars().next_back().is_none_or(|c| !c.is_ascii_alphanumeric());
        let after = &rest[index + prefix.len()..];
        let run: usize = after.chars().take_while(|c| is_token_char(*c)).map(char::len_utf8).sum();
        out.push_str(before);
        if at_word_start && after[..run].chars().count() >= min_len {
            if keep_prefix {
                out.push_str(prefix);
            }
            out.push_str(MASK);
            rest = &after[run..];
        } else {
            out.push_str(prefix);
            rest = after;
        }
    }
    out.push_str(rest);
    out
}

/// Current UTC time as `YYYY-MM-DDTHH:MM:SS.mmmZ`.
pub fn rfc3339_now() -> String {
    rfc3339(crate::util::now_ms())
}

pub fn rfc3339(ms: i64) -> String {
    let secs = ms.div_euclid(1000);
    let millis = ms.rem_euclid(1000);
    let days = secs.div_euclid(86_400);
    let day_secs = secs.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    format!("{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{millis:03}Z", day_secs / 3600, (day_secs % 3600) / 60, day_secs % 60)
}

/// Days since 1970-01-01 to a proleptic Gregorian date (Howard Hinnant's algorithm).
fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn masks_registered_secrets_and_bearer_values() {
        let token = "AbCdEfGhIjKlMnOpQrStUvWxYz0123456789_-abcde".to_string();
        let text = format!("token {token} header Authorization: Bearer {token} and bearer other-value.123");
        let out = redact(&text, std::slice::from_ref(&token));
        assert!(!out.contains(&token));
        assert!(!out.contains("other-value.123"));
        assert!(out.contains("Bearer [已隐藏]"));
    }

    #[test]
    fn masks_sealed_values_sub_protocol_and_api_keys() {
        let text =
            "k=afsec:v1:AAAA_bbbb-cccc p=agentflagship.v1, auth.ZZZZZZZZZZZZ key sk-ant-api03-abcdefghijklmnop gem AIzaSyA1234567890abcdef";
        let out = redact(text, &[]);
        for leaked in ["AAAA_bbbb", "ZZZZZZZZZZZZ", "api03-abcdefghijklmnop", "SyA1234567890abcdef"] {
            assert!(!out.contains(leaked), "{leaked} in {out}");
        }
        assert!(out.contains("agentflagship.v1"), "public protocol stays: {out}");
    }

    #[test]
    fn leaves_ordinary_text_alone() {
        let text = "session sess_1234abcd task-list risk-free sk-short";
        assert_eq!(redact(text, &[]), text);
    }

    #[test]
    fn lines_are_json_objects_with_fields() {
        let line = format_line(Level::Warn, "DB", "迁移失败", json!({"version": 3}));
        let parsed: Value = serde_json::from_str(line.trim_end()).unwrap();
        assert_eq!(parsed["level"], "WARN");
        assert_eq!(parsed["component"], "DB");
        assert_eq!(parsed["fields"]["version"], 3);
        assert!(parsed["time"].as_str().unwrap().ends_with('Z'));
    }

    #[test]
    fn rfc3339_formats_known_instants() {
        assert_eq!(rfc3339(0), "1970-01-01T00:00:00.000Z");
        assert_eq!(rfc3339(951_782_400_123), "2000-02-29T00:00:00.123Z");
        assert_eq!(rfc3339(1_798_761_599_999), "2026-12-31T23:59:59.999Z");
    }

    #[test]
    fn rotation_keeps_five_files() {
        let dir = crate::util::test_dir("log-rotate");
        for round in 0..7 {
            fs::write(dir.join("kernel.log"), format!("round {round}")).unwrap();
            rotate(&dir);
        }
        let mut names: Vec<String> = fs::read_dir(&dir).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
        names.sort();
        assert_eq!(names, ["kernel.1.log", "kernel.2.log", "kernel.3.log", "kernel.4.log"]);
        assert_eq!(fs::read_to_string(dir.join("kernel.1.log")).unwrap(), "round 6");
        fs::remove_dir_all(&dir).unwrap();
    }
}
