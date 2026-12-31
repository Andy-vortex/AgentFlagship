//! Shared path/OID validation, exact-name worktree lookup, and full `.git/` directory walkers for
//! `local::purge` (LK3-1R invariants 1, 2, 4, 5).
//!
//! Strictly read-only: only uses `std::fs::{read_dir, read_to_string, symlink_metadata}` and
//! `super::super::files::is_link`. Guarded by `purge_module_has_no_way_to_write_or_delete`.

use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::fs;
use std::io;
use std::path::{Component, Path};

use super::super::files;
use super::super::journal;
use super::super::publish::{HISTORY, REPLACED};
use super::plan::{
    LostUndo, OtherGitEntry, Presence, PurgeTarget, UnclearReason, UserBackupEntry, UserBackupKind, WorktreeCheckoutEntry, WorktreeInfo,
    WritebackHistoryEntry,
};
use super::verify::CheckItem;

/// Returns true iff `text` is a valid full-length Git object ID (40-hex SHA-1 or 64-hex SHA-256).
pub(super) fn is_hex_oid(text: &str) -> bool {
    matches!(text.len(), 40 | 64) && text.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Validates that an incoming object ID is a 40- or 64-character hex string (Invariant 4).
pub(super) fn validate_oid(oid: &str) -> Result<(), String> {
    if is_hex_oid(oid) { Ok(()) } else { Err(format!("非法对象号（必须是 40 或 64 位十六进制）：{oid:?}")) }
}

/// Validates that an incoming relative path has no `..`, `.`, empty segments, backslashes, NUL
/// bytes, leading `/`, or Windows drive prefixes (Invariant 4).
pub(super) fn validate_rel_path(rel: &str) -> Result<Vec<&str>, String> {
    if rel.is_empty() {
        return Err("路径为空".to_string());
    }
    if rel.contains('\0') {
        return Err(format!("路径包含空字节：{rel:?}"));
    }
    if rel.starts_with('/') || rel.contains('\\') {
        return Err(format!("路径包含绝对前缀或反斜杠：{rel:?}"));
    }
    let bytes = rel.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return Err(format!("路径包含盘符：{rel:?}"));
    }
    let as_path = Path::new(rel);
    if as_path.is_absolute() {
        return Err(format!("路径是绝对路径：{rel:?}"));
    }
    for comp in as_path.components() {
        match comp {
            Component::Normal(_) => {}
            Component::Prefix(_) | Component::RootDir | Component::ParentDir | Component::CurDir => {
                return Err(format!("路径包含非法片段：{rel:?}"));
            }
        }
    }
    let mut segments = Vec::new();
    for seg in rel.split('/') {
        if seg.is_empty() || seg == "." || seg == ".." {
            return Err(format!("路径包含非法片段：{rel:?}"));
        }
        segments.push(seg);
    }
    Ok(segments)
}

/// Outcome of checking whether a historical file still exists in a worktree by exact name
/// (Invariant 5).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum ExactPathState {
    Absent,
    PresentFile,
    Unclear(String),
}

/// Checks whether `segments` exists as a regular file under `root` by listing each parent
/// directory and comparing entry names byte-for-byte / exact `OsStr` equality (Invariant 5).
///
/// - A file whose name differs only in case (e.g. `Foo.txt` vs `foo.txt`) is `Absent`.
/// - A directory at the final segment (file replaced by directory) is `Absent`.
/// - Any symlink / reparse point along the path, unreadable directory, or unknown file type is
///   `Unclear`.
pub(super) fn check_exact_file_in_dir(root: &Path, segments: &[&str]) -> ExactPathState {
    let mut cur = root.to_path_buf();
    for (idx, seg) in segments.iter().enumerate() {
        let is_last = idx + 1 == segments.len();
        let rd = match fs::read_dir(&cur) {
            Ok(rd) => rd,
            Err(e) if journal::is_absent(&e) => return ExactPathState::Absent,
            Err(e) => return ExactPathState::Unclear(format!("无法读取目录 {}：{e}", cur.display())),
        };
        let target_os = OsStr::new(seg);
        let mut matched_path = None;
        for entry in rd {
            let entry = match entry {
                Ok(e) => e,
                Err(e) => return ExactPathState::Unclear(format!("枚举目录 {} 失败：{e}", cur.display())),
            };
            if entry.file_name() == target_os {
                matched_path = Some(entry.path());
                break;
            }
        }
        let Some(next) = matched_path else {
            return ExactPathState::Absent;
        };
        match files::is_link(&next) {
            Ok(true) => return ExactPathState::Unclear(format!("路径经过符号链接，不跟随：{}", next.display())),
            Err(e) => return ExactPathState::Unclear(format!("无法检查链接状态 {}：{e}", next.display())),
            Ok(false) => {}
        }
        let meta = match fs::symlink_metadata(&next) {
            Ok(m) => m,
            Err(e) if journal::is_absent(&e) => return ExactPathState::Absent,
            Err(e) => return ExactPathState::Unclear(format!("无法读取元数据 {}：{e}", next.display())),
        };
        if meta.file_type().is_symlink() {
            return ExactPathState::Unclear(format!("路径经过符号链接，不跟随：{}", next.display()));
        }
        if !is_last {
            if meta.is_dir() {
                cur = next;
                continue;
            }
            if meta.is_file() {
                return ExactPathState::Absent;
            }
            return ExactPathState::Unclear(format!("中间路径类型无法识别：{}", next.display()));
        }
        if meta.is_dir() {
            return ExactPathState::Absent;
        }
        if meta.is_file() {
            return ExactPathState::PresentFile;
        }
        return ExactPathState::Unclear(format!("目标路径类型无法识别：{}", next.display()));
    }
    ExactPathState::Absent
}

/// Exact default `.git/description` content produced by `git init` (measured on real git).
const DEFAULT_GIT_DESCRIPTION: &str = "Unnamed repository; edit this file 'description' to name the repository.\n";
const DEFAULT_GIT_DESCRIPTION_CRLF: &str = "Unnamed repository; edit this file 'description' to name the repository.\r\n";

/// Maximum allowed byte size for a known `hooks/*.sample` file (16 KiB; largest measured real git
/// sample hook is `pre-rebase.sample` at 4898 bytes).
const MAX_HOOK_SAMPLE_BYTES: u64 = 16 * 1024;

/// Known default `.sample` hook filenames shipped by Git's template directory (measured 14 files
/// on git 2.56.0.windows.3; older Git versions ship a subset of these).
const ALLOWED_HOOK_SAMPLES: &[&str] = &[
    "applypatch-msg.sample",
    "commit-msg.sample",
    "fsmonitor-watchman.sample",
    "post-update.sample",
    "pre-applypatch.sample",
    "pre-commit.sample",
    "pre-merge-commit.sample",
    "pre-push.sample",
    "pre-rebase.sample",
    "pre-receive.sample",
    "prepare-commit-msg.sample",
    "push-to-checkout.sample",
    "sendemail-validate.sample",
    "update.sample",
];

/// Walks the entire `.git/` directory of a newly built mirror and enforces a strict whitelist
/// (Invariant 1). Any unreadable path, symlink, or unknown file type yields `Unclear`; any file,
/// directory, or content outside the whitelist yields `NonCompliant`.
pub(super) fn verify_git_dir_whitelist(
    git_dir: &Path,
    where_at: &str,
    main_commit_oid: &str,
    main_commit_msg: &str,
    main_objs: &BTreeSet<String>,
) -> CheckItem {
    const CHECK: &str = "git_dir_whitelist";
    match files::is_link(git_dir) {
        Ok(true) => return CheckItem::unclear(CHECK, where_at, ".git 是符号链接，不跟随"),
        Err(e) => return CheckItem::unclear(CHECK, where_at, format!("无法检查 .git：{e}")),
        Ok(false) => {}
    }
    match fs::symlink_metadata(git_dir) {
        Ok(m) if m.is_dir() => {}
        Ok(_) => return CheckItem::unclear(CHECK, where_at, ".git 不是目录"),
        Err(e) => return CheckItem::unclear(CHECK, where_at, format!("无法访问 .git：{e}")),
    }

    let mut violations: Vec<String> = Vec::new();
    let mut stack = vec![(git_dir.to_path_buf(), String::new())];
    while let Some((dir, prefix)) = stack.pop() {
        let rd = match fs::read_dir(&dir) {
            Ok(rd) => rd,
            Err(e) => return CheckItem::unclear(CHECK, format!("{where_at}/.git/{prefix}"), format!("无法读取目录：{e}")),
        };
        let mut entries = Vec::new();
        for entry in rd {
            match entry {
                Ok(e) => entries.push(e),
                Err(e) => return CheckItem::unclear(CHECK, format!("{where_at}/.git/{prefix}"), format!("枚举目录项失败：{e}")),
            }
        }
        entries.sort_by_key(|e| e.file_name());

        for entry in entries {
            let Some(name) = entry.file_name().to_str().map(str::to_string) else {
                return CheckItem::unclear(CHECK, format!("{where_at}/.git/{prefix}"), "目录项名称不是有效 UTF-8");
            };
            let rel = if prefix.is_empty() { name.clone() } else { format!("{prefix}/{name}") };
            let path = entry.path();

            match files::is_link(&path) {
                Ok(true) => return CheckItem::unclear(CHECK, format!("{where_at}/.git/{rel}"), "遇到符号链接，不跟随"),
                Err(e) => return CheckItem::unclear(CHECK, format!("{where_at}/.git/{rel}"), format!("无法检查链接状态：{e}")),
                Ok(false) => {}
            }
            let meta = match fs::symlink_metadata(&path) {
                Ok(m) => m,
                Err(e) => return CheckItem::unclear(CHECK, format!("{where_at}/.git/{rel}"), format!("无法读取元数据：{e}")),
            };
            if meta.file_type().is_symlink() {
                return CheckItem::unclear(CHECK, format!("{where_at}/.git/{rel}"), "遇到符号链接，不跟随");
            }
            if meta.is_dir() {
                if is_allowed_new_git_dir(&rel) {
                    stack.push((path, rel));
                } else {
                    violations.push(format!("不在白名单中的目录：{rel}"));
                }
                continue;
            }
            if !meta.is_file() {
                return CheckItem::unclear(CHECK, format!("{where_at}/.git/{rel}"), "文件类型无法识别");
            }
            match check_allowed_new_git_file(&rel, &path, main_commit_oid, main_commit_msg, main_objs) {
                Ok(None) => {}
                Ok(Some(msg)) => violations.push(msg),
                Err(why) => return CheckItem::unclear(CHECK, format!("{where_at}/.git/{rel}"), why),
            }
        }
    }

    if violations.is_empty() {
        CheckItem::ok(CHECK)
    } else {
        violations.sort();
        CheckItem::non_compliant(CHECK, format!("新仓库 .git 中存在白名单外或内容不符的条目：{:?}", violations), where_at)
    }
}

fn is_allowed_new_git_dir(rel: &str) -> bool {
    if matches!(
        rel,
        "hooks"
            | "info"
            | "logs"
            | "logs/refs"
            | "logs/refs/heads"
            | "objects"
            | "objects/info"
            | "objects/pack"
            | "refs"
            | "refs/heads"
            | "refs/tags"
    ) {
        return true;
    }
    if let Some(fanout) = rel.strip_prefix("objects/") {
        return fanout.len() == 2 && fanout.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase());
    }
    false
}

/// Returns `Ok(None)` if allowed & valid, `Ok(Some(violation))` if non-compliant, or `Err(why)` if
/// unreadable (`Unclear`).
fn check_allowed_new_git_file(
    rel: &str,
    path: &Path,
    main_commit_oid: &str,
    main_commit_msg: &str,
    main_objs: &BTreeSet<String>,
) -> Result<Option<String>, String> {
    match rel {
        "HEAD" => {
            let content = fs::read_to_string(path).map_err(|e| format!("无法读取 HEAD：{e}"))?;
            if content.trim() == "ref: refs/heads/main" { Ok(None) } else { Ok(Some(format!("HEAD 内容不符：{}", content.trim()))) }
        }
        "config" => {
            let content = fs::read_to_string(path).map_err(|e| format!("无法读取 config：{e}"))?;
            Ok(check_clean_git_config(&content))
        }
        "description" => {
            let content = fs::read_to_string(path).map_err(|e| format!("无法读取 description：{e}"))?;
            Ok(check_clean_description(&content))
        }
        "info/exclude" => {
            let content = fs::read_to_string(path).map_err(|e| format!("无法读取 info/exclude：{e}"))?;
            Ok(check_clean_info_exclude(&content))
        }
        "COMMIT_EDITMSG" => {
            let content = fs::read_to_string(path).map_err(|e| format!("无法读取 COMMIT_EDITMSG：{e}"))?;
            if content.trim_end() == main_commit_msg.trim_end() {
                Ok(None)
            } else {
                Ok(Some("COMMIT_EDITMSG 内容与 main 提交说明不一致".to_string()))
            }
        }
        // `index` contents are verified entry-for-entry by `check_index_matches_main`.
        "index" => Ok(None),
        "refs/heads/main" => {
            let content = fs::read_to_string(path).map_err(|e| format!("无法读取 refs/heads/main：{e}"))?;
            if content.trim() == main_commit_oid {
                Ok(None)
            } else {
                Ok(Some(format!("refs/heads/main 内容 {} 与主提交 {main_commit_oid} 不符", content.trim())))
            }
        }
        "logs/HEAD" | "logs/refs/heads/main" => {
            let content = fs::read_to_string(path).map_err(|e| format!("无法读取 {rel}：{e}"))?;
            Ok(check_clean_reflog_file(rel, &content, main_commit_oid))
        }
        _ => {
            if let Some(hook) = rel.strip_prefix("hooks/") {
                if !hook.contains('/') && ALLOWED_HOOK_SAMPLES.contains(&hook) {
                    let bytes = fs::read(path).map_err(|e| format!("无法读取 {rel}：{e}"))?;
                    if (bytes.len() as u64) <= MAX_HOOK_SAMPLE_BYTES {
                        return Ok(None);
                    }
                    return Ok(Some(format!("hooks 样例文件过大（{} 字节，上限 {MAX_HOOK_SAMPLE_BYTES}）：{rel}", bytes.len())));
                }
                return Ok(Some(format!("hooks 中存在白名单外文件：{rel}")));
            }
            if let Some(pack_file) = rel.strip_prefix("objects/pack/") {
                if !pack_file.contains('/') && is_clean_pack_or_idx_name(pack_file) {
                    return Ok(None);
                }
                return Ok(Some(format!("objects/pack 中存在白名单外文件：{rel}")));
            }
            if let Some(obj_rel) = rel.strip_prefix("objects/")
                && let Some((fanout, rest)) = obj_rel.split_once('/')
                && !rest.contains('/')
                && fanout.len() == 2
                && matches!(rest.len(), 38 | 62)
                && fanout.bytes().chain(rest.bytes()).all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
            {
                let oid = format!("{fanout}{rest}");
                if main_objs.contains(&oid) {
                    return Ok(None);
                }
                return Ok(Some(format!("松散对象 {oid} 不属于 main（{rel}）")));
            }
            Ok(Some(format!("不在白名单中的文件：{rel}")))
        }
    }
}

fn check_clean_description(content: &str) -> Option<String> {
    if content.is_empty() || content == DEFAULT_GIT_DESCRIPTION || content == DEFAULT_GIT_DESCRIPTION_CRLF {
        None
    } else {
        Some("description 内容不是 git 默认原文或空文件".to_string())
    }
}

fn check_clean_info_exclude(content: &str) -> Option<String> {
    for line in content.lines() {
        if line.trim().is_empty() || line.starts_with('#') {
            continue;
        }
        return Some(format!("info/exclude 包含非注释行：{line}"));
    }
    None
}

fn is_git_bool(val: &str) -> bool {
    val.eq_ignore_ascii_case("true") || val.eq_ignore_ascii_case("false")
}

fn is_valid_config_key_name(key: &str) -> bool {
    let mut bytes = key.bytes();
    let Some(first) = bytes.next() else {
        return false;
    };
    first.is_ascii_alphabetic() && bytes.all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

fn is_clean_pack_or_idx_name(name: &str) -> bool {
    let Some(rest) = name.strip_prefix("pack-") else {
        return false;
    };
    let stem = rest.strip_suffix(".pack").or_else(|| rest.strip_suffix(".idx"));
    stem.is_some_and(|s| matches!(s.len(), 40 | 64) && s.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()))
}

pub(super) fn check_clean_git_config(content: &str) -> Option<String> {
    if content.contains('\0') {
        return Some("config 包含空字节".to_string());
    }
    let mut section: Option<&'static str> = None;
    for raw_line in content.lines() {
        if raw_line.contains('\r') {
            return Some("config 包含非法回车符".to_string());
        }
        let line = raw_line.trim_matches(|c| c == ' ' || c == '\t');
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        if line.starts_with('[') {
            if line.eq_ignore_ascii_case("[core]") {
                section = Some("core");
            } else if line.eq_ignore_ascii_case("[user]") {
                section = Some("user");
            } else if line.eq_ignore_ascii_case("[commit]") {
                section = Some("commit");
            } else {
                return Some(format!("config 包含非法或白名单外的节名行：{line}"));
            }
            continue;
        }
        let Some(sec) = section else {
            return Some(format!("config 在节名之前出现配置行：{line}"));
        };
        let Some((key_raw, val_raw)) = line.split_once('=') else {
            return Some(format!("config 配置行缺少 =：{line}"));
        };
        let key = key_raw.trim_matches(|c| c == ' ' || c == '\t');
        if !is_valid_config_key_name(key) {
            return Some(format!("config 键名非法：{key}"));
        }
        if val_raw.contains('\\') || val_raw.contains('"') || val_raw.contains('\n') || val_raw.contains('\r') {
            return Some(format!("config 值包含禁止字符（续行/引号/换行）：{line}"));
        }
        if val_raw.contains(';') || val_raw.contains('#') {
            return Some(format!("config 值包含行内注释符号：{line}"));
        }
        let val = val_raw.trim_matches(|c| c == ' ' || c == '\t');
        let key_lower = key.to_ascii_lowercase();
        let ok = match (sec, key_lower.as_str()) {
            ("core", "repositoryformatversion") => val == "0",
            ("core", "bare") => val.eq_ignore_ascii_case("false"),
            ("core", "filemode" | "logallrefupdates" | "symlinks" | "ignorecase" | "precomposeunicode" | "longpaths") => is_git_bool(val),
            ("core", "autocrlf" | "quotepath" | "safecrlf") => val.eq_ignore_ascii_case("false"),
            ("core", "eol") => val.eq_ignore_ascii_case("lf"),
            ("user", "name" | "email") => !val.is_empty() && !val.bytes().any(|b| b < 0x20 || b == 0x7f),
            ("commit", "gpgsign") => val.eq_ignore_ascii_case("false"),
            _ => return Some(format!("config 包含白名单外的键 {sec}.{key_lower}")),
        };
        if !ok {
            return Some(format!("config 键 {sec}.{key_lower} 的值不合规：{val}"));
        }
    }
    None
}

fn check_clean_reflog_file(rel: &str, content: &str, main_commit_oid: &str) -> Option<String> {
    let zeros = "0".repeat(main_commit_oid.len());
    let mut count = 0usize;
    for line in content.lines().filter(|l| !l.trim().is_empty()) {
        count += 1;
        let mut parts = line.split_whitespace();
        let (Some(old_oid), Some(new_oid)) = (parts.next(), parts.next()) else {
            return Some(format!("{rel} 含无法解析的行"));
        };
        if old_oid != zeros || new_oid != main_commit_oid {
            return Some(format!("{rel} 引用了非初始主提交：{old_oid} -> {new_oid}"));
        }
    }
    if count > 1 {
        return Some(format!("{rel} 含有多条记录（{count} 条）"));
    }
    None
}

/// Walks the entire `.git/` directory of the old mirror and classifies every file that is NOT owned
/// by an existing hiding category or standard Git metadata into `OtherGitEntry` (Invariant 2).
/// Never reads file contents.
pub(super) fn scan_other_git_entries(git_dir: &Path) -> Presence<OtherGitEntry> {
    let mut items = Vec::new();
    let mut reasons = Vec::new();

    match files::is_link(git_dir) {
        Ok(true) => {
            reasons.push(UnclearReason::new("other_git_entries", ".git 是符号链接，不跟随"));
            return Presence::from_parts(items, reasons);
        }
        Err(e) => {
            reasons.push(UnclearReason::new("other_git_entries", format!("无法检查 .git：{e}")));
            return Presence::from_parts(items, reasons);
        }
        Ok(false) => {}
    }

    match fs::symlink_metadata(git_dir) {
        Err(e) if journal::is_absent(&e) => return Presence::Absent,
        Err(e) => {
            reasons.push(UnclearReason::new("other_git_entries", format!("无法访问 .git：{e}")));
            return Presence::from_parts(items, reasons);
        }
        Ok(m) if !m.is_dir() => {
            reasons.push(UnclearReason::new("other_git_entries", ".git 不是目录"));
            return Presence::from_parts(items, reasons);
        }
        Ok(_) => {}
    }

    let mut stack = vec![(git_dir.to_path_buf(), String::new())];
    while let Some((dir, prefix)) = stack.pop() {
        let rd = match fs::read_dir(&dir) {
            Ok(rd) => rd,
            Err(e) => {
                reasons.push(UnclearReason::new(format!("other_git_entries:{prefix}"), format!("无法读取目录：{e}")));
                continue;
            }
        };
        let mut entries = Vec::new();
        for entry in rd {
            match entry {
                Ok(e) => entries.push(e),
                Err(e) => reasons.push(UnclearReason::new(format!("other_git_entries:{prefix}"), format!("枚举目录项失败：{e}"))),
            }
        }
        entries.sort_by_key(|e| e.file_name());

        for entry in entries {
            let name = entry.file_name().to_string_lossy().into_owned();
            let rel = if prefix.is_empty() { name.clone() } else { format!("{prefix}/{name}") };
            let path = entry.path();

            // Skip subtrees already walked by dedicated categories (they report their own links/errors).
            if matches!(rel.as_str(), "refs" | "logs" | "lost-found") {
                continue;
            }

            match files::is_link(&path) {
                Ok(true) => {
                    reasons.push(UnclearReason::new(format!("other_git_entries:{rel}"), "遇到符号链接，不跟随"));
                    continue;
                }
                Err(e) => {
                    reasons.push(UnclearReason::new(format!("other_git_entries:{rel}"), format!("无法检查链接状态：{e}")));
                    continue;
                }
                Ok(false) => {}
            }
            let meta = match fs::symlink_metadata(&path) {
                Ok(m) => m,
                Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                Err(e) => {
                    reasons.push(UnclearReason::new(format!("other_git_entries:{rel}"), format!("无法读取元数据：{e}")));
                    continue;
                }
            };
            if meta.file_type().is_symlink() {
                reasons.push(UnclearReason::new(format!("other_git_entries:{rel}"), "遇到符号链接，不跟随"));
                continue;
            }
            if meta.is_dir() {
                stack.push((path, rel));
                continue;
            }
            if !meta.is_file() {
                reasons.push(UnclearReason::new(format!("other_git_entries:{rel}"), "文件类型无法识别"));
                continue;
            }
            if !is_owned_old_git_file(&rel) {
                items.push(OtherGitEntry { rel_path: rel, bytes: meta.len() });
            }
        }
    }

    items.sort();
    Presence::from_parts(items, reasons)
}

/// Returns true iff `rel` (relative to `.git/`) has its contents inspected by a dedicated hiding
/// category (objects, packs, refs, reflogs, index, worktrees, lost-found) or is a pure Git pointer.
/// Files whose contents are not read by any other category (`config`, `description`, `info/exclude`,
/// `COMMIT_EDITMSG`, `hooks/*.sample`, `worktrees/<id>/{COMMIT_EDITMSG,locked,refs/**}`, non-HEAD
/// `worktrees/<id>/logs/**`) are intentionally NOT owned here so they appear in `other_git_entries`.
fn is_owned_old_git_file(rel: &str) -> bool {
    if matches!(rel, "HEAD" | "index" | "packed-refs") {
        return true;
    }
    if let Some(pack_file) = rel.strip_prefix("objects/pack/") {
        return !pack_file.contains('/') && is_owned_pack_dir_file(pack_file);
    }
    if matches!(rel, "objects/info/packs" | "objects/info/commit-graph") || rel.starts_with("objects/info/commit-graphs/") {
        return true;
    }
    if let Some(obj_rel) = rel.strip_prefix("objects/")
        && let Some((fanout, rest)) = obj_rel.split_once('/')
        && !rest.contains('/')
        && fanout.len() == 2
        && matches!(rest.len(), 38 | 62)
        && fanout.bytes().chain(rest.bytes()).all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
    {
        return true;
    }
    if let Some(wt_rel) = rel.strip_prefix("worktrees/")
        && let Some((_wt_id, inner)) = wt_rel.split_once('/')
    {
        return matches!(inner, "HEAD" | "gitdir" | "commondir" | "index" | "logs/HEAD");
    }
    false
}

fn is_owned_pack_dir_file(name: &str) -> bool {
    if name == "multi-pack-index" || name.starts_with("multi-pack-index-") {
        return true;
    }
    let Some(rest) = name.strip_prefix("pack-") else {
        return false;
    };
    let stem = rest
        .strip_suffix(".pack")
        .or_else(|| rest.strip_suffix(".idx"))
        .or_else(|| rest.strip_suffix(".keep"))
        .or_else(|| rest.strip_suffix(".rev"))
        .or_else(|| rest.strip_suffix(".mtimes"))
        .or_else(|| rest.strip_suffix(".bitmap"));
    stem.is_some_and(|s| matches!(s.len(), 40 | 64) && s.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()))
}

pub(super) fn inspect_worktree_checkouts(
    worktrees: &[WorktreeInfo],
    targets: &Presence<PurgeTarget>,
    wt_discover_reasons: &[UnclearReason],
) -> Presence<WorktreeCheckoutEntry> {
    let mut items = Vec::new();
    let mut reasons: Vec<UnclearReason> = targets.reasons().to_vec();
    reasons.extend(wt_discover_reasons.iter().cloned());
    let target_paths: BTreeSet<String> = targets.items().iter().map(|t| t.path.clone()).collect();

    for wt in worktrees {
        let Some(co) = &wt.checkout_dir else { continue };
        match files::is_link(co) {
            Ok(true) => {
                reasons.push(UnclearReason::new(format!("worktree_checkout:{}", wt.id), "工作树目录是链接，不跟随"));
                continue;
            }
            Err(e) => {
                reasons.push(UnclearReason::new(format!("worktree_checkout:{}", wt.id), format!("无法检查工作树目录：{e}")));
                continue;
            }
            Ok(false) => {}
        }
        if matches!(fs::symlink_metadata(co), Err(e) if journal::is_absent(&e)) {
            continue;
        }
        let mut matched = Vec::new();
        for rel in &target_paths {
            let segments = match validate_rel_path(rel) {
                Ok(s) => s,
                Err(why) => {
                    reasons.push(UnclearReason::new(format!("worktree_checkout:{}:{rel}", wt.id), why));
                    continue;
                }
            };
            match check_exact_file_in_dir(co, &segments) {
                ExactPathState::Absent => {}
                ExactPathState::PresentFile => matched.push(rel.clone()),
                ExactPathState::Unclear(why) => {
                    reasons.push(UnclearReason::new(format!("worktree_checkout:{}:{rel}", wt.id), why));
                }
            }
        }
        if !matched.is_empty() {
            matched.sort();
            items.push(WorktreeCheckoutEntry { worktree_path: co.to_string_lossy().into_owned(), matched_paths: matched });
        }
    }
    items.sort();
    Presence::from_parts(items, reasons)
}

pub(super) fn inspect_writeback_history(
    project_data_dir: &Path,
    targets: &Presence<PurgeTarget>,
) -> (Presence<WritebackHistoryEntry>, Presence<LostUndo>) {
    let hist_dir = project_data_dir.join(HISTORY);
    let mut hiding_items = Vec::new();
    let mut lost_undos = Vec::new();
    let mut reasons: Vec<UnclearReason> = targets.reasons().to_vec();
    let target_paths: BTreeSet<String> = targets.items().iter().map(|t| t.path.clone()).collect();
    let mut target_blob_oids = BTreeSet::new();
    for t in targets.items() {
        for oid in &t.blob_oids {
            target_blob_oids.insert(oid.clone());
        }
    }

    match files::is_link(&hist_dir) {
        Ok(true) => {
            reasons.push(UnclearReason::new("writeback_history", "history 目录是链接，不跟随"));
            return (Presence::from_parts(Vec::new(), reasons.clone()), Presence::from_parts(Vec::new(), reasons));
        }
        Err(e) => {
            reasons.push(UnclearReason::new("writeback_history", format!("无法检查 history 目录：{e}")));
            return (Presence::from_parts(Vec::new(), reasons.clone()), Presence::from_parts(Vec::new(), reasons));
        }
        Ok(false) => {}
    }

    let rd = match fs::read_dir(&hist_dir) {
        Err(e) if journal::is_absent(&e) => {
            return (Presence::from_parts(Vec::new(), reasons.clone()), Presence::from_parts(Vec::new(), reasons));
        }
        Err(e) => {
            reasons.push(UnclearReason::new("writeback_history", format!("无法读取 history 目录：{e}")));
            return (Presence::from_parts(Vec::new(), reasons.clone()), Presence::from_parts(Vec::new(), reasons));
        }
        Ok(rd) => rd,
    };

    let mut dirs = Vec::new();
    for entry in rd {
        match entry {
            Ok(e) => dirs.push(e),
            Err(e) => reasons.push(UnclearReason::new("writeback_history", format!("枚举 history 目录失败：{e}"))),
        }
    }
    dirs.sort_by_key(|e| e.file_name());

    for entry in dirs {
        let record_id = entry.file_name().to_string_lossy().into_owned();
        let dir = entry.path();
        match fs::symlink_metadata(&dir) {
            Ok(m) if m.file_type().is_symlink() => {
                reasons.push(UnclearReason::new(format!("writeback_history:{record_id}"), "写回记录目录是链接，不跟随"));
                continue;
            }
            Ok(m) if !m.is_dir() => continue,
            Err(e) => {
                reasons.push(UnclearReason::new(format!("writeback_history:{record_id}"), format!("无法读取写回记录目录：{e}")));
                continue;
            }
            Ok(_) => {}
        }
        let rec = match journal::read(&dir) {
            Ok(j) => j,
            Err(e) => {
                reasons.push(UnclearReason::new(format!("writeback_history:{record_id}"), format!("无法读取 journal.json：{e}")));
                continue;
            }
        };
        let mut matched = BTreeSet::new();
        for op in &rec.ops {
            let path_hit = target_paths.contains(&op.path);
            let blob_hit = op.old_hash.as_ref().is_some_and(|h| target_blob_oids.contains(h))
                || op.new_hash.as_ref().is_some_and(|h| target_blob_oids.contains(h));
            if path_hit || blob_hit {
                matched.insert(op.path.clone());
            }
        }
        if !matched.is_empty() {
            let has_pre = dir.join("pre").is_dir();
            let has_new = dir.join("new").is_dir() || dir.join("post").is_dir();
            let matched_vec: Vec<String> = matched.into_iter().collect();
            hiding_items.push(WritebackHistoryEntry {
                record_id: record_id.clone(),
                created_at_ms: rec.created_at_ms,
                matched_paths: matched_vec.clone(),
                has_pre,
                has_new,
            });
            lost_undos.push(LostUndo { record_id, created_at_ms: rec.created_at_ms, matched_paths: matched_vec });
        }
    }
    hiding_items.sort();
    lost_undos.sort();
    (Presence::from_parts(hiding_items, reasons.clone()), Presence::from_parts(lost_undos, reasons))
}

pub(super) fn inspect_rescued_and_replaced(project_data_dir: &Path) -> Presence<UserBackupEntry> {
    let mut items = Vec::new();
    let mut reasons = Vec::new();

    let hist_dir = project_data_dir.join(HISTORY);
    match files::is_link(&hist_dir) {
        Ok(true) => reasons.push(UnclearReason::new("rescued", "history 目录是链接，不跟随")),
        Err(e) => reasons.push(UnclearReason::new("rescued", format!("无法检查 history 目录：{e}"))),
        Ok(false) => match fs::read_dir(&hist_dir) {
            Err(e) if journal::is_absent(&e) => {}
            Err(e) => reasons.push(UnclearReason::new("rescued", format!("无法读取 history 目录：{e}"))),
            Ok(rd) => {
                for entry in rd {
                    let entry = match entry {
                        Ok(e) => e,
                        Err(e) => {
                            reasons.push(UnclearReason::new("rescued", format!("枚举 history 失败：{e}")));
                            continue;
                        }
                    };
                    let rec_id = entry.file_name().to_string_lossy().into_owned();
                    let rescued_dir = entry.path().join("rescued");
                    collect_plain_files(
                        &rescued_dir,
                        &format!("rescued:{rec_id}"),
                        UserBackupKind::Rescued,
                        Some(&rec_id),
                        &mut items,
                        &mut reasons,
                    );
                }
            }
        },
    }

    let replaced_dir = project_data_dir.join(REPLACED);
    collect_plain_files(&replaced_dir, "replaced", UserBackupKind::Replaced, None, &mut items, &mut reasons);

    items.sort();
    Presence::from_parts(items, reasons)
}

fn collect_plain_files(
    root: &Path,
    label: &str,
    kind: UserBackupKind,
    record_id: Option<&str>,
    items: &mut Vec<UserBackupEntry>,
    reasons: &mut Vec<UnclearReason>,
) {
    match files::is_link(root) {
        Ok(true) => {
            reasons.push(UnclearReason::new(label, "目录是链接，不跟随"));
            return;
        }
        Err(e) => {
            reasons.push(UnclearReason::new(label, format!("无法检查目录：{e}")));
            return;
        }
        Ok(false) => {}
    }
    if matches!(fs::symlink_metadata(root), Err(e) if journal::is_absent(&e)) {
        return;
    }
    let mut stack = vec![(root.to_path_buf(), String::new())];
    while let Some((dir, prefix)) = stack.pop() {
        let rd = match fs::read_dir(&dir) {
            Ok(rd) => rd,
            Err(e) => {
                reasons.push(UnclearReason::new(format!("{label}:{prefix}"), format!("无法读取目录：{e}")));
                continue;
            }
        };
        for entry in rd {
            let entry = match entry {
                Ok(e) => e,
                Err(e) => {
                    reasons.push(UnclearReason::new(format!("{label}:{prefix}"), format!("枚举目录项失败：{e}")));
                    continue;
                }
            };
            let name = entry.file_name().to_string_lossy().into_owned();
            let rel = if prefix.is_empty() { name } else { format!("{prefix}/{name}") };
            let path = entry.path();
            match fs::symlink_metadata(&path) {
                Ok(m) if m.file_type().is_symlink() => {
                    reasons.push(UnclearReason::new(format!("{label}:{rel}"), "遇到符号链接，不跟随"));
                }
                Ok(m) if m.is_dir() => stack.push((path, rel)),
                Ok(_) => items.push(UserBackupEntry { kind, record_id: record_id.map(str::to_string), rel_path: rel }),
                Err(e) => reasons.push(UnclearReason::new(format!("{label}:{rel}"), format!("无法读取元数据：{e}"))),
            }
        }
    }
}
