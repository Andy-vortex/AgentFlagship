//! Read-only view of a write-back conflict file: returns both the user's current disk version and
//! the member's candidate version from the internal mirror, together with a SHA-256 `seen`
//! credential covering both full contents. Never writes any file or mutates any run record.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::io::{self, Read};
use std::path::Path;

use serde_json::{Value, json};
use sha1::Sha1;
use sha2::{Digest, Sha256};

use super::drift;
use super::journal::is_absent;
use super::mirror::out::{self, Recorded};
use super::mirror::{MirrorError, Source};
use super::publish::{AWAY, SHOWN_IN_MESSAGE, blocking, row_can_use_member, target};
use super::registry;
use super::said;
use super::scan::{CLOUD_ATTRIBUTES, Native};
use super::work;
use super::writeback::{MODE_LINK, MODE_SUBMODULE, is_in_the_way};
use crate::error::{ApiError, ApiResult};
use crate::orchestrator::git_run::is_full_sha;
use crate::orchestrator::runs;
use crate::repo;
use crate::server::Shared;
use crate::util;
use crate::workspace_files;

pub const PREVIEW_LIMIT: usize = 64 * 1024;
pub(crate) const BTN_KEEP_MINE: &str = "留我的";
const SEEN_DOMAIN: &str = "writeback-conflict-seen-v1";
const SENSITIVE_REASON: &str = "这类文件的内容不在这里显示，请在你的文件夹里打开看";
const READ_CHUNK: usize = 64 * 1024;

/// One side's content identity for the `seen` credential.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SideDigest<'a> {
    Blob(&'a str),
    Absent,
}

fn push_field(hasher: &mut Sha256, bytes: &[u8]) {
    hasher.update((bytes.len() as u64).to_le_bytes());
    hasher.update(bytes);
}

/// Pure function computing the 64-char lowercase hex SHA-256 `seen` credential for one conflict
/// file. Each segment is length-prefixed so moving bytes across adjacent fields cannot collide.
/// K2 reuses this exact function under the project lock.
pub fn compute_seen(
    session_id: &str,
    run_id: &str,
    original_sha: &str,
    candidate_sha: &str,
    path: &str,
    user: SideDigest<'_>,
    member: SideDigest<'_>,
) -> String {
    let mut hasher = Sha256::new();
    push_field(&mut hasher, SEEN_DOMAIN.as_bytes());
    push_field(&mut hasher, session_id.as_bytes());
    push_field(&mut hasher, run_id.as_bytes());
    push_field(&mut hasher, original_sha.as_bytes());
    push_field(&mut hasher, candidate_sha.as_bytes());
    push_field(&mut hasher, path.as_bytes());
    for side in [user, member] {
        match side {
            SideDigest::Blob(sha) => {
                push_field(&mut hasher, b"blob");
                push_field(&mut hasher, sha.as_bytes());
            }
            SideDigest::Absent => {
                push_field(&mut hasher, b"absent");
                push_field(&mut hasher, b"");
            }
        }
    }
    util::hex(&hasher.finalize())
}

/// Parses and strictly validates `{ "path": "<string>" }` with no extra fields.
pub fn parse_request(bytes: &[u8]) -> ApiResult<String> {
    let bad = || ApiError::bad_request("请求体必须是只包含字符串字段 path 的 JSON 对象", "INVALID_CONFLICT_CONTENT_REQUEST");
    let value: Value = serde_json::from_slice(bytes).map_err(|_| bad())?;
    let Some(obj) = value.as_object() else { return Err(bad()) };
    if obj.len() != 1 {
        return Err(bad());
    }
    let Some(path) = obj.get("path").and_then(Value::as_str) else { return Err(bad()) };
    Ok(path.to_string())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum OwnedDigest {
    Blob(String),
    Absent,
}

impl OwnedDigest {
    pub(crate) fn as_ref(&self) -> SideDigest<'_> {
        match self {
            OwnedDigest::Blob(s) => SideDigest::Blob(s),
            OwnedDigest::Absent => SideDigest::Absent,
        }
    }
}

/// One user decision for a conflict file in `action: "overwrite"`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OverwriteChoice {
    UseMember { seen: String },
    KeepMine,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OverwriteDecision {
    pub path: String,
    pub choice: OverwriteChoice,
}

fn is_seen_hex(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// Parses and validates `decisions` for `action: "overwrite"` BEFORE touching disk or lock.
/// - Missing `decisions` key (legacy UI) -> 409 `OVERWRITE_SELECTION_REQUIRED`
/// - Non-array, empty, extra fields, bad choice, missing/bad `seen` on `useMember`, or `seen` present on `keepMine`
///   -> 400 `OVERWRITE_SELECTION_INVALID`
///
/// Preserves duplicates so step 2.b can report 409 `OVERWRITE_SELECTION_MISMATCH`.
pub fn parse_overwrite_decisions(request: &Value) -> ApiResult<Vec<OverwriteDecision>> {
    let Some(raw) = request.as_object().and_then(|obj| obj.get("decisions")) else {
        return Err(ApiError::conflict("需要先逐个查看并表态冲突文件再确认，请刷新页面后重试。", Some("OVERWRITE_SELECTION_REQUIRED")));
    };
    let bad = || ApiError::bad_request("冲突表态参数无效，请重新查看后再提交。", "OVERWRITE_SELECTION_INVALID");
    let Some(items) = raw.as_array() else { return Err(bad()) };
    if items.is_empty() {
        return Err(bad());
    }
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        let Some(obj) = item.as_object() else { return Err(bad()) };
        let Some(path) = obj.get("path").and_then(Value::as_str) else { return Err(bad()) };
        let Some(choice) = obj.get("choice").and_then(Value::as_str) else { return Err(bad()) };
        let parsed = match choice {
            "useMember" => {
                if obj.len() != 3 {
                    return Err(bad());
                }
                let Some(seen) = obj.get("seen").and_then(Value::as_str).filter(|s| is_seen_hex(s)) else {
                    return Err(bad());
                };
                OverwriteChoice::UseMember { seen: seen.to_string() }
            }
            "keepMine" => {
                if obj.len() != 2 || obj.contains_key("seen") {
                    return Err(bad());
                }
                OverwriteChoice::KeepMine
            }
            _ => return Err(bad()),
        };
        out.push(OverwriteDecision { path: path.to_string(), choice: parsed });
    }
    Ok(out)
}

struct SideView {
    status: &'static str,
    size: Option<u64>,
    content: Option<String>,
    truncated: bool,
    reason: Option<String>,
    digest: Option<OwnedDigest>,
}

impl SideView {
    fn present(size: u64, content: Option<String>, truncated: bool, reason: Option<String>, blob: String) -> Self {
        Self { status: "present", size: Some(size), content, truncated, reason, digest: Some(OwnedDigest::Blob(blob)) }
    }

    fn absent(reason: impl Into<String>) -> Self {
        Self {
            status: "absent",
            size: None,
            content: None,
            truncated: false,
            reason: Some(reason.into()),
            digest: Some(OwnedDigest::Absent),
        }
    }

    fn unreadable(reason: impl Into<String>) -> Self {
        Self { status: "unreadable", size: None, content: None, truncated: false, reason: Some(reason.into()), digest: None }
    }

    fn to_json(&self) -> Value {
        json!({
            "status": self.status,
            "size": self.size,
            "content": self.content,
            "truncated": self.truncated,
            "reason": self.reason,
        })
    }
}

enum Decoded {
    Text { content: String, truncated: bool },
    Binary,
    InvalidUtf8,
}

/// Decodes at most `PREVIEW_LIMIT` bytes strictly as UTF-8 without NUL. Never lossy: when
/// truncated inside a multi-byte UTF-8 character, backs up to the preceding codepoint boundary.
fn decode_preview(raw: &[u8]) -> Decoded {
    let truncated = raw.len() > PREVIEW_LIMIT;
    let slice = if truncated { &raw[..PREVIEW_LIMIT] } else { raw };
    if slice.contains(&0) {
        return Decoded::Binary;
    }
    match std::str::from_utf8(slice) {
        Ok(s) => Decoded::Text { content: s.to_string(), truncated },
        Err(e) => {
            if truncated && e.error_len().is_none() {
                let valid = &slice[..e.valid_up_to()];
                let s = std::str::from_utf8(valid).expect("valid_up_to is valid UTF-8");
                Decoded::Text { content: s.to_string(), truncated: true }
            } else {
                Decoded::InvalidUtf8
            }
        }
    }
}

fn present_from_preview(size: u64, raw: &[u8], sensitive: bool, blob: String) -> SideView {
    if sensitive {
        return SideView::present(size, None, false, Some(SENSITIVE_REASON.into()), blob);
    }
    match decode_preview(raw) {
        Decoded::Text { content, truncated } => SideView::present(size, Some(content), truncated, None, blob),
        Decoded::Binary => SideView::present(size, None, false, Some("这是二进制文件，不能按文字显示".into()), blob),
        Decoded::InvalidUtf8 => SideView::present(size, None, false, Some("文件不是 UTF-8 编码，不能在这里按文字显示".into()), blob),
    }
}

/// Truthful Chinese explanation for an I/O error while reading `rel`, distinguishing permission
/// denial, Windows sharing/lock/delete-pending codes (32/33/303), other in-use errors, and disk
/// errors.
pub(crate) fn describe_io_error(rel: &str, err: &io::Error) -> String {
    let safe = said::name(rel);
    let code = said::number_of(err);
    if err.kind() == io::ErrorKind::PermissionDenied {
        return format!("没有权限读取“{safe}”，请检查文件或所在文件夹的权限{}", said::aside(code));
    }
    #[cfg(windows)]
    match code {
        Some(32) => {
            return format!("“{safe}”正被其他程序打开（共享冲突），请关掉用着它的程序后再试{}", said::aside(Some(32)));
        }
        Some(33) => {
            return format!("“{safe}”的内容正被其他程序锁定，请关掉用着它的程序后再试{}", said::aside(Some(33)));
        }
        Some(303) => {
            return format!("系统还没放开“{safe}”（正在等待删除完成），请稍后再试{}", said::aside(Some(303)));
        }
        _ => {}
    }
    if is_in_the_way(err) {
        return format!("“{safe}”正被其他程序占用，请关掉用着它的程序后再试{}", said::aside(code));
    }
    format!("读取“{safe}”时出错：{}", said::error(err))
}

enum OpenOutcome {
    Opened(fs::File, u64),
    Absent,
    Unreadable(String),
}

/// Verifies the user's file at `rel` without following links or triggering cloud downloads, opens
/// it via `workspace_files::try_open_regular`, and re-verifies the open handle against `real_root`.
fn open_user_regular(root: &Path, rel: &str, source: &dyn Source) -> OpenOutcome {
    let safe = said::name(rel);
    if !registry::in_place(root) {
        return OpenOutcome::Unreadable(AWAY.into());
    }
    if drift::behind_a_link(root, rel) {
        return OpenOutcome::Unreadable(format!("“{safe}”所在的路径经过了链接，不顺着链接读取"));
    }
    let path = target(root, rel);
    let meta = match fs::symlink_metadata(&path) {
        Ok(m) => m,
        Err(e) if is_absent(&e) => return OpenOutcome::Absent,
        Err(e) => return OpenOutcome::Unreadable(describe_io_error(rel, &e)),
    };
    if meta.file_type().is_symlink() {
        return OpenOutcome::Unreadable(format!("“{safe}”现在是链接，不顺着链接读取"));
    }
    if meta.is_dir() {
        return OpenOutcome::Unreadable(format!("“{safe}”现在是一个文件夹，不是普通文件"));
    }
    if !meta.is_file() {
        return OpenOutcome::Unreadable(format!("“{safe}”现在不是普通文件，无法读取"));
    }
    if source.attributes(&path, &meta) & CLOUD_ATTRIBUTES != 0 {
        return OpenOutcome::Unreadable(format!("“{safe}”目前只在云端（占位文件），为避免自动下载，没有读取"));
    }
    let (file, len) = match workspace_files::try_open_regular(&path) {
        Ok(Some(pair)) => pair,
        Ok(None) => {
            return match fs::symlink_metadata(&path) {
                Ok(m) if m.file_type().is_symlink() => OpenOutcome::Unreadable(format!("“{safe}”现在是链接，不顺着链接读取")),
                Ok(m) if m.is_dir() => OpenOutcome::Unreadable(format!("“{safe}”现在是一个文件夹，不是普通文件")),
                Err(e) if is_absent(&e) => OpenOutcome::Absent,
                _ => OpenOutcome::Unreadable(format!("“{safe}”现在不是普通文件，无法读取")),
            };
        }
        Err(e) if is_absent(&e) => return OpenOutcome::Absent,
        Err(e) => return OpenOutcome::Unreadable(describe_io_error(rel, &e)),
    };
    // Re-verify the opened handle still resolves inside `real_root` and is the same file
    // (the `open_verified` invariant, without rejecting sensitive filenames whose `seen` we still compute).
    let verified = (|| -> Option<()> {
        if drift::behind_a_link(root, rel) {
            return None;
        }
        let real_root = fs::canonicalize(root).ok()?;
        let real_path = fs::canonicalize(&path).ok()?;
        if !real_path.starts_with(&real_root) {
            return None;
        }
        let opened = same_file::Handle::from_file(file.try_clone().ok()?).ok()?;
        let named = same_file::Handle::from_path(&real_path).ok()?;
        (opened == named).then_some(())
    })();
    if verified.is_none() {
        return OpenOutcome::Unreadable(format!("“{safe}”所在的路径经过了链接或发生了变化，不顺着链接读取"));
    }
    OpenOutcome::Opened(file, len)
}

/// Result of reading the user's file in one streaming pass over a single verified handle.
pub(crate) enum UserRead {
    Present { size: u64, blob: String, preview: Vec<u8> },
    Absent,
    Unreadable(String),
}

/// Core single-handle streaming reader shared by K1 (preview + full SHA-1) and K2 (full SHA-1 only,
/// `preview_cap = 0`). Retries once if the byte count differs from the length seen at open time.
pub(crate) fn read_user_file(root: &Path, rel: &str, source: &dyn Source, preview_cap: usize) -> UserRead {
    for attempt in 0..2 {
        let (mut file, len) = match open_user_regular(root, rel, source) {
            OpenOutcome::Opened(f, l) => (f, l),
            OpenOutcome::Absent => return UserRead::Absent,
            OpenOutcome::Unreadable(why) => return UserRead::Unreadable(why),
        };
        let mut sha = Sha1::new();
        sha.update(format!("blob {len}\0"));
        let mut preview = Vec::with_capacity(preview_cap.min(usize::try_from(len).unwrap_or(preview_cap)));
        let mut buf = [0u8; READ_CHUNK];
        let mut total = 0u64;
        loop {
            match file.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    sha.update(&buf[..n]);
                    total += n as u64;
                    if preview.len() < preview_cap {
                        let take = (preview_cap - preview.len()).min(n);
                        preview.extend_from_slice(&buf[..take]);
                    }
                }
                Err(e) => return UserRead::Unreadable(describe_io_error(rel, &e)),
            }
        }
        if total == len {
            let blob = util::hex(&sha.finalize());
            return UserRead::Present { size: len, blob, preview };
        }
        if attempt == 1 {
            return UserRead::Unreadable(format!("读取“{}”的过程中文件内容发生了变化，请稍后再试", said::name(rel)));
        }
    }
    UserRead::Unreadable(format!("读取“{}”的过程中文件内容发生了变化，请稍后再试", said::name(rel)))
}

/// Computes only the full git blob SHA-1 digest of the user's file via the exact same reader K1 uses.
pub(crate) fn read_user_digest(root: &Path, rel: &str, source: &dyn Source) -> Result<Option<String>, String> {
    match read_user_file(root, rel, source, 0) {
        UserRead::Present { blob, .. } => Ok(Some(blob)),
        UserRead::Absent => Ok(None),
        UserRead::Unreadable(why) => Err(why),
    }
}

/// Reads the user's file in a single streaming pass over one handle, computing the full git blob
/// SHA-1 and capturing at most `PREVIEW_LIMIT + 1` bytes.
fn read_user_side(root: &Path, rel: &str, source: &dyn Source) -> SideView {
    let sensitive = workspace_files::is_sensitive(rel);
    let preview_cap = if sensitive { 0 } else { PREVIEW_LIMIT + 1 };
    match read_user_file(root, rel, source, preview_cap) {
        UserRead::Present { size, blob, preview } => present_from_preview(size, &preview, sensitive, blob),
        UserRead::Absent => SideView::absent("你的文件夹里现在没有这个文件"),
        UserRead::Unreadable(why) => SideView::unreadable(why),
    }
}

/// Extracts the member-side digest for `rel` from `out::changes` output. Shared by K1 and K2.
pub(crate) fn member_digest_from_changes(changes: &[Recorded], rel: &str) -> Result<OwnedDigest, String> {
    let safe = said::name(rel);
    let Some(entry) = changes.iter().find(|c| c.rel == rel) else {
        return Err(format!("成员的改动记录里找不到“{safe}”"));
    };
    let Some((mode, blob)) = &entry.after else {
        return Ok(OwnedDigest::Absent);
    };
    if *mode == MODE_LINK {
        return Err(format!("成员交回的“{safe}”是链接，不显示内容"));
    }
    if *mode == MODE_SUBMODULE {
        return Err(format!("成员交回的“{safe}”是另一个 Git 仓库，不显示内容"));
    }
    Ok(OwnedDigest::Blob(blob.clone()))
}

async fn read_member_side(mirror: &Path, original_sha: &str, candidate_sha: &str, rel: &str) -> SideView {
    let safe = said::name(rel);
    let sensitive = workspace_files::is_sensitive(rel);
    let changes = match out::changes(mirror, original_sha, candidate_sha).await {
        Ok(list) => list,
        Err(err) => return SideView::unreadable(member_error(&safe, err)),
    };
    let digest = match member_digest_from_changes(&changes, rel) {
        Ok(d) => d,
        Err(why) => return SideView::unreadable(why),
    };
    let OwnedDigest::Blob(blob) = digest else {
        return SideView::absent("成员在这一轮里删除了这个文件");
    };
    let max_bytes = if sensitive { 0 } else { PREVIEW_LIMIT + 1 };
    match out::preview_blob(mirror, &blob, max_bytes).await {
        Ok((size, preview)) => present_from_preview(size, &preview, sensitive, blob),
        Err(err) => SideView::unreadable(member_error(&safe, err)),
    }
}

/// Verified overwrite plan produced under the project lock (step 2.a–2.e).
pub struct PreparedOverwrite {
    pub(crate) hold: work::Hold,
    /// Only `useMember` files, mapped to the fresh user-side git blob SHA-1 read in step 2.d (`None` if absent).
    pub(crate) mine: BTreeMap<String, Option<String>>,
    /// Files the user chose `keepMine` for, in conflict list order.
    pub(crate) keep_mine: Vec<String>,
}

/// Acquires the project lock and runs step 2.a–2.e verification before any DB mutation or disk write.
/// Any failure rejects the entire request without touching the user's folder or the run record.
pub async fn prepare_overwrite(
    state: &Shared,
    session_id: &str,
    run_id: &str,
    workspace_key: &str,
    decisions: &[OverwriteDecision],
) -> ApiResult<PreparedOverwrite> {
    let hold = match work::hold(state, workspace_key).await {
        Ok(Some(hold)) => hold,
        Ok(None) => return Err(ApiError::conflict(format!("{AWAY}；或者它已经不是本地文件夹项目了。"), Some("RECOVERY_CONFLICT"))),
        Err(why) => return Err(ApiError::conflict(why, Some("RECOVERY_CONFLICT"))),
    };

    let rid = run_id.to_string();
    let run = state
        .db
        .call(move |conn| runs::get_run(conn, &rid))
        .await?
        .ok_or_else(|| ApiError::conflict("找不到这一轮任务记录", Some("RECOVERY_CONFLICT")))?;

    if !hold.is_of(&run) {
        return Err(ApiError::conflict(format!("{AWAY}；或者它已经不是本地文件夹项目了。"), Some("RECOVERY_CONFLICT")));
    }

    // 2.a: run's writeBack.state must still be "conflict"
    let write_back = &run["writeBack"];
    if run["targetKind"].as_str() != Some(work::LOCAL_FOLDER) || write_back["state"].as_str() != Some("conflict") {
        return Err(ApiError::conflict("这一轮当前没有等待处理的写回冲突。", Some("RECOVERY_CONFLICT")));
    }

    // 2.b: exact 1-to-1 byte-for-byte match between decision paths and current writeBack.conflicts paths.
    let Some(rows) = write_back["conflicts"].as_array() else {
        return Err(ApiError::conflict("冲突名单变了或者没表态完，请重新看一遍再提交。", Some("OVERWRITE_SELECTION_MISMATCH")));
    };
    if rows.is_empty() {
        return Err(ApiError::conflict("冲突名单变了或者没表态完，请重新看一遍再提交。", Some("OVERWRITE_SELECTION_MISMATCH")));
    }

    let mut by_path: HashMap<&str, &OverwriteDecision> = HashMap::with_capacity(decisions.len());
    for d in decisions {
        if by_path.insert(d.path.as_str(), d).is_some() {
            // Duplicate path in decisions -> 409 OVERWRITE_SELECTION_MISMATCH
            return Err(ApiError::conflict("冲突名单变了或者没表态完，请重新看一遍再提交。", Some("OVERWRITE_SELECTION_MISMATCH")));
        }
    }

    let mut row_paths: HashSet<&str> = HashSet::with_capacity(rows.len());
    let mut matched: Vec<(String, &Value, &OverwriteDecision)> = Vec::with_capacity(rows.len());
    for row in rows {
        let Some(row_path) = row["path"].as_str() else {
            return Err(ApiError::conflict("冲突名单变了或者没表态完，请重新看一遍再提交。", Some("OVERWRITE_SELECTION_MISMATCH")));
        };
        if !row_paths.insert(row_path) {
            return Err(ApiError::conflict("冲突名单变了或者没表态完，请重新看一遍再提交。", Some("OVERWRITE_SELECTION_MISMATCH")));
        }
        let Some(dec) = by_path.get(row_path).copied() else {
            return Err(ApiError::conflict("冲突名单变了或者没表态完，请重新看一遍再提交。", Some("OVERWRITE_SELECTION_MISMATCH")));
        };
        // Always take the path from the matched conflict row, never from the request string.
        matched.push((row_path.to_string(), row, dec));
    }
    if by_path.len() != row_paths.len() {
        return Err(ApiError::conflict("冲突名单变了或者没表态完，请重新看一遍再提交。", Some("OVERWRITE_SELECTION_MISMATCH")));
    }

    // 2.c: every `useMember` row must have `row_can_use_member` == true.
    for (rel, row, dec) in &matched {
        if matches!(dec.choice, OverwriteChoice::UseMember { .. }) && !row_can_use_member(write_back, row) {
            let reason = row["text"].as_str().unwrap_or_default();
            let safe = said::name(rel);
            let msg = if reason.is_empty() {
                format!("“{safe}”不能改用成员的版本，可以改选“{BTN_KEEP_MINE}”。")
            } else {
                format!("“{safe}”不能改用成员的版本：{reason}。可以改选“{BTN_KEEP_MINE}”，或处理好后再试。")
            };
            return Err(ApiError::conflict(msg, Some("OVERWRITE_NOT_ALLOWED_FOR_FILE")));
        }
    }

    // 2.d: for every `useMember`, re-read user side & member blob and verify `compute_seen`.
    let original_sha = run["originalSha"].as_str().unwrap_or_default();
    let candidate_sha = run["candidateSha"].as_str().unwrap_or_default();
    if !is_full_sha(original_sha) || !is_full_sha(candidate_sha) {
        return Err(ApiError::conflict("这一轮缺少版本记录，暂时没法核对冲突内容。", Some("RECOVERY_CONFLICT")));
    }

    let use_member_items: Vec<(String, String)> = matched
        .iter()
        .filter_map(|(rel, _, dec)| match &dec.choice {
            OverwriteChoice::UseMember { seen } => Some((rel.clone(), seen.clone())),
            OverwriteChoice::KeepMine => None,
        })
        .collect();

    let mut mine = BTreeMap::new();
    if !use_member_items.is_empty() {
        let changes = out::changes(&hold.project().mirror_path, original_sha, candidate_sha)
            .await
            .map_err(|err| ApiError::conflict(format!("没能核对成员交回的改动：{err}"), Some("OVERWRITE_SEEN_STALE")))?;
        let root = hold.project().root_path.clone();
        let rels: Vec<String> = use_member_items.iter().map(|(rel, _)| rel.clone()).collect();
        let user_reads = blocking(move || {
            rels.into_iter()
                .map(|rel| {
                    let res = read_user_digest(&root, &rel, &Native);
                    (rel, res)
                })
                .collect::<Vec<_>>()
        })
        .await
        .map_err(ApiError::internal)?;

        let mut stale: Vec<(String, Option<String>)> = Vec::new();
        for ((rel, sent_seen), (_, user_res)) in use_member_items.into_iter().zip(user_reads) {
            let user_blob = match user_res {
                Ok(b) => b,
                Err(why) => {
                    stale.push((rel, Some(why)));
                    continue;
                }
            };
            let member_digest = match member_digest_from_changes(&changes, &rel) {
                Ok(d) => d,
                Err(why) => {
                    stale.push((rel, Some(why)));
                    continue;
                }
            };
            let user_digest = match user_blob.as_deref() {
                Some(b) => SideDigest::Blob(b),
                None => SideDigest::Absent,
            };
            let expected = compute_seen(session_id, run_id, original_sha, candidate_sha, &rel, user_digest, member_digest.as_ref());
            if expected != sent_seen {
                stale.push((rel, None));
            } else {
                mine.insert(rel, user_blob);
            }
        }
        if !stale.is_empty() {
            let mut lines: Vec<String> = stale
                .iter()
                .take(SHOWN_IN_MESSAGE)
                .map(|(rel, why)| match why {
                    Some(reason) => format!("- {}（{reason}）", said::name(rel)),
                    None => format!("- {}", said::name(rel)),
                })
                .collect();
            if stale.len() > SHOWN_IN_MESSAGE {
                lines.push(format!("……一共 {} 个文件，这里只列了前 {SHOWN_IN_MESSAGE} 个。", stale.len()));
            }
            let msg = format!("以下 {} 个文件在你看过之后又变了（或暂时没法读取），请重新查看再决定：\n{}", stale.len(), lines.join("\n"));
            return Err(ApiError::conflict(msg, Some("OVERWRITE_SEEN_STALE")));
        }
    }

    // 2.e: all checks passed.
    let keep_mine: Vec<String> =
        matched.into_iter().filter_map(|(rel, _, dec)| matches!(dec.choice, OverwriteChoice::KeepMine).then_some(rel)).collect();

    Ok(PreparedOverwrite { hold, mine, keep_mine })
}

fn member_error(safe: &str, err: MirrorError) -> String {
    match err {
        MirrorError::GitSilent { silent, .. } => format!("{silent}，没能读到成员交回的“{safe}”，请再试一次"),
        other => format!("没能读到成员交回的“{safe}”：{other}"),
    }
}

/// Read-only handler logic for `POST /api/sessions/{id}/recoveries/{run_id}/conflict-content`.
pub async fn conflict_content(state: &Shared, session_id: &str, run_id: &str, req_path: &str) -> ApiResult<Value> {
    let (sid, rid) = (session_id.to_string(), run_id.to_string());
    let run = state
        .db
        .call(move |conn| {
            let Some(_) = repo::get_session(conn, &sid)? else {
                return Err(ApiError::session_not_found());
            };
            let Some(run) = runs::get_run(conn, &rid)? else {
                return Err(ApiError::not_found("找不到这一轮任务记录", Some("RUN_NOT_FOUND")));
            };
            if run["sessionId"].as_str() != Some(sid.as_str()) {
                return Err(ApiError::not_found("找不到这一轮任务记录", Some("RUN_NOT_FOUND")));
            }
            Ok(run)
        })
        .await?;

    let write_back = &run["writeBack"];
    if run["targetKind"].as_str() != Some(work::LOCAL_FOLDER) || write_back["state"].as_str() != Some("conflict") {
        return Err(ApiError::conflict("这一轮当前没有等待处理的写回冲突", Some("WRITEBACK_NOT_IN_CONFLICT")));
    }

    // Exact byte-for-byte lookup in `writeBack.conflicts`; never trim, normalize, or touch disk on miss.
    let matched = write_back["conflicts"].as_array().and_then(|rows| rows.iter().find(|row| row["path"].as_str() == Some(req_path)));
    let Some(row) = matched else {
        return Err(ApiError::not_found("这个路径不在当前的冲突名单里", Some("CONFLICT_FILE_NOT_FOUND")));
    };

    let rel = row["path"].as_str().unwrap_or_default().to_string();
    let conflict_reason = row["text"].as_str().unwrap_or_default().to_string();
    let can_use_member = row_can_use_member(write_back, row);

    let original_sha = run["originalSha"].as_str().unwrap_or_default().to_string();
    let candidate_sha = run["candidateSha"].as_str().unwrap_or_default().to_string();
    if !is_full_sha(&original_sha) || !is_full_sha(&candidate_sha) {
        return Err(ApiError::conflict("这一轮缺少版本记录，暂时没法查看冲突内容", Some("CONFLICT_CONTENT_UNAVAILABLE")));
    }

    let (project, _reading) =
        work::reading_project(state, &run).await.map_err(|why| ApiError::conflict(why, Some("CONFLICT_CONTENT_UNAVAILABLE")))?;

    let root = project.root_path.clone();
    let rel_for_user = rel.clone();
    let user = blocking(move || read_user_side(&root, &rel_for_user, &Native)).await.map_err(ApiError::internal)?;
    let member = read_member_side(&project.mirror_path, &original_sha, &candidate_sha, &rel).await;

    let (seen, seen_unavailable_reason) = if !can_use_member {
        let why = if conflict_reason.is_empty() {
            "这个文件目前不能直接改用成员的版本".to_string()
        } else {
            format!("这个文件不能直接改用成员的版本：{conflict_reason}")
        };
        (None, Some(why))
    } else {
        match (&user.digest, &member.digest) {
            (Some(u), Some(m)) => {
                (Some(compute_seen(session_id, run_id, &original_sha, &candidate_sha, &rel, u.as_ref(), m.as_ref())), None)
            }
            (None, _) => {
                (None, Some(user.reason.clone().unwrap_or_else(|| "无法读取你的文件夹里的这份文件，暂时不能改用成员的版本".into())))
            }
            (_, None) => (None, Some(member.reason.clone().unwrap_or_else(|| "无法读取成员的那份文件，暂时不能改用成员的版本".into()))),
        }
    };

    Ok(json!({
        "path": rel,
        "conflictReason": conflict_reason,
        "canUseMember": can_use_member,
        "seen": seen,
        "seenUnavailableReason": seen_unavailable_reason,
        "user": user.to_json(),
        "member": member.to_json(),
    }))
}

#[cfg(test)]
#[path = "conflict_view_tests.rs"]
mod tests;
