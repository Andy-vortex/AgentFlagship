//! The forced read-back of a worker's delivery (`readback` of readback.ts) and the comparison of
//! the staged commit with what was read (`readbackBlobs` of run-integration.ts).
//!
//! `readback` runs from `receipt.rs` after the delivery check: every target file must be written
//! by the attempt (or kept from an earlier passed attempt), and every file the attempt wrote must
//! be a readable regular file of the work tree whose content passes [`invalid`]. The Git blob id
//! of each file read is kept per thread until `worker.rs` stages the attempt; `git_run.rs` then
//! has `verify_staged` compare the staged commit with them, so a file changed between the
//! read-back and the commit never reaches the candidate.

use std::collections::{BTreeMap, HashMap};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};
use std::time::Duration;

use regex::Regex;
use serde_json::Value;
use sha1::Digest;

use super::git_run::GitError;
use super::js_syntax;
use super::managed::Run;
use super::receipt::ReceiptInput;
use super::text::{js_trim, re};
use crate::worktree::{Answers, Context};

/// Git blob id of each file a task delivered, or `deleted` (`Map<string,string>` of readback.ts).
pub type Blobs = BTreeMap<String, String>;

const FILE_LIMIT: u64 = 16 * 1024 * 1024;
const TOTAL_LIMIT: u64 = 64 * 1024 * 1024;
const GIT_TIME_LIMIT: Duration = Duration::from_secs(30);
/// Threads whose blobs are kept at most; a thread that never stages its attempt (its receipt did
/// not pass) leaves its entry behind until it is pushed out.
const KEPT_THREADS: usize = 1024;

/// Files earlier attempts of the task delivered and the candidate holds (attempts with a commit
/// and a `PASSED` receipt).
pub fn prior_files(run: &Run, task_id: &str) -> Vec<String> {
    prior_in(&run.attempts(), task_id)
}

fn prior_in(attempts: &[Value], task_id: &str) -> Vec<String> {
    attempts
        .iter()
        .filter(|a| {
            a[super::delivery::ASIDE] != true
                && a["taskId"] == task_id
                && a["after"].as_str().is_some_and(|s| !s.is_empty())
                && a["receipt"] == "PASSED"
        })
        .flat_map(|a| a["files"].as_array().cloned().unwrap_or_default())
        .filter_map(|f| f.as_str().map(str::to_string))
        .collect()
}

#[derive(Default)]
struct Kept {
    next: u64,
    threads: HashMap<String, (u64, Blobs)>,
}

static KEPT: LazyLock<Mutex<Kept>> = LazyLock::new(Mutex::default);

fn keep(thread_id: &str, blobs: Option<Blobs>) {
    let mut kept = KEPT.lock().unwrap_or_else(|p| p.into_inner());
    let Some(blobs) = blobs else {
        kept.threads.remove(thread_id);
        return;
    };
    kept.next += 1;
    let turn = kept.next;
    kept.threads.insert(thread_id.to_string(), (turn, blobs));
    if kept.threads.len() > KEPT_THREADS
        && let Some(oldest) = kept.threads.iter().min_by_key(|(_, (t, _))| *t).map(|(k, _)| k.clone())
    {
        kept.threads.remove(&oldest);
    }
}

/// Reads back what the attempt wrote; an error message makes the delivery check fail. On success
/// the blobs are kept for `take_blobs`. As in ops-receipts.ts, a task that only reads (`verify`,
/// or an empty write scope), a thread with no assigned task and a work tree without a base commit
/// are not read back. Whoever delivers, nothing out of another work tree inside of its own is accepted.
pub async fn readback(input: &ReceiptInput<'_>, ctx: &Context, files: &[Value]) -> Result<(), String> {
    let thread_id = input.thread["id"].as_str().unwrap_or_default().to_string();
    if ctx.is_git_worktree
        && let Err(inner) = super::nested::none_in(&ctx.execution_path, files.iter().filter_map(|f| f["path"].as_str()))
    {
        keep(&thread_id, None);
        return Err(inner);
    }
    let task = input.task;
    let read_only = task["role"] == "verify" || task["writeScope"].as_array().is_some_and(Vec::is_empty);
    let base = ctx.base_commit.clone().filter(|b| !b.is_empty());
    let (Some(base), true, false) = (base, task.is_object(), read_only) else {
        keep(&thread_id, None);
        return Ok(());
    };
    let delivered: Vec<(String, bool)> =
        files.iter().filter_map(|f| f["path"].as_str().map(|p| (p.to_string(), f["status"] == "deleted"))).collect();
    let (root, task, prior) = (ctx.execution_path.clone(), task.clone(), input.prior.to_vec());
    let read = tokio::task::spawn_blocking(move || read_back_with_bytes(&root, &task, &delivered, &base, &prior))
        .await
        .unwrap_or_else(|_| Err("工作树回读中断".to_string()));
    let (mut blobs, raw_files) = match read {
        Ok(found) => found,
        Err(error) => {
            keep(&thread_id, None);
            return Err(error);
        }
    };
    if ctx.is_git_worktree && !raw_files.is_empty() {
        let answers = Answers::within(GIT_TIME_LIMIT);
        for (name, data) in raw_files {
            match answers.hash_object(&ctx.execution_path, &name, &data).await {
                Ok(normalized) => {
                    if let Some(raw) = blobs.get_mut(&name)
                        && *raw != normalized
                    {
                        *raw = format!("{raw}|{normalized}");
                    }
                }
                Err(silent) => {
                    keep(&thread_id, None);
                    return Err(format!("{name} 无法计算规范化校验值：{silent}"));
                }
            }
        }
    }
    keep(&thread_id, Some(blobs));
    Ok(())
}

/// The blobs the last successful read-back of a thread kept, taken for staging.
pub fn take_blobs(thread_id: &str) -> Option<Blobs> {
    KEPT.lock().unwrap_or_else(|p| p.into_inner()).threads.remove(thread_id).map(|(_, blobs)| blobs)
}

fn strings(value: &Value) -> Option<Vec<String>> {
    value.as_array().map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect())
}

fn within(file: &str, dir: &str) -> bool {
    file == dir || file.strip_prefix(dir).is_some_and(|rest| rest.starts_with('/'))
}

type ReadFiles = Vec<(String, Vec<u8>)>;

/// `readback(root, task, files, base, priorFiles)`: `files` are the attempt's changed paths, each
/// with whether it was deleted.
#[cfg(test)]
pub fn read_back(root: &Path, task: &Value, files: &[(String, bool)], base: &str, prior: &[String]) -> Result<Blobs, String> {
    read_back_with_bytes(root, task, files, base, prior).map(|(blobs, _)| blobs)
}

fn read_back_with_bytes(
    root: &Path,
    task: &Value,
    files: &[(String, bool)],
    base: &str,
    prior: &[String],
) -> Result<(Blobs, ReadFiles), String> {
    let mut blobs = Blobs::new();
    let mut raw_files = Vec::new();
    let scope = strings(&task["writeScope"]);
    let role = task["role"].as_str().unwrap_or_default();
    if role == "verify" || role == "design" || scope.as_ref().is_some_and(Vec::is_empty) {
        return Ok((blobs, raw_files));
    }
    let targets: Vec<String> = strings(&task["targetFiles"])
        .unwrap_or_default()
        .into_iter()
        .filter(|name| scope.as_ref().is_none_or(|s| s.iter().any(|dir| within(name, dir))))
        .collect();
    let writes: Vec<&str> = files.iter().filter(|(_, deleted)| !deleted).map(|(p, _)| p.as_str()).collect();
    let mut inherited: Vec<String> = Vec::new();
    for (path, deleted) in files {
        if *deleted {
            blobs.insert(path.clone(), "deleted".into());
        }
    }
    for target in &targets {
        if writes.iter().any(|f| within(f, target)) {
            continue;
        }
        let retained: Vec<&String> = prior.iter().filter(|name| within(name, target) && !files.iter().any(|(p, _)| p == *name)).collect();
        if retained.is_empty() {
            return Err(format!("{target} 未落盘或与本次基线相同，请补齐指定文件"));
        }
        for name in retained {
            if !inherited.contains(name) {
                inherited.push(name.clone());
            }
        }
    }
    if files.is_empty() && scope.as_ref().is_some_and(|s| !s.is_empty()) && (role == "implement" || role == "docs") {
        return Err("未检测到本次写入，请在授权范围内写入实际文件变更".into());
    }
    // What is inherited lies within a target, and so within the scope.
    let outside: Vec<&str> =
        writes.iter().copied().filter(|name| scope.as_ref().is_some_and(|s| !s.iter().any(|dir| within(name, dir)))).collect();
    if !outside.is_empty() {
        return Err(out_of_scope(&outside));
    }
    let dir = super::git_run::realpath(root).map_err(|_| "执行工作树无法回读".to_string())?;
    let mut total = 0u64;
    for name in writes.iter().map(|w| w.to_string()).chain(inherited.iter().cloned()) {
        if name.split('/').any(|p| p.is_empty() || p == "." || p == ".." || p == ".git") || name.chars().any(|c| c == '\\' || c < '\u{20}')
        {
            return Err("文件名不可核对".into());
        }
        let path = name.split('/').fold(dir.clone(), |p, part| p.join(part));
        let data = read_file(&path, &name, &mut total)?;
        if let Some(issue) = invalid(&name, &data) {
            return Err(format!("{name}{}{issue}", if issue.starts_with(':') { "" } else { " " }));
        }
        if !inherited.contains(&name) {
            blobs.insert(name.clone(), blob_id(base, &data));
            raw_files.push((name, data));
        }
    }
    Ok((blobs, raw_files))
}

/// Names the files outside of the write scope: the member reads this before the next attempt, which is
/// paid for, and can only do better when it knows which files are meant. They may be files a tool made.
fn out_of_scope(names: &[&str]) -> String {
    const SHOWN: usize = 5;
    const NAME_CHARS: usize = 160;
    let shown: Vec<String> = names
        .iter()
        .take(SHOWN)
        .map(|name| {
            // On one line, whatever is in it.
            let plain: String = name.chars().map(|c| if c.is_control() { '\u{fffd}' } else { c }).collect();
            let from = plain.chars().count().saturating_sub(NAME_CHARS);
            // The end of a long path tells more than its beginning.
            if from == 0 { format!("「{plain}」") } else { format!("「…{}」", plain.chars().skip(from).collect::<String>()) }
        })
        .collect();
    let count = if names.len() > SHOWN { format!("等 {} 个", names.len()) } else { String::new() };
    format!(
        "{}{count}文件超出本次授权写入范围。请只写授权范围内的文件；范围外新生成的文件（包括工具自动生成的）请在结束前删掉，改动过的原有文件请恢复原样",
        shown.join("、")
    )
}

/// Reads one delivered file: a regular file at its own real path (no link on the way), within the
/// size limits, unchanged while it was read.
fn read_file(path: &PathBuf, name: &str, total: &mut u64) -> Result<Vec<u8>, String> {
    let unreadable = || format!("{name} 无法回读，请确认文件在本次工作树内且可读取");
    let real = super::git_run::realpath(path).map_err(|_| unreadable())?;
    if &real != path {
        return Err(format!("{name} 不是工作树内的普通文件"));
    }
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use nix::fcntl::OFlag;
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags((OFlag::O_NOFOLLOW | OFlag::O_NONBLOCK).bits());
    }
    // Windows has no O_NOFOLLOW; the real path equals the asked one, so no link was followed.
    let mut file = options.open(path).map_err(|_| unreadable())?;
    let meta = file.metadata().map_err(|_| unreadable())?;
    let size = meta.len();
    if !meta.is_file() || size > FILE_LIMIT || {
        *total += size;
        *total > TOTAL_LIMIT
    } {
        return Err(format!("{name} 不是可回读的常规交付或超出回读上限"));
    }
    let mut data = Vec::with_capacity(size as usize + 1);
    (&mut file).take(size + 1).read_to_end(&mut data).map_err(|_| unreadable())?;
    if data.len() as u64 != size {
        return Err(format!("{name} 回读期间内容已变化"));
    }
    Ok(data)
}

/// The Git object id of a blob: SHA-256 when the base commit id has 64 digits, SHA-1 otherwise.
fn blob_id(base: &str, data: &[u8]) -> String {
    let header = format!("blob {}\0", data.len());
    let hex = |bytes: &[u8]| bytes.iter().map(|b| format!("{b:02x}")).collect::<String>();
    if base.len() == 64 {
        let mut h = sha2::Sha256::new();
        h.update(header.as_bytes());
        h.update(data);
        hex(&h.finalize())
    } else {
        let mut h = sha1::Sha1::new();
        h.update(header.as_bytes());
        h.update(data);
        hex(&h.finalize())
    }
}

static CONFIG_JSON: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)(?:^|/)(?:tsconfig[^/]*|jsconfig)\.json$"));
static TEXT_FILE: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)\.(?:txt|md|css|html|py|sh|xml|ya?ml|csv|sql|rs|go|java|c|cpp|vue)$"));

/// `invalid(name, bytes)`: why a delivered file cannot be accepted, if it cannot. Code, JSON and
/// text files must be UTF-8, not blank and without NUL; JSON must parse (`tsconfig*.json` and
/// `jsconfig.json` may hold comments and are not parsed), JavaScript and TypeScript must have no
/// syntax error. Nothing is run.
pub fn invalid(name: &str, bytes: &[u8]) -> Option<String> {
    if bytes.is_empty() {
        return Some("文件为空".into());
    }
    let code = js_syntax::is_code(name);
    let json = name.to_ascii_lowercase().ends_with(".json") && !CONFIG_JSON.is_match(name);
    if !code && !json && !TEXT_FILE.is_match(name) {
        return None;
    }
    let Ok(text) = std::str::from_utf8(bytes) else { return Some("不是有效的 UTF-8 文本".into()) };
    // TextDecoder drops a leading byte order mark.
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    if js_trim(text).is_empty() || text.contains('\0') {
        return Some("内容为空白或含空字符".into());
    }
    if json && let Some(at) = json_error(text) {
        return Some(match at {
            Some(offset) => {
                let (line, column) = json_line_column(text, offset);
                format!(":{line}:{column} JSON 语法错误")
            }
            None => "JSON 语法错误".into(),
        });
    }
    if code {
        return js_syntax::check(name, text);
    }
    None
}

/// Whether `JSON.parse` refuses `text`: `Some(Some(offset))` where V8 reports a position,
/// `Some(None)` where it does not (an unexpected token or end where a value should start, a
/// misspelt literal). Iterative, so nesting has no limit; numbers have no range and escaped lone
/// surrogates are accepted, as in V8.
pub fn json_error(text: &str) -> Option<Option<usize>> {
    json_scan(text).err()
}

fn json_scan(text: &str) -> Result<(), Option<usize>> {
    let b = text.as_bytes();
    let len = b.len();
    let mut i = 0;
    let ws = |i: &mut usize| {
        while *i < len && matches!(b[*i], b' ' | b'\t' | b'\n' | b'\r') {
            *i += 1;
        }
    };
    // Each open container: true for an object.
    let mut open: Vec<bool> = Vec::new();
    ws(&mut i);
    loop {
        // A value starts at `i`.
        match b.get(i) {
            None => return Err(None),
            Some(b'{') => {
                i += 1;
                ws(&mut i);
                if b.get(i) == Some(&b'}') {
                    i += 1;
                } else {
                    if b.get(i) != Some(&b'"') {
                        return Err(Some(i));
                    }
                    i = json_string(b, i)?;
                    ws(&mut i);
                    if b.get(i) != Some(&b':') {
                        return Err(Some(i));
                    }
                    i += 1;
                    ws(&mut i);
                    open.push(true);
                    continue;
                }
            }
            Some(b'[') => {
                i += 1;
                ws(&mut i);
                if b.get(i) == Some(&b']') {
                    i += 1;
                } else {
                    open.push(false);
                    continue;
                }
            }
            Some(b'"') => i = json_string(b, i)?,
            Some(b'-' | b'0'..=b'9') => i = json_number(b, i)?,
            Some(b't' | b'f' | b'n') => {
                let word: &[u8] = match b[i] {
                    b't' => b"true",
                    b'f' => b"false",
                    _ => b"null",
                };
                if !b[i..].starts_with(word) {
                    return Err(None);
                }
                i += word.len();
            }
            Some(_) => return Err(None),
        }
        // After a value: close containers or move to the next member.
        loop {
            ws(&mut i);
            match open.last() {
                None => return if i == len { Ok(()) } else { Err(Some(i)) },
                Some(false) => match b.get(i) {
                    Some(b',') => {
                        i += 1;
                        ws(&mut i);
                        break;
                    }
                    Some(b']') => {
                        i += 1;
                        open.pop();
                    }
                    _ => return Err(Some(i)),
                },
                Some(true) => match b.get(i) {
                    Some(b',') => {
                        i += 1;
                        ws(&mut i);
                        if b.get(i) != Some(&b'"') {
                            return Err(Some(i));
                        }
                        i = json_string(b, i)?;
                        ws(&mut i);
                        if b.get(i) != Some(&b':') {
                            return Err(Some(i));
                        }
                        i += 1;
                        ws(&mut i);
                        break;
                    }
                    Some(b'}') => {
                        i += 1;
                        open.pop();
                    }
                    _ => return Err(Some(i)),
                },
            }
        }
    }
}

/// A JSON string starting at the quote at `i`: the index after it, or the position V8 reports.
fn json_string(b: &[u8], mut i: usize) -> Result<usize, Option<usize>> {
    i += 1;
    loop {
        match b.get(i) {
            None => return Err(Some(b.len())),
            Some(b'"') => return Ok(i + 1),
            Some(b'\\') => match b.get(i + 1) {
                Some(b'"' | b'\\' | b'/' | b'b' | b'f' | b'n' | b'r' | b't') => i += 2,
                Some(b'u') => {
                    for k in 0..4 {
                        match b.get(i + 2 + k) {
                            Some(c) if c.is_ascii_hexdigit() => {}
                            _ => return Err(Some((i + 2 + k).min(b.len()))),
                        }
                    }
                    i += 6;
                }
                None => return Err(Some(b.len())),
                Some(_) => return Err(Some(i + 1)),
            },
            Some(c) if *c < 0x20 => return Err(Some(i)),
            Some(_) => i += 1,
        }
    }
}

/// A JSON number starting at `i`: the index after it.
fn json_number(b: &[u8], mut i: usize) -> Result<usize, Option<usize>> {
    let digits = |i: &mut usize| {
        let start = *i;
        while b.get(*i).is_some_and(u8::is_ascii_digit) {
            *i += 1;
        }
        *i > start
    };
    if b[i] == b'-' {
        i += 1;
    }
    match b.get(i) {
        Some(b'0') => {
            i += 1;
            if b.get(i).is_some_and(u8::is_ascii_digit) {
                return Err(Some(i));
            }
        }
        Some(b'1'..=b'9') => {
            digits(&mut i);
        }
        _ => return Err(Some(i)),
    }
    if b.get(i) == Some(&b'.') {
        i += 1;
        if !digits(&mut i) {
            return Err(Some(i));
        }
    }
    if matches!(b.get(i), Some(b'e' | b'E')) {
        i += 1;
        if matches!(b.get(i), Some(b'+' | b'-')) {
            i += 1;
        }
        if !digits(&mut i) {
            return Err(Some(i));
        }
    }
    Ok(i)
}

/// V8's line and column of a JSON position: lines end at `\n`, `\r\n` and `\r`; columns count
/// UTF-16 code units.
fn json_line_column(text: &str, offset: usize) -> (usize, usize) {
    let (mut line, mut start) = (1, 0);
    for (i, c) in text[..offset].char_indices() {
        if c == '\r' && text.as_bytes().get(i + 1) == Some(&b'\n') {
            continue;
        }
        if c == '\n' || c == '\r' {
            line += 1;
            start = i + 1;
        }
    }
    (line, text[start..offset].encode_utf16().count() + 1)
}

/// Whether `actual` matches the raw or Git-normalized blob id recorded from the bytes read back.
fn matches_blob(expected: &str, actual: &str) -> bool {
    if expected == "deleted" || actual.is_empty() {
        return false;
    }
    expected.split('|').take(2).any(|id| !id.is_empty() && id == actual)
}

/// Parses `git diff --raw -z` (`:<mode_before> <mode_after> <blob_before> <blob_after> <status>\0<path>\0`)
/// into `(path, mode_after, blob_after)` records. Returns `None` on malformed output.
fn parse_raw_changes(raw: &str) -> Option<Vec<(String, String, String)>> {
    let mut fields = raw.split_terminator('\0');
    let mut out = Vec::new();
    while let Some(head) = fields.next() {
        let path = fields.next()?.to_string();
        let parts: Vec<&str> = head.strip_prefix(':')?.split(' ').collect();
        let &[_mode_before, mode_after, _blob_before, blob_after, _status] = parts.as_slice() else {
            return None;
        };
        out.push((path, mode_after.to_string(), blob_after.to_string()));
    }
    Some(out)
}

/// The staged commit `snapshot` must change exactly the files that were read back, with the same
/// content (`DeliveryChangedError` otherwise). Read-only Git calls in `cwd`.
pub async fn verify_staged(cwd: &Path, expected_base: &str, snapshot: &str, blobs: &Blobs) -> Result<(), GitError> {
    verify_staged_in(&Answers::within(GIT_TIME_LIMIT), cwd, expected_base, snapshot, blobs).await.map(|_| ())
}

/// [`verify_staged`] reusing `answers` and returning the verified changed file paths from one `git diff --raw -z`.
pub(super) async fn verify_staged_in(
    answers: &Answers,
    cwd: &Path,
    expected_base: &str,
    snapshot: &str,
    blobs: &Blobs,
) -> Result<Vec<String>, GitError> {
    let raw = answers.raw_changes(cwd, expected_base, snapshot).await?;
    let records = parse_raw_changes(&raw).ok_or_else(|| {
        GitError::NoAnswer(crate::worktree::NoAnswer {
            ended: crate::worktree::Ended::Exited,
            words: format!("unexpected output: {}", raw.chars().take(80).collect::<String>()),
        })
    })?;
    let actual: Vec<String> = records.iter().map(|(path, _, _)| path.clone()).collect();
    if records.len() != blobs.len() {
        return Err(GitError::DeliveryChanged(actual));
    }
    for (file, mode_after, blob_after) in records {
        let same = match (mode_after.as_str(), blobs.get(&file).map(String::as_str)) {
            ("000000", Some("deleted")) => true,
            ("100644" | "100755", Some(blob)) => matches_blob(blob, &blob_after),
            _ => false,
        };
        if !same {
            return Err(GitError::DeliveryChanged(vec![file]));
        }
    }
    Ok(actual)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn prior_files_come_from_passed_attempts_with_a_commit() {
        let attempts = [
            json!({"taskId": "t1", "after": "abc", "receipt": "PASSED", "files": ["a.ts", "b.ts"]}),
            json!({"taskId": "t1", "after": null, "receipt": "PASSED", "files": ["c.ts"]}),
            json!({"taskId": "t1", "after": "def", "receipt": "NEEDS_REWORK", "files": ["d.ts"]}),
            json!({"taskId": "t2", "after": "fed", "receipt": "PASSED", "files": ["e.ts"]}),
            json!({"taskId": "t1", "after": "", "receipt": "PASSED", "files": ["f.ts"]}),
            json!({"taskId": "t1", "after": "123", "receipt": "PASSED"}),
            // Of a "go on" that came to nothing: none of it is in the candidate.
            json!({"taskId": "t1", "after": "456", "receipt": "PASSED", "files": ["g.ts"], "aside": true}),
        ];
        assert_eq!(prior_in(&attempts, "t1"), ["a.ts", "b.ts"]);
        assert!(prior_in(&attempts, "t3").is_empty());
    }

    #[test]
    fn files_are_judged_as_in_readback_ts() {
        let cases: &[(&str, &[u8], Option<&str>)] = &[
            ("a.png", b"", Some("文件为空")),
            ("a.png", b"\x89PNG\x00\xff", None),
            ("bin.dat", b"\xff\x00", None),
            ("a.ts", b"\xff\xfe", Some("不是有效的 UTF-8 文本")),
            ("notes.md", b" \n\t\r\n", Some("内容为空白或含空字符")),
            ("notes.MD", "\u{feff}\u{3000}".as_bytes(), Some("内容为空白或含空字符")),
            ("a.txt", b"a\0b", Some("内容为空白或含空字符")),
            ("a.txt", b"plain", None),
            ("a.vue", b"<template></template>", None),
            ("data.json", b"{\"a\": 1,}", Some(":1:9 JSON 语法错误")),
            ("data.json", b"{\n  \"a\": [1 2]\n}", Some(":2:11 JSON 语法错误")),
            ("data.json", b"[1, 2", Some(":1:6 JSON 语法错误")),
            ("data.json", b"[1,", Some("JSON 语法错误")),
            ("Data.JSON", b"{\"a\":}", Some("JSON 语法错误")),
            ("data.json", "\u{feff}{\"a\": [\"\\ud800\", 1e400]}".as_bytes(), None),
            ("tsconfig.json", b"{ // comment\n \"compilerOptions\": {}, }", None),
            ("pkg/tsconfig.build.json", b"{ /* c */ }", None),
            ("jsconfig.json", b"{,}", None),
            ("jsconfig.base.json", b"{,}", Some(":1:2 JSON 语法错误")),
            ("a.cjs", b"const a = 1;\\nconst b = 2;\\n", Some(":1:13 语法错误，请核对该位置的字符、转义与括号")),
            ("src/a.tsx", b"export const A = () => <div>{'x'}</div>;\n", None),
            ("src/a.ts", b"export const a = (1;\n", Some(":1:20 语法错误，请核对该位置的字符、转义与括号")),
            ("a.py", b"print('x'\n", None),
        ];
        for (name, bytes, expected) in cases {
            assert_eq!(invalid(name, bytes).as_deref(), *expected, "{name} {:?}", String::from_utf8_lossy(bytes));
        }
    }

    #[test]
    fn json_positions_follow_v8() {
        // (text, V8's "line column", or "none" where its message gives no position)
        for (text, at) in [
            ("{\"a\":1,}", "1:8"),
            ("[1 2]", "1:4"),
            ("\"a\\x\"", "1:4"),
            ("\"a\\u12g4\"", "1:7"),
            ("\"a\tb\"", "1:3"),
            ("01", "1:2"),
            ("{}x", "1:3"),
            ("[1]\r\n\r\n x", "3:2"),
            ("[1]\r\r x", "3:2"),
            ("[\"😀\" x]", "1:7"),
            ("-", "1:2"),
            ("1.", "1:3"),
            ("1e+", "1:4"),
            ("\"abc", "1:5"),
            ("{", "1:2"),
            ("{\"a\"", "1:5"),
            ("{\"a\":1", "1:7"),
            ("[1,2", "1:5"),
            ("{\"a\":1,", "1:8"),
            ("[", "none"),
            ("{\"a\":", "none"),
            ("[1,", "none"),
            ("tru", "none"),
            ("trux", "none"),
            ("[1,]", "none"),
            ("[1,,]", "none"),
            ("NaN", "none"),
            ("+1", "none"),
            ("\u{feff}{}", "none"),
        ] {
            let found = match json_error(text) {
                Some(Some(offset)) => {
                    let (line, column) = json_line_column(text, offset);
                    format!("{line}:{column}")
                }
                Some(None) => "none".into(),
                None => panic!("{text:?} parsed"),
            };
            assert_eq!(found, at, "{text:?}");
        }
        for text in ["{}", "[]", " [1, -0.5e+3, \"x\\n\\u00e9\", true, false, null, {\"a\": {\"b\": []}}] ", "\"\\ud800\"", "1E400"] {
            assert_eq!(json_error(text), None, "{text:?}");
        }
        let deep = format!("{}{}", "[".repeat(100_000), "]".repeat(100_000));
        assert_eq!(json_error(&deep), None);
    }

    #[test]
    fn blob_ids_are_git_object_ids_by_the_length_of_the_base() {
        assert_eq!(blob_id(&"a".repeat(40), b"hello\n"), "ce013625030ba8dba906f756967f9e9ca394464a");
        assert_eq!(blob_id(&"a".repeat(64), b"hello\n"), "2cf8d83d9ee29543b34a87727421fdecb7e3f3a183d337639025de576db9ebb4");
    }

    fn task(role: &str, scope: Option<&[&str]>, targets: &[&str]) -> Value {
        let mut t = json!({"id": "t1", "role": role, "targetFiles": targets});
        if let Some(scope) = scope {
            t["writeScope"] = json!(scope);
        }
        t
    }

    fn changed(list: &[(&str, bool)]) -> Vec<(String, bool)> {
        list.iter().map(|(p, d)| (p.to_string(), *d)).collect()
    }

    // Five are all there; from the sixth on the reader has to know that there are more.
    #[test]
    fn names_that_are_left_out_are_counted_from_the_first_on() {
        let names = ["a", "b", "c", "d", "e", "f"];
        let five = "「a」、「b」、「c」、「d」、「e」";
        assert!(out_of_scope(&names[..5]).starts_with(&format!("{five}文件超出")), "{}", out_of_scope(&names[..5]));
        assert!(out_of_scope(&names).starts_with(&format!("{five}等 6 个文件超出")), "{}", out_of_scope(&names));
    }

    #[test]
    fn the_read_back_follows_readback_ts() {
        let dir = crate::util::test_dir("readback");
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(dir.join("src/a.ts"), "export const a = 1;\n").unwrap();
        std::fs::write(dir.join("src/b.json"), "{\"b\": 1 }}").unwrap();
        std::fs::write(dir.join("notes.md"), "hello\n").unwrap();
        let base = "0".repeat(40);
        let implement = task("implement", Some(&["src"]), &["src/a.ts"]);
        let read = |task: &Value, files: &[(&str, bool)], prior: &[&str]| {
            let prior: Vec<String> = prior.iter().map(|p| p.to_string()).collect();
            read_back(&dir, task, &changed(files), &base, &prior)
        };

        let blobs = read(&implement, &[("src/a.ts", false), ("src/gone.ts", true)], &[]).unwrap();
        assert_eq!(blobs.get("src/gone.ts").map(String::as_str), Some("deleted"));
        assert_eq!(blobs.get("src/a.ts"), Some(&blob_id(&base, b"export const a = 1;\n")));
        // A target nobody wrote, unless an earlier passed attempt left it.
        assert_eq!(read(&implement, &[("src/c.ts", false)], &[]).unwrap_err(), "src/a.ts 未落盘或与本次基线相同，请补齐指定文件");
        std::fs::write(dir.join("src/c.ts"), "export const c = 1;\n").unwrap();
        let kept = read(&implement, &[("src/c.ts", false)], &["src/a.ts", "other.ts"]).unwrap();
        assert_eq!(kept.keys().collect::<Vec<_>>(), ["src/c.ts"], "a kept file is read but has no blob");
        assert_eq!(
            read(&implement, &[], &[]).unwrap_err(),
            "src/a.ts 未落盘或与本次基线相同，请补齐指定文件",
            "targets come before the empty write"
        );
        let no_targets = task("docs", Some(&["src"]), &[]);
        assert_eq!(read(&no_targets, &[], &[]).unwrap_err(), "未检测到本次写入，请在授权范围内写入实际文件变更");
        assert_eq!(read(&task("other", Some(&["src"]), &[]), &[], &[]).unwrap(), Blobs::new());
        // Outside the scope, unreadable names, broken content.
        let outside = |files: &[(&str, bool)]| read(&no_targets, files, &[]).unwrap_err();
        let told = "文件超出本次授权写入范围。请只写授权范围内的文件；范围外新生成的文件（包括工具自动生成的）请在结束前删掉，改动过的原有文件请恢复原样";
        assert_eq!(outside(&[("notes.md", false)]), format!("「notes.md」{told}"));
        // All of them at once, also behind one that is broken: each attempt is paid for.
        assert_eq!(
            outside(&[("src/b.json", false), (".vscode/a.json", false), ("src/a.ts", false), ("x\ny.log", false)]),
            format!("「.vscode/a.json」、「x\u{fffd}y.log」{told}")
        );
        let many: Vec<String> = (0..7).map(|i| format!("junk/{i}.log")).collect();
        let many: Vec<(&str, bool)> = many.iter().map(|name| (name.as_str(), false)).collect();
        assert_eq!(outside(&many), format!("「junk/0.log」、「junk/1.log」、「junk/2.log」、「junk/3.log」、「junk/4.log」等 7 个{told}"));
        let long = format!("{}/end.log", "d".repeat(400));
        let said = outside(&[(&long, false)]);
        assert!(said.starts_with("「…d") && said.contains("d/end.log」") && said.chars().count() < 300, "{said}");
        let anywhere = task("implement", None, &[]);
        for bad in ["src//a.ts", "./a.ts", "src/../a.ts", ".git/config", "a\\b.ts", "a\u{1}.ts"] {
            assert_eq!(read(&anywhere, &[(bad, false)], &[]).unwrap_err(), "文件名不可核对", "{bad:?}");
        }
        assert_eq!(read(&anywhere, &[("src/b.json", false)], &[]).unwrap_err(), "src/b.json:1:10 JSON 语法错误");
        assert_eq!(read(&anywhere, &[("missing.ts", false)], &[]).unwrap_err(), "missing.ts 无法回读，请确认文件在本次工作树内且可读取");
        std::fs::create_dir_all(dir.join("folder")).unwrap();
        let folder = read(&anywhere, &[("folder", false)], &[]).unwrap_err();
        assert!(
            folder == "folder 不是可回读的常规交付或超出回读上限" || folder == "folder 无法回读，请确认文件在本次工作树内且可读取",
            "{folder}"
        );
        // A target written to a Windows device name never reaches the work tree.
        assert_eq!(
            read(&task("implement", Some(&["docs"]), &["docs/nul.txt"]), &[], &[]).unwrap_err(),
            "docs/nul.txt 未落盘或与本次基线相同，请补齐指定文件"
        );
        std::fs::write(dir.join("empty.png"), "").unwrap();
        assert_eq!(read(&anywhere, &[("empty.png", false)], &[]).unwrap_err(), "empty.png 文件为空");
        // Read-only roles read nothing.
        for role in ["verify", "design"] {
            assert_eq!(read(&task(role, None, &["x.ts"]), &[("missing.ts", false)], &[]).unwrap(), Blobs::new());
        }
        assert_eq!(read(&task("implement", Some(&[]), &["x.ts"]), &[], &[]).unwrap(), Blobs::new());
    }

    #[cfg(unix)]
    #[test]
    fn a_link_is_not_read_back() {
        let dir = crate::util::test_dir("readback-link");
        let outside = crate::util::test_dir("readback-outside");
        std::fs::write(outside.join("a.ts"), "export {};\n").unwrap();
        std::os::unix::fs::symlink(outside.join("a.ts"), dir.join("a.ts")).unwrap();
        std::os::unix::fs::symlink(&*outside, dir.join("sub")).unwrap();
        for name in ["a.ts", "sub/a.ts"] {
            let found = read_back(&dir, &task("implement", None, &[]), &changed(&[(name, false)]), "", &[]).unwrap_err();
            assert_eq!(found, format!("{name} 不是工作树内的普通文件"));
        }
    }

    #[test]
    fn blobs_are_kept_per_thread_until_taken() {
        let mut one = Blobs::new();
        one.insert("a".into(), "1".into());
        keep("thread-keep-a", Some(one.clone()));
        keep("thread-keep-b", Some(Blobs::new()));
        keep("thread-keep-b", None);
        assert_eq!(take_blobs("thread-keep-a"), Some(one));
        assert_eq!(take_blobs("thread-keep-a"), None);
        assert_eq!(take_blobs("thread-keep-b"), None);
        for i in 0..KEPT_THREADS + 5 {
            keep(&format!("thread-keep-many-{i}"), Some(Blobs::new()));
        }
        assert!(KEPT.lock().unwrap().threads.len() <= KEPT_THREADS);
        assert_eq!(take_blobs("thread-keep-many-0"), None, "the oldest is pushed out");
        assert!(take_blobs(&format!("thread-keep-many-{}", KEPT_THREADS + 4)).is_some());
    }

    async fn run_git_test(dir: &Path, args: &[&str]) -> String {
        let out = crate::worktree::git(dir, args).await;
        assert!(out.ok, "git {args:?} failed: {}", out.stderr);
        out.stdout.trim().to_string()
    }

    async fn make_repo_with_lf(tag: &str, name: &str, content: &str) -> (crate::util::TestDir, String) {
        let dir = crate::util::test_dir(tag);
        run_git_test(&dir, &["init", "-b", "main"]).await;
        run_git_test(&dir, &["config", "user.name", "Test"]).await;
        run_git_test(&dir, &["config", "user.email", "test@example.invalid"]).await;
        run_git_test(&dir, &["config", "core.autocrlf", "false"]).await;
        if let Some(parent) = dir.join(name).parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(dir.join(name), content).unwrap();
        run_git_test(&dir, &["add", "--", name]).await;
        run_git_test(&dir, &["commit", "-m", "init"]).await;
        let sha = run_git_test(&dir, &["rev-parse", "HEAD"]).await;
        (dir, sha)
    }

    #[tokio::test]
    async fn autocrlf_true_crlf_edit_stages_without_delivery_changed() {
        let (ws, _base) = make_repo_with_lf("readback-autocrlf", "src/note.txt", "line1\nline2\n").await;
        // Explicitly enable core.autocrlf=true (CI disables it globally, so the test must set it).
        run_git_test(&ws, &["config", "core.autocrlf", "true"]).await;
        let integ = super::super::git_run::RunIntegration::open(&ws, "run-autocrlf").await.unwrap();
        let base = integ.source_ref().await;
        let wt_dir = crate::util::test_dir("readback-autocrlf-wt");
        let work_path = wt_dir.join("child");
        run_git_test(&ws, &["worktree", "add", "-b", "agentoffice/t-autocrlf", &work_path.to_string_lossy(), &base]).await;
        // Worker edits the tracked LF file preserving CRLF line endings.
        std::fs::write(work_path.join("src/note.txt"), b"line1\r\nline2\r\nline3\r\n").unwrap();
        let ctx = Context {
            is_git_worktree: true,
            workspace_path: ws.to_path_buf(),
            execution_path: work_path.clone(),
            branch_name: Some("agentoffice/t-autocrlf".into()),
            base_commit: Some(base.clone()),
            shared_links: vec![],
            setup_notes: vec![],
        };
        let thread = json!({"id": "th-autocrlf"});
        let task = json!({"id": "t1", "role": "implement", "writeScope": ["src"], "targetFiles": ["src/note.txt"]});
        let exit = super::super::receipt::Exit { code: Some(0), timed_out: false, started: true };
        let input = ReceiptInput {
            thread: &thread,
            task: &task,
            ctx: Some(&ctx),
            exit: &exit,
            log: "",
            aborted: false,
            checkpoint: false,
            started_at: 0,
            agent: "codex",
            goal: "edit note",
            prior: &[],
            assistant: "",
        };
        let files = vec![json!({"path": "src/note.txt", "status": "modified"})];
        readback(&input, &ctx, &files).await.expect("readback should succeed");
        let blobs = take_blobs("th-autocrlf").expect("blobs recorded");
        let staged = integ.stage(&ctx, &base, Some(&["src".into()]), Some(blobs)).await;
        assert!(staged.is_ok(), "stage must accept CRLF normalized by core.autocrlf=true: {staged:?}");
        let _ = integ.close(false).await;
    }

    #[tokio::test]
    async fn gitattributes_text_auto_crlf_edit_stages_without_delivery_changed() {
        let (ws, _) = make_repo_with_lf("readback-gitattr", ".gitattributes", "*.txt text=auto\n").await;
        std::fs::create_dir_all(ws.join("src")).unwrap();
        std::fs::write(ws.join("src/note.txt"), b"alpha\nbeta\n").unwrap();
        run_git_test(&ws, &["add", "--", "src/note.txt"]).await;
        run_git_test(&ws, &["commit", "-m", "add note"]).await;
        let integ = super::super::git_run::RunIntegration::open(&ws, "run-gitattr").await.unwrap();
        let base = integ.source_ref().await;
        let wt_dir = crate::util::test_dir("readback-gitattr-wt");
        let work_path = wt_dir.join("child");
        run_git_test(&ws, &["worktree", "add", "-b", "agentoffice/t-gitattr", &work_path.to_string_lossy(), &base]).await;
        std::fs::write(work_path.join("src/note.txt"), b"alpha\r\nbeta\r\ngamma\r\n").unwrap();
        let ctx = Context {
            is_git_worktree: true,
            workspace_path: ws.to_path_buf(),
            execution_path: work_path.clone(),
            branch_name: Some("agentoffice/t-gitattr".into()),
            base_commit: Some(base.clone()),
            shared_links: vec![],
            setup_notes: vec![],
        };
        let thread = json!({"id": "th-gitattr"});
        let task = json!({"id": "t1", "role": "implement", "writeScope": ["src"], "targetFiles": ["src/note.txt"]});
        let exit = super::super::receipt::Exit { code: Some(0), timed_out: false, started: true };
        let input = ReceiptInput {
            thread: &thread,
            task: &task,
            ctx: Some(&ctx),
            exit: &exit,
            log: "",
            aborted: false,
            checkpoint: false,
            started_at: 0,
            agent: "codex",
            goal: "edit note",
            prior: &[],
            assistant: "",
        };
        let files = vec![json!({"path": "src/note.txt", "status": "modified"})];
        readback(&input, &ctx, &files).await.expect("readback should succeed");
        let blobs = take_blobs("th-gitattr").expect("blobs recorded");
        let staged = integ.stage(&ctx, &base, Some(&["src".into()]), Some(blobs)).await;
        assert!(staged.is_ok(), "stage must accept CRLF normalized by .gitattributes: {staged:?}");
        let _ = integ.close(false).await;
    }

    #[tokio::test]
    async fn real_post_readback_tampering_is_still_refused_with_autocrlf() {
        let (ws, _) = make_repo_with_lf("readback-tamper", "src/note.txt", "line1\nline2\n").await;
        run_git_test(&ws, &["config", "core.autocrlf", "true"]).await;
        let integ = super::super::git_run::RunIntegration::open(&ws, "run-tamper").await.unwrap();
        let base = integ.source_ref().await;
        let wt_dir = crate::util::test_dir("readback-tamper-wt");
        let work_path = wt_dir.join("child");
        run_git_test(&ws, &["worktree", "add", "-b", "agentoffice/t-tamper", &work_path.to_string_lossy(), &base]).await;
        std::fs::write(work_path.join("src/note.txt"), b"line1\r\nline2\r\nline3\r\n").unwrap();
        let ctx = Context {
            is_git_worktree: true,
            workspace_path: ws.to_path_buf(),
            execution_path: work_path.clone(),
            branch_name: Some("agentoffice/t-tamper".into()),
            base_commit: Some(base.clone()),
            shared_links: vec![],
            setup_notes: vec![],
        };
        let thread = json!({"id": "th-tamper"});
        let task = json!({"id": "t1", "role": "implement", "writeScope": ["src"], "targetFiles": ["src/note.txt"]});
        let exit = super::super::receipt::Exit { code: Some(0), timed_out: false, started: true };
        let input = ReceiptInput {
            thread: &thread,
            task: &task,
            ctx: Some(&ctx),
            exit: &exit,
            log: "",
            aborted: false,
            checkpoint: false,
            started_at: 0,
            agent: "codex",
            goal: "edit note",
            prior: &[],
            assistant: "",
        };
        let files = vec![json!({"path": "src/note.txt", "status": "modified"})];
        readback(&input, &ctx, &files).await.expect("readback should succeed");
        let blobs = take_blobs("th-tamper").expect("blobs recorded");
        // Tamper with the file AFTER readback and BEFORE stage.
        std::fs::write(work_path.join("src/note.txt"), b"line1\r\nTAMPERED\r\n").unwrap();
        let err = integ.stage(&ctx, &base, Some(&["src".into()]), Some(blobs)).await.unwrap_err();
        assert!(matches!(err, GitError::DeliveryChanged(_)), "tampered file must still be refused: {err:?}");
        let _ = integ.close(false).await;
    }
}
