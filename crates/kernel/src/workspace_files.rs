//! The read-only workspace views of server.ts: `GET /api/workspace/tree`, `/file` and `/asset`.
//!
//! Path rules, the same refusals and codes as the TypeScript kernel:
//! - an absolute path, or any `..` segment (split on `/` and `\`), is `403 PATH_FORBIDDEN`;
//! - a `:` anywhere, or a segment ending in a dot or a space (names Windows reads as another
//!   file: `.env::$DATA`, `server.key.`), is `403 PATH_FORBIDDEN` on every platform;
//! - a sensitive name (`.env*`, keys, credentials, secrets) is `403 SENSITIVE_FILE_BLOCKED`, by
//!   the words of the request and again by the real name (an 8.3 short name such as `ENV~1`);
//! - the joined path must lie strictly inside the workspace root, first by its words and then by
//!   its real path with every symbolic link and junction resolved (`resolvesOutside`), else
//!   `PATH_FORBIDDEN`;
//! - the file itself must be a regular file and not a symbolic link, else `404 FILE_NOT_FOUND`.
//!   The file is opened by its real path without following a final link, and after the open the
//!   real path is resolved again and compared with the open handle, so a link swapped in after
//!   the check is not read.
//!
//! Reads are bounded: 40 KiB of a text preview, 10 MiB of an asset.

use std::fs::File;
use std::io::Read;
use std::path::{Component, Path, PathBuf};

use axum::Router;
use axum::body::Body;
use axum::extract::{Query, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use serde_json::{Value, json};
use std::collections::HashMap;

use crate::error::{ApiError, ApiResult};
use crate::orchestrator::runs;
use crate::repo;
use crate::server::Shared;

pub const PREVIEW_BYTES: u64 = 40 * 1024;
pub const ASSET_BYTES: u64 = 10 * 1024 * 1024;
const TREE_DEPTH: usize = 4;
const TREE_ENTRIES: usize = 300;
const IGNORED_TREE_NAMES: [&str; 8] = [".git", "node_modules", "dist", "build", ".next", ".turbo", ".cache", ".DS_Store"];

pub fn routes(router: Router<Shared>) -> Router<Shared> {
    router
        .route("/api/workspace/tree", get(tree_route))
        .route("/api/workspace/file", get(file_route))
        .route("/api/workspace/asset", get(asset_route))
}

/// `isSensitiveRelPath`.
pub fn is_sensitive(rel: &str) -> bool {
    let normalized = rel.replace('\\', "/").to_lowercase();
    let base = normalized.rsplit('/').next().unwrap_or_default();
    if base == ".env" || base.starts_with(".env.") {
        return true;
    }
    if base.ends_with(".pem") || base.ends_with(".key") || base.ends_with(".p12") {
        return true;
    }
    base.contains("credentials")
        || base.contains("id_rsa")
        || base.contains("id_ed25519")
        || (base.contains("secret") && !base.ends_with(".md") && !base.ends_with(".ts"))
}

/// `buildWorkspaceTree`: directories first, then by name; symbolic links, ignored and sensitive
/// names left out; at most `max_entries` entries counted and `max_depth` levels.
pub fn tree(root: &Path, max_depth: usize, max_entries: usize) -> Vec<Value> {
    if !root.exists() {
        return Vec::new();
    }
    let mut counter = 0;
    walk(root, "", 1, max_depth, max_entries, &mut counter)
}

fn walk(dir: &Path, prefix: &str, depth: usize, max_depth: usize, max_entries: usize, counter: &mut usize) -> Vec<Value> {
    if depth > max_depth || *counter >= max_entries {
        return Vec::new();
    }
    let Ok(read) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut entries: Vec<(String, std::fs::FileType)> = read
        .filter_map(Result::ok)
        .filter_map(|e| Some((e.file_name().to_string_lossy().into_owned(), e.file_type().ok()?)))
        .filter(|(name, kind)| !IGNORED_TREE_NAMES.contains(&name.as_str()) && !kind.is_symlink())
        .collect();
    entries.sort_by(|(a, ka), (b, kb)| kb.is_dir().cmp(&ka.is_dir()).then_with(|| crate::util::locale_order(a, b)));
    let mut out = Vec::new();
    for (name, kind) in entries {
        if *counter >= max_entries {
            break;
        }
        let rel = if prefix.is_empty() { name.clone() } else { format!("{prefix}/{name}") };
        if is_sensitive(&rel) {
            continue;
        }
        *counter += 1;
        if kind.is_dir() {
            let children = walk(&dir.join(&name), &rel, depth + 1, max_depth, max_entries, counter);
            out.push(json!({"name": name, "path": rel, "type": "dir", "children": children}));
        } else if kind.is_file() {
            out.push(json!({"name": name, "path": rel, "type": "file"}));
        }
    }
    out
}

fn forbidden() -> ApiError {
    ApiError::new(StatusCode::FORBIDDEN, "禁止越权访问工作区之外的路径", Some("PATH_FORBIDDEN"))
}

fn sensitive_blocked() -> ApiError {
    ApiError::new(StatusCode::FORBIDDEN, "安全策略禁止读取敏感配置文件", Some("SENSITIVE_FILE_BLOCKED"))
}

/// Path words that Windows reads as another name than they spell: a `:` (an alternate data
/// stream such as `.env::$DATA`, or a drive) and a segment ending in a dot or a space, which
/// Windows trims (`server.key.` opens `server.key`). Refused on every platform: a workspace file
/// has no business being named so. `.` and `..` segments are left to the other checks.
pub fn has_alias_syntax(rel: &str) -> bool {
    rel.contains(':') || rel.split(['/', '\\']).any(|part| part != "." && part != ".." && (part.ends_with('.') || part.ends_with(' ')))
}

/// The checks every path query goes through before the root is known.
pub fn check_relative(rel: &str) -> ApiResult<()> {
    let absolute = rel.starts_with('/') || rel.starts_with('\\') || Path::new(rel).is_absolute() || has_prefix(rel);
    if absolute || rel.split(['/', '\\']).any(|part| part == "..") || has_alias_syntax(rel) {
        return Err(forbidden());
    }
    if is_sensitive(rel) {
        return Err(sensitive_blocked());
    }
    Ok(())
}

/// The checks on a real path (every link resolved, an 8.3 short name expanded): it lies inside
/// the real root, and its name there is not a sensitive one.
pub fn check_real(real_root: &Path, real: &Path) -> ApiResult<()> {
    let Ok(rest) = real.strip_prefix(real_root) else { return Err(forbidden()) };
    if is_sensitive(&rest.to_string_lossy()) {
        return Err(sensitive_blocked());
    }
    Ok(())
}

/// A Windows drive or UNC prefix (`C:`, `\\server`), which `path.isAbsolute` partly accepts.
fn has_prefix(rel: &str) -> bool {
    matches!(Path::new(rel).components().next(), Some(Component::Prefix(_)))
}

/// Lexical `path.resolve(root, rel)` for a `rel` without `..`.
fn join(root: &Path, rel: &str) -> PathBuf {
    let mut out = root.to_path_buf();
    for part in rel.split(['/', std::path::MAIN_SEPARATOR]) {
        if !part.is_empty() && part != "." {
            out.push(part);
        }
    }
    out
}

/// A path the workspace views may read, as [`inside`] resolved it.
#[derive(Debug, Clone)]
pub struct Target {
    /// The path as the request words it, joined to the root: its last name must itself be a
    /// regular file, not a link.
    lexical: PathBuf,
    /// The real path when the target exists; the read goes through it.
    real: Option<PathBuf>,
    real_root: PathBuf,
}

/// The target inside `root`, refused when it is the root itself, lies outside by its words, or
/// resolves outside through a symbolic link or junction anywhere on the way (`resolvesOutside`),
/// and refused as sensitive when its real name is (an 8.3 short name such as `ENV~1` for `.env`).
pub fn inside(root: &Path, rel: &str) -> ApiResult<Target> {
    check_relative(rel)?;
    let root = std::path::absolute(root).unwrap_or_else(|_| root.to_path_buf());
    let target = join(&root, rel);
    if target == root || !target.starts_with(&root) {
        return Err(forbidden());
    }
    let real_root = std::fs::canonicalize(&root).unwrap_or_else(|_| root.clone());
    let real = match std::fs::canonicalize(&target) {
        Ok(real) => {
            check_real(&real_root, &real)?;
            Some(real)
        }
        Err(_) => None,
    };
    Ok(Target { lexical: target, real, real_root })
}

/// Opens the target: its last name as asked must be a regular file and not a link, and the file
/// is opened by its real path and confirmed on the open handle ([`open_verified`]).
pub fn open_target(target: &Target) -> Option<(File, u64)> {
    let real = target.real.as_deref()?;
    let asked = std::fs::symlink_metadata(&target.lexical).ok()?;
    if asked.file_type().is_symlink() || !asked.is_file() {
        return None;
    }
    open_verified(&target.real_root, real)
}

/// Opens an already resolved real path and checks again after the open, so a directory on the
/// way swapped for a link or junction between the check and the open is not followed out: the
/// path must still resolve to itself, inside the real root and not sensitive, and the open
/// handle must be the very file that path names now (same volume and file index, or device and
/// inode). A hard link is not refused (accepted risk: whoever can make one already has the
/// user's rights).
pub fn open_verified(real_root: &Path, real: &Path) -> Option<(File, u64)> {
    let (file, len) = open_regular(real)?;
    let again = std::fs::canonicalize(real).ok()?;
    if again != real || check_real(real_root, &again).is_err() {
        return None;
    }
    let opened = same_file::Handle::from_file(file.try_clone().ok()?).ok()?;
    let named = same_file::Handle::from_path(&again).ok()?;
    (opened == named).then_some((file, len))
}

/// Opens a regular file without following a final symbolic link; `None` when it is not one.
pub fn open_regular(path: &Path) -> Option<(File, u64)> {
    try_open_regular(path).ok().flatten()
}

/// [`open_regular`], with the reason when what is there cannot be looked at or opened.
pub fn try_open_regular(path: &Path) -> std::io::Result<Option<(File, u64)>> {
    let link = std::fs::symlink_metadata(path)?;
    if link.file_type().is_symlink() || !link.is_file() {
        return Ok(None);
    }
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(nix::fcntl::OFlag::O_NOFOLLOW.bits());
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let file = options.open(path)?;
    let meta = file.metadata()?;
    Ok((meta.is_file() && !meta.file_type().is_symlink()).then_some((file, meta.len())))
}

pub enum Preview {
    Missing,
    NotRegular,
    Text { content: String, truncated: bool },
}

/// The first 40 KiB of a regular file, decoded leniently like `Buffer.toString('utf8')`.
pub fn preview(target: &Target) -> Preview {
    if std::fs::symlink_metadata(&target.lexical).is_err() {
        return Preview::Missing;
    }
    let Some((file, _)) = open_target(target) else { return Preview::NotRegular };
    let mut buf = Vec::new();
    if file.take(PREVIEW_BYTES + 1).read_to_end(&mut buf).is_err() {
        return Preview::Missing;
    }
    let truncated = buf.len() as u64 > PREVIEW_BYTES;
    buf.truncate(PREVIEW_BYTES as usize);
    Preview::Text { content: String::from_utf8_lossy(&buf).into_owned(), truncated }
}

/// `WORKSPACE_ASSET_MIME_BY_EXT`.
pub fn asset_type(rel: &str) -> Option<&'static str> {
    let base = rel.rsplit(['/', '\\']).next().unwrap_or_default();
    // `path.extname`: the last dot, not a leading one.
    let ext = base.get(1..).and_then(|rest| rest.rfind('.').map(|i| rest[i..].to_lowercase()))?;
    Some(match ext.as_str() {
        ".png" => "image/png",
        ".jpg" | ".jpeg" => "image/jpeg",
        ".webp" => "image/webp",
        ".gif" => "image/gif",
        ".bmp" => "image/bmp",
        ".avif" => "image/avif",
        ".svg" => "image/svg+xml",
        ".html" | ".htm" => "text/html; charset=utf-8",
        ".pdf" => "application/pdf",
        _ => return None,
    })
}

pub enum Asset {
    Missing,
    TooLarge,
    Bytes(Vec<u8>),
}

pub fn read_asset(target: &Target) -> Asset {
    let Some((file, len)) = open_target(target) else { return Asset::Missing };
    if len > ASSET_BYTES {
        return Asset::TooLarge;
    }
    let mut buf = Vec::new();
    match file.take(ASSET_BYTES + 1).read_to_end(&mut buf) {
        Ok(_) if buf.len() as u64 <= ASSET_BYTES => Asset::Bytes(buf),
        Ok(_) => Asset::TooLarge,
        Err(_) => Asset::Missing,
    }
}

/// `resolveWorkspaceRootForQuery`: the thread's worktree when it still exists, else its session's
/// project; the session's project; the first session's; the kernel's default project.
pub async fn root_for(state: &Shared, session: Option<String>, thread: Option<String>) -> ApiResult<(String, Value)> {
    let fallback = state.workspace.clone();
    state
        .db
        .call(move |conn| {
            if let Some(thread) = thread.filter(|t| !t.is_empty())
                && let Some(t) = runs::get_thread(conn, &thread)?
            {
                let session = repo::get_session(conn, t["sessionId"].as_str().unwrap_or_default())?;
                let worktree = t["worktreePath"].as_str().filter(|p| !p.is_empty() && Path::new(p).exists());
                let root = match worktree {
                    Some(w) => w.to_string(),
                    None => session
                        .as_ref()
                        .and_then(|s| s["workspacePath"].as_str())
                        .filter(|p| !p.is_empty())
                        .unwrap_or(&fallback)
                        .to_string(),
                };
                let changed = t["receipt"]["files"].as_array().cloned().unwrap_or_default();
                return Ok((root, Value::Array(changed)));
            }
            if let Some(id) = session.filter(|s| !s.is_empty())
                && let Some(s) = repo::get_session(conn, &id)?
                && let Some(path) = s["workspacePath"].as_str().filter(|p| !p.is_empty())
            {
                return Ok((path.to_string(), json!([])));
            }
            let first = repo::list_sessions(conn)?.into_iter().next();
            let root = first.as_ref().and_then(|s| s["workspacePath"].as_str()).filter(|p| !p.is_empty()).unwrap_or(&fallback).to_string();
            Ok((root, json!([])))
        })
        .await
}

type Params = Query<HashMap<String, String>>;

async fn tree_route(State(state): State<Shared>, Query(q): Params) -> ApiResult<Response> {
    let (root, changed) = root_for(&state, q.get("sessionId").cloned(), q.get("threadId").cloned()).await?;
    let path = PathBuf::from(&root);
    let nodes =
        tokio::task::spawn_blocking(move || tree(&path, TREE_DEPTH, TREE_ENTRIES)).await.map_err(|e| ApiError::internal(e.to_string()))?;
    Ok(axum::Json(json!({"rootPath": root, "nodes": nodes, "changedFiles": changed})).into_response())
}

fn not_found(message: &str) -> ApiError {
    ApiError::not_found(message, Some("FILE_NOT_FOUND"))
}

fn missing_path() -> ApiError {
    ApiError::bad_request("缺少文件路径参数 path", "MISSING_PATH")
}

async fn file_route(State(state): State<Shared>, Query(q): Params) -> ApiResult<Response> {
    let rel = q.get("path").map(|p| p.trim().to_string()).unwrap_or_default();
    if rel.is_empty() {
        return Err(missing_path());
    }
    check_relative(&rel)?;
    let (root, _) = root_for(&state, q.get("sessionId").cloned(), q.get("threadId").cloned()).await?;
    let target = inside(Path::new(&root), &rel)?;
    let result = tokio::task::spawn_blocking(move || preview(&target)).await.map_err(|e| ApiError::internal(e.to_string()))?;
    match result {
        Preview::Missing => Err(not_found("文件不存在或无法读取")),
        Preview::NotRegular => Err(not_found("目标文件不存在或不可预览")),
        Preview::Text { content, truncated } => {
            Ok(axum::Json(json!({"path": rel.replace('\\', "/"), "content": content, "truncated": truncated})).into_response())
        }
    }
}

async fn asset_route(State(state): State<Shared>, Query(q): Params) -> ApiResult<Response> {
    let rel = q.get("path").map(|p| p.trim().to_string()).unwrap_or_default();
    if rel.is_empty() {
        return Err(missing_path());
    }
    check_relative(&rel)?;
    let Some(mime) = asset_type(&rel) else {
        return Err(ApiError::new(StatusCode::FORBIDDEN, "仅允许预览图片、SVG、HTML 或 PDF 资产文件", Some("UNSUPPORTED_ASSET_TYPE")));
    };
    let (root, _) = root_for(&state, q.get("sessionId").cloned(), q.get("threadId").cloned()).await?;
    let target = inside(Path::new(&root), &rel)?;
    let not_regular = {
        let asked = target.lexical.clone();
        move || std::fs::symlink_metadata(&asked).map(|m| m.file_type().is_symlink() || !m.is_file()).ok()
    };
    let (kind, asset) =
        tokio::task::spawn_blocking(move || (not_regular(), read_asset(&target))).await.map_err(|e| ApiError::internal(e.to_string()))?;
    match (kind, asset) {
        (None, _) => Err(not_found("资产文件不存在或无法读取")),
        (Some(true), _) => Err(not_found("目标资产不存在或不可访问")),
        (_, Asset::TooLarge) => Err(ApiError::new(StatusCode::FORBIDDEN, "资产文件超过 10MB 预览上限", Some("FILE_TOO_LARGE"))),
        (_, Asset::Missing) => Err(not_found("资产文件不存在或无法读取")),
        (_, Asset::Bytes(data)) => Ok((
            [
                (header::CONTENT_TYPE, mime.to_string()),
                (header::CONTENT_LENGTH, data.len().to_string()),
                (header::X_CONTENT_TYPE_OPTIONS, "nosniff".to_string()),
                (header::CACHE_CONTROL, "private, max-age=60".to_string()),
            ],
            Body::from(data),
        )
            .into_response()),
    }
}

#[cfg(test)]
#[path = "workspace_files_tests.rs"]
mod tests;
