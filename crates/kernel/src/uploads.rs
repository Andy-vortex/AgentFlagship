//! Chat attachments (packages/kernel/src/uploads): multipart uploads streamed to owner-only files
//! under `<data>/uploads/<session>/`, with the same limits, names, kinds and previews as the
//! TypeScript kernel, and the download of a stored file.

use std::path::{Path, PathBuf};

use axum::extract::{FromRequest, Multipart, Request};
use axum::http::{HeaderMap, StatusCode, header};
use serde_json::{Map, Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use crate::error::{ApiError, ApiResult};
use crate::{fsutil, util};

pub const MAX_FILE_BYTES: u64 = 25 * 1024 * 1024;
pub const MAX_FILES: usize = 10;
pub const MAX_TOTAL_BYTES: u64 = 50 * 1024 * 1024;
/// Room for part headers and plain fields on top of the file bytes.
pub const MAX_BODY_BYTES: u64 = MAX_TOTAL_BYTES + 1024 * 1024;
const MAX_PREVIEW_CHARS: usize = 2000;
const PREVIEW_READ_BYTES: u64 = 1024 * 1024;

const IMAGE_EXTENSIONS: &[&str] = &[".png", ".jpg", ".jpeg", ".webp"];
const DOCUMENT_EXTENSIONS: &[&str] = &[".md", ".markdown", ".txt", ".pdf", ".rst", ".csv", ".log"];
const CODE_EXTENSIONS: &[&str] = &[
    ".ts", ".tsx", ".js", ".jsx", ".mjs", ".cjs", ".py", ".go", ".rs", ".java", ".kt", ".swift", ".c", ".cpp", ".h", ".hpp", ".cs", ".rb",
    ".php", ".json", ".yaml", ".yml", ".toml", ".xml", ".sql", ".sh", ".zsh", ".bash", ".css", ".scss", ".html",
];
const MIME_BY_EXT: &[(&str, &str)] = &[
    (".png", "image/png"),
    (".jpg", "image/jpeg"),
    (".jpeg", "image/jpeg"),
    (".webp", "image/webp"),
    (".md", "text/markdown"),
    (".markdown", "text/markdown"),
    (".txt", "text/plain"),
    (".pdf", "application/pdf"),
    (".json", "application/json"),
    (".ts", "text/typescript"),
    (".tsx", "text/tsx"),
    (".js", "text/javascript"),
    (".jsx", "text/jsx"),
    (".py", "text/x-python"),
    (".css", "text/css"),
    (".html", "text/html"),
    (".yaml", "text/yaml"),
    (".yml", "text/yaml"),
];

fn invalid_form() -> ApiError {
    ApiError::bad_request("无效的 multipart/form-data 请求", "INVALID_FORM_DATA")
}

fn too_large(message: impl Into<String>, code: &'static str) -> ApiError {
    ApiError::new(StatusCode::PAYLOAD_TOO_LARGE, message, Some(code))
}

/// `sanitizeSegment`: anything outside `[a-zA-Z0-9._-]` becomes `_`, one per UTF-16 unit.
pub fn sanitize_segment(input: &str) -> String {
    input
        .chars()
        .flat_map(|c| {
            let keep = c.is_ascii_alphanumeric() || c == '.' || c == '_' || c == '-';
            let count = if keep { 1 } else { c.len_utf16() };
            std::iter::repeat_n(if keep { c } else { '_' }, count)
        })
        .collect()
}

fn is_separator(c: char) -> bool {
    c == '/' || (cfg!(windows) && c == '\\')
}

/// `path.basename(name)`.
fn basename(name: &str) -> &str {
    let trimmed = name.trim_end_matches(is_separator);
    trimmed.rsplit(is_separator).next().unwrap_or_default()
}

/// `path.extname(base)`: from the last dot that is not the first character.
fn extname(base: &str) -> &str {
    match base.rfind('.') {
        Some(dot) if dot > 0 => &base[dot..],
        _ => "",
    }
}

/// `encodeURIComponent`
pub fn encode_component(text: &str) -> String {
    let mut out = String::new();
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || b"-_.!~*'()".contains(&byte) {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

fn mime_for(ext: &str, provided: Option<&str>) -> String {
    match provided {
        Some(mime) if !mime.is_empty() && mime != "application/octet-stream" => mime.to_string(),
        _ => MIME_BY_EXT.iter().find(|(e, _)| *e == ext).map(|(_, m)| *m).unwrap_or("text/plain").to_string(),
    }
}

fn kind_for(ext: &str, mime: &str) -> &'static str {
    if IMAGE_EXTENSIONS.contains(&ext) || mime.starts_with("image/") {
        "image"
    } else if CODE_EXTENSIONS.contains(&ext) {
        "code"
    } else {
        "document"
    }
}

fn is_js_space(c: char) -> bool {
    matches!(
        c,
        '\t' | '\n' | '\u{b}' | '\u{c}' | '\r' | ' ' | '\u{a0}' | '\u{1680}' | '\u{2000}'
            ..='\u{200a}' | '\u{2028}' | '\u{2029}' | '\u{202f}' | '\u{205f}' | '\u{3000}' | '\u{feff}'
    )
}

/// Visible text runs of a PDF, as `extractPreviewText` finds them.
fn pdf_preview(head: &[u8], total_size: u64) -> String {
    let mut runs: Vec<String> = Vec::new();
    let mut i = 0;
    while i < head.len() {
        if head[i] != b'(' {
            i += 1;
            continue;
        }
        let mut k = i + 1;
        while k < head.len() && !b"()\\".contains(&head[k]) {
            k += 1;
        }
        let inner = k - i - 1;
        if k < head.len() && head[k] == b')' && (3..=120).contains(&inner) {
            runs.push(head[i + 1..k].iter().map(|b| *b as char).collect());
            i = k + 1;
        } else {
            i = if k < head.len() && head[k] == b'(' { k } else { i + 1 };
        }
    }
    let joined = runs.join(" ");
    let mut text = String::new();
    let mut in_space = false;
    for c in joined.chars() {
        if is_js_space(c) {
            if !in_space {
                text.push(' ');
            }
            in_space = true;
        } else {
            text.push(c);
            in_space = false;
        }
    }
    let text = text.trim_matches(is_js_space);
    if text.is_empty() {
        // toFixed(1): halves round up.
        let tenths = (total_size * 20 + 1024) / 2048;
        return format!("[PDF 文档 · {}.{} KB]", tenths / 10, tenths % 10);
    }
    crate::history::utf16_prefix(text, MAX_PREVIEW_CHARS).to_string()
}

fn preview_text(head: &[u8], ext: &str, kind: &str, total_size: u64) -> Option<String> {
    if kind == "image" {
        return None;
    }
    if ext == ".pdf" {
        return Some(pdf_preview(head, total_size));
    }
    let likely_text = !head[..head.len().min(512)].contains(&0);
    if DOCUMENT_EXTENSIONS.contains(&ext) || CODE_EXTENSIONS.contains(&ext) || likely_text {
        let text = String::from_utf8_lossy(head);
        return Some(crate::history::utf16_prefix(&text, MAX_PREVIEW_CHARS).to_string());
    }
    None
}

pub fn session_dir(data_dir: &Path, session_id: &str) -> PathBuf {
    data_dir.join("uploads").join(sanitize_segment(session_id))
}

fn ensure_session_dir(data_dir: &Path, session_id: &str) -> ApiResult<PathBuf> {
    fsutil::ensure_private_dir(&data_dir.join("uploads"))?;
    let dir = session_dir(data_dir, session_id);
    fsutil::ensure_private_dir(&dir)?;
    Ok(dir)
}

struct Staged {
    original_name: String,
    mime_type: String,
    temp: PathBuf,
    size: u64,
}

fn boundary_ok(headers: &HeaderMap) -> bool {
    let Some(value) = headers.get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()) else { return false };
    let lower = value.to_ascii_lowercase();
    let Some(rest) = lower.strip_prefix("multipart/form-data") else { return false };
    if !rest.trim_start().starts_with(';') {
        return false;
    }
    let Some(at) = lower.find("boundary=") else { return false };
    let raw = &value[at + "boundary=".len()..];
    let boundary = match raw.strip_prefix('"') {
        Some(quoted) => quoted.split('"').next().unwrap_or_default(),
        None => raw.split([';', ' ', '\t']).next().unwrap_or_default(),
    };
    !boundary.is_empty() && boundary.len() <= 200
}

async fn remove_all(staged: &[Staged]) {
    for file in staged {
        let _ = tokio::fs::remove_file(&file.temp).await;
    }
}

/// Streams every file part to a private temporary file inside the session folder, enforcing the
/// limits while the body arrives. Plain fields are skipped. On failure nothing is left behind.
async fn receive(request: Request, dir: &Path) -> ApiResult<Vec<Staged>> {
    if !boundary_ok(request.headers()) {
        return Err(invalid_form());
    }
    let declared = request.headers().get(header::CONTENT_LENGTH).and_then(|v| v.to_str().ok()).and_then(|v| v.parse::<u64>().ok());
    if declared.is_some_and(|n| n > MAX_BODY_BYTES) {
        return Err(too_large("上传内容超过 50MB 上限", "UPLOAD_TOO_LARGE"));
    }
    let mut multipart = Multipart::from_request(request, &()).await.map_err(|_| invalid_form())?;
    let mut staged: Vec<Staged> = Vec::new();
    let mut total: u64 = 0;
    let result: ApiResult<()> = async {
        loop {
            let field = match multipart.next_field().await {
                Ok(Some(field)) => field,
                Ok(None) => return Ok(()),
                Err(error) if error.status() == StatusCode::PAYLOAD_TOO_LARGE => {
                    return Err(too_large("上传内容超过 50MB 上限", "UPLOAD_TOO_LARGE"));
                }
                Err(_) => return Err(ApiError::bad_request("上传内容不完整", "INVALID_FORM_DATA")),
            };
            let Some(name) = field.file_name().map(str::to_string) else { continue };
            if staged.len() + 1 > MAX_FILES {
                return Err(too_large(format!("一次最多上传 {MAX_FILES} 个文件"), "UPLOAD_TOO_MANY_FILES"));
            }
            let mime = field.content_type().unwrap_or_default().to_string();
            let temp = dir.join(format!(".incoming-{}", util::uuid_prefix(36)));
            let mut options = std::fs::OpenOptions::new();
            options.write(true).create_new(true);
            fsutil::owner_only_create(&mut options);
            let file = options.open(&temp)?;
            staged.push(Staged { original_name: name, mime_type: mime, temp, size: 0 });
            let mut file = tokio::fs::File::from_std(file);
            let mut field = field;
            loop {
                let chunk = match field.chunk().await {
                    Ok(Some(chunk)) => chunk,
                    Ok(None) => break,
                    Err(error) if error.status() == StatusCode::PAYLOAD_TOO_LARGE => {
                        return Err(too_large("上传内容超过 50MB 上限", "UPLOAD_TOO_LARGE"));
                    }
                    Err(_) => return Err(ApiError::bad_request("上传内容不完整", "INVALID_FORM_DATA")),
                };
                let current = staged.last_mut().expect("a staged file was just added");
                current.size += chunk.len() as u64;
                total += chunk.len() as u64;
                if current.size > MAX_FILE_BYTES {
                    return Err(too_large("单个文件不能超过 25MB", "UPLOAD_FILE_TOO_LARGE"));
                }
                if total > MAX_TOTAL_BYTES {
                    return Err(too_large("本次上传的文件合计不能超过 50MB", "UPLOAD_TOO_LARGE"));
                }
                file.write_all(&chunk).await?;
            }
            file.flush().await?;
        }
    }
    .await;
    match result {
        Ok(()) => Ok(staged),
        Err(error) => {
            remove_all(&staged).await;
            Err(error)
        }
    }
}

/// Moves a staged file to its final name and describes it (`saveStagedUpload`, without the
/// database row).
async fn store(dir: &Path, session_id: &str, file: &Staged) -> ApiResult<Value> {
    let original = basename(if file.original_name.is_empty() { "upload.bin" } else { &file.original_name }).to_string();
    let ext = extname(&original).to_lowercase();
    let stem =
        if !ext.is_empty() && original != ext && original.ends_with(&ext) { &original[..original.len() - ext.len()] } else { &original };
    let mut base: String = sanitize_segment(stem).chars().take(64).collect();
    if base.is_empty() {
        base = "file".into();
    }
    let id = format!("att_{}", util::uuid_prefix(8));
    let stored = format!("{id}_{base}{ext}");
    let local = dir.join(&stored);
    tokio::fs::rename(&file.temp, &local).await?;
    let mime = mime_for(&ext, Some(&file.mime_type));
    let kind = kind_for(&ext, &mime);
    let preview = if kind == "image" {
        None
    } else {
        let mut head = Vec::new();
        tokio::fs::File::open(&local).await?.take(file.size.min(PREVIEW_READ_BYTES)).read_to_end(&mut head).await?;
        preview_text(&head, &ext, kind, file.size)
    };
    let mut attachment = Map::new();
    attachment.insert("id".into(), json!(id));
    attachment.insert("sessionId".into(), json!(session_id));
    attachment.insert("filename".into(), json!(stored));
    attachment.insert("originalName".into(), json!(original));
    attachment.insert("mimeType".into(), json!(mime));
    attachment.insert("size".into(), json!(file.size));
    attachment.insert("kind".into(), json!(kind));
    attachment.insert("localPath".into(), json!(local.to_string_lossy()));
    attachment.insert("url".into(), json!(format!("/api/uploads/{}/{}", encode_component(session_id), encode_component(&stored))));
    if let Some(preview) = preview {
        attachment.insert("previewText".into(), json!(preview));
    }
    attachment.insert("createdAt".into(), json!(util::now_ms()));
    Ok(Value::Object(attachment))
}

/// Receives the files of one upload request and returns their descriptions; the caller stores
/// the rows. An empty upload is `400 NO_FILE_UPLOADED`.
pub async fn upload(data_dir: &Path, session_id: &str, request: Request) -> ApiResult<Vec<Value>> {
    let dir = ensure_session_dir(data_dir, session_id)?;
    let staged = receive(request, &dir).await?;
    if staged.is_empty() {
        return Err(ApiError::bad_request("未接收到上传文件", "NO_FILE_UPLOADED"));
    }
    let mut saved = Vec::new();
    let mut failure = None;
    for file in &staged {
        match store(&dir, session_id, file).await {
            Ok(attachment) => saved.push(attachment),
            Err(error) => {
                failure = Some(error);
                break;
            }
        }
    }
    remove_all(&staged).await;
    match failure {
        Some(error) => Err(error),
        None => Ok(saved),
    }
}

/// `resolveUploadFilePath`: a plain file name inside the session folder, or nothing.
pub fn resolve_download(data_dir: &Path, session_id: &str, filename: &str) -> Option<(PathBuf, String)> {
    if filename.is_empty() || basename(filename) != filename || filename.contains("..") {
        return None;
    }
    let path = session_dir(data_dir, session_id).join(filename);
    if !std::fs::metadata(&path).map(|m| m.is_file()).unwrap_or(false) {
        return None;
    }
    let ext = extname(filename).to_lowercase();
    Some((path, mime_for(&ext, None)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_follow_the_typescript_rules() {
        assert_eq!(sanitize_segment("a b😀.c"), "a_b__.c");
        assert_eq!(basename("dir/note.txt"), "note.txt");
        assert_eq!(extname("note.TXT"), ".TXT");
        assert_eq!(extname(".hidden"), "");
        assert_eq!(encode_component("att_1 你.txt"), "att_1%20%E4%BD%A0.txt");
    }

    #[test]
    fn kinds_mimes_and_previews() {
        assert_eq!(kind_for(".png", "image/png"), "image");
        assert_eq!(kind_for(".rs", "text/plain"), "code");
        assert_eq!(mime_for(".md", Some("application/octet-stream")), "text/markdown");
        assert_eq!(mime_for(".bin", None), "text/plain");
        assert_eq!(preview_text(b"hello\n", ".txt", "document", 6).as_deref(), Some("hello\n"));
        assert_eq!(preview_text(b"\0\x01", ".bin", "document", 2), None);
        assert_eq!(pdf_preview(b"%PDF (Hello   World) (ab) (x(y)", 2048), "Hello World");
        assert_eq!(pdf_preview(b"%PDF", 256), "[PDF 文档 · 0.3 KB]");
    }
}
