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

const MAX_EXTENSION_CHARS: usize = 16;

/// The stored name of an upload after its `att_<id>_` prefix, from the name the client gave:
/// the trailing dots and spaces Windows would trim are cut first (so the recorded name is the one
/// on disk); the extension is kept, lower-cased, only as a dot and 1 to 16 ASCII letters or
/// digits, else dropped; the rest is `sanitizeSegment`ed and cut to 64 characters, and with no
/// extension a trailing dot is cut too.
fn stored_suffix(original: &str) -> (String, String) {
    let trimmed = original.trim_end_matches(['.', ' ']);
    let raw_ext = extname(trimmed);
    let stem = &trimmed[..trimmed.len() - raw_ext.len()];
    let ext = raw_ext.to_ascii_lowercase();
    let ext_ok =
        (2..=MAX_EXTENSION_CHARS + 1).contains(&ext.len()) && ext[1..].bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit());
    let ext = if ext_ok { ext } else { String::new() };
    let mut base: String = sanitize_segment(stem).chars().take(64).collect();
    if ext.is_empty() {
        base.truncate(base.trim_end_matches('.').len());
    }
    if base.is_empty() {
        base = "file".into();
    }
    (base, ext)
}

/// The parameters of a `Content-Disposition` value, names lower-cased, split on `;` only outside
/// a quoted string; in a quoted value a backslash escapes the next character, as
/// `parsePartHeaders` unescapes it. The disposition type itself is skipped.
fn disposition_params(value: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut chars = value.chars().peekable();
    // The type (`form-data`), up to the first `;`.
    for c in chars.by_ref() {
        if c == ';' {
            break;
        }
    }
    loop {
        while chars.next_if(|c| c.is_whitespace() || *c == ';').is_some() {}
        if chars.peek().is_none() {
            return out;
        }
        let mut name = String::new();
        while let Some(c) = chars.next_if(|c| *c != '=' && *c != ';') {
            name.push(c);
        }
        let name = name.trim().to_ascii_lowercase();
        if chars.next_if_eq(&'=').is_none() {
            continue;
        }
        while chars.next_if(|c| c.is_whitespace()).is_some() {}
        let mut text = String::new();
        if chars.next_if_eq(&'"').is_some() {
            while let Some(c) = chars.next() {
                match c {
                    '"' => break,
                    '\\' => text.extend(chars.next()),
                    other => text.push(other),
                }
            }
            // Anything after the closing quote up to the next `;` is not part of the value.
            while chars.next_if(|c| *c != ';').is_some() {}
        } else {
            while let Some(c) = chars.next_if(|c| *c != ';') {
                text.push(c);
            }
            text = text.trim_end().to_string();
        }
        out.push((name, text));
    }
}

/// `%XX` decoding to bytes, `None` on a broken escape.
fn percent_decode(text: &str) -> Option<Vec<u8>> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = std::str::from_utf8(bytes.get(i + 1..i + 3)?).ok()?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    Some(out)
}

/// The file name of a part (`parsePartHeaders`), `None` for a plain field: `filename*=UTF-8''…`
/// when it decodes, else `filename`. Only a real `filename`/`filename*` parameter makes a file;
/// the words `filename=` inside another parameter's quoted value do not.
fn part_file_name(headers: &HeaderMap) -> Option<String> {
    let value = headers.get(header::CONTENT_DISPOSITION)?;
    let params = disposition_params(&String::from_utf8_lossy(value.as_bytes()));
    let first = |key: &str| params.iter().find(|(name, _)| name == key).map(|(_, v)| v.as_str());
    let extended = first("filename*").and_then(|v| {
        let (charset, rest) = v.split_once('\'')?;
        let (_language, encoded) = rest.split_once('\'')?;
        charset.eq_ignore_ascii_case("utf-8").then_some(())?;
        String::from_utf8(percent_decode(encoded)?).ok()
    });
    extended.or_else(|| first("filename").map(str::to_string))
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

/// How old an `.incoming-*` file must be before an upload sweeps it as left over.
const STALE_INCOMING: std::time::Duration = std::time::Duration::from_secs(3600);

/// Removes `.incoming-*` files older than [`STALE_INCOMING`] from a session folder: left by a
/// kernel that ended in the middle of an upload. A recent one may be an upload in progress.
fn sweep_stale_incoming(dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for entry in entries.filter_map(Result::ok) {
        if !entry.file_name().to_string_lossy().starts_with(".incoming-") {
            continue;
        }
        let stale = entry
            .metadata()
            .ok()
            .filter(std::fs::Metadata::is_file)
            .and_then(|m| m.modified().ok())
            .and_then(|t| t.elapsed().ok())
            .is_some_and(|age| age > STALE_INCOMING);
        if stale {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

/// A received file: removed from disk when dropped, unless the whole upload succeeded
/// ([`Staged::keep`]). So an error, or the handler's future dropped mid-way (a client gone, a
/// shutdown), leaves neither a temporary file nor a stored file without its row.
struct Staged {
    original_name: String,
    mime_type: String,
    /// The temporary file, and after [`store`] the stored one.
    path: PathBuf,
    size: u64,
    keep: bool,
}

impl Drop for Staged {
    fn drop(&mut self) {
        if !self.keep {
            let _ = std::fs::remove_file(&self.path);
        }
    }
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

/// After a refusal, at most this much more of the request body is read and thrown away …
const DRAIN_BYTES: u64 = 64 * 1024 * 1024;
/// … for at most this long, before the connection is closed.
const DRAIN_TIME: std::time::Duration = std::time::Duration::from_secs(10);

/// The request body behind a shared slot: multipart parsing reads it through this stream, and
/// after a refusal what is left of it is taken out and drained ([`SharedBody::drain_later`]).
#[derive(Clone)]
struct SharedBody(std::sync::Arc<std::sync::Mutex<Option<axum::body::BodyDataStream>>>);

impl SharedBody {
    fn new(body: axum::body::Body) -> SharedBody {
        SharedBody(std::sync::Arc::new(std::sync::Mutex::new(Some(body.into_data_stream()))))
    }

    /// A refused upload is answered at once while the rest of the body is read and discarded in
    /// the background, up to [`DRAIN_BYTES`] and [`DRAIN_TIME`] (a lingering close, as web servers
    /// do). A client that is still sending then reads the 413 instead of a reset connection: a
    /// socket closed with unread data sends a reset, and the client may lose the answer with it.
    /// The kernel never reads a body without bound for this: past either limit the connection is
    /// closed.
    fn drain_later(&self) {
        let Some(mut rest) = self.0.lock().unwrap_or_else(|p| p.into_inner()).take() else { return };
        tokio::spawn(async move {
            use futures_util::StreamExt;
            let _ = tokio::time::timeout(DRAIN_TIME, async {
                let mut left = DRAIN_BYTES;
                while let Some(Ok(chunk)) = rest.next().await {
                    let Some(after) = left.checked_sub(chunk.len() as u64) else { break };
                    left = after;
                }
            })
            .await;
        });
    }
}

impl futures_util::Stream for SharedBody {
    type Item = Result<axum::body::Bytes, axum::Error>;

    fn poll_next(self: std::pin::Pin<&mut Self>, cx: &mut std::task::Context<'_>) -> std::task::Poll<Option<Self::Item>> {
        use futures_util::StreamExt;
        match self.0.lock().unwrap_or_else(|p| p.into_inner()).as_mut() {
            Some(stream) => stream.poll_next_unpin(cx),
            None => std::task::Poll::Ready(None),
        }
    }
}

/// Streams every file part to a private temporary file inside the session folder, enforcing the
/// limits while the body arrives. Plain fields are skipped. On failure nothing is left behind
/// (the [`Staged`] guards remove their files) and the answer does not wait for the rest of the body.
async fn receive(request: Request, dir: &Path) -> ApiResult<Vec<Staged>> {
    let (parts, body) = request.into_parts();
    let body = SharedBody::new(body);
    let result = receive_parts(Request::from_parts(parts, axum::body::Body::from_stream(body.clone())), dir).await;
    if result.is_err() {
        body.drain_later();
    }
    result
}

async fn receive_parts(request: Request, dir: &Path) -> ApiResult<Vec<Staged>> {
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
            let Some(name) = part_file_name(field.headers()) else { continue };
            if staged.len() + 1 > MAX_FILES {
                return Err(too_large(format!("一次最多上传 {MAX_FILES} 个文件"), "UPLOAD_TOO_MANY_FILES"));
            }
            let mime = field.content_type().unwrap_or_default().to_string();
            let temp = dir.join(format!(".incoming-{}", util::uuid_prefix(36)));
            let mut options = std::fs::OpenOptions::new();
            options.write(true).create_new(true);
            fsutil::owner_only_create(&mut options);
            let file = options.open(&temp)?;
            staged.push(Staged { original_name: name, mime_type: mime, path: temp, size: 0, keep: false });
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
    result.map(|()| staged)
}

/// Moves a staged file to its final name and describes it (`saveStagedUpload`, without the
/// database row).
async fn store(dir: &Path, session_id: &str, file: &mut Staged) -> ApiResult<Value> {
    let original = basename(if file.original_name.is_empty() { "upload.bin" } else { &file.original_name }).to_string();
    let (base, ext) = stored_suffix(&original);
    let id = format!("att_{}", util::uuid_prefix(8));
    let stored = format!("{id}_{base}{ext}");
    let local = dir.join(&stored);
    tokio::fs::rename(&file.path, &local).await?;
    file.path = local.clone();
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
/// the rows. An empty upload is `400 NO_FILE_UPLOADED`. Left-over `.incoming-*` files older than
/// an hour in the session folder are swept first.
pub async fn upload(data_dir: &Path, session_id: &str, request: Request) -> ApiResult<Vec<Value>> {
    let dir = ensure_session_dir(data_dir, session_id)?;
    sweep_stale_incoming(&dir);
    let mut staged = receive(request, &dir).await?;
    if staged.is_empty() {
        return Err(ApiError::bad_request("未接收到上传文件", "NO_FILE_UPLOADED"));
    }
    let mut saved = Vec::new();
    for file in &mut staged {
        // On an error the guards remove every file of the request, stored ones included: the
        // request fails, so no row would name them.
        saved.push(store(&dir, session_id, file).await?);
    }
    for file in &mut staged {
        file.keep = true;
    }
    Ok(saved)
}

/// `resolveUploadFilePath`: a plain file name inside the session folder, or nothing. Also refused:
/// a `:` (on Windows a drive-relative path such as `D:x`, which `join` would put in place of the
/// whole folder, or an alternate data stream) and a name ending in a dot or a space (which
/// Windows trims to another name).
pub fn resolve_download(data_dir: &Path, session_id: &str, filename: &str) -> Option<(PathBuf, String)> {
    if filename.is_empty()
        || basename(filename) != filename
        || filename.contains("..")
        || filename.contains(':')
        || filename.ends_with(['.', ' '])
    {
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
    use futures_util::StreamExt;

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

    #[test]
    fn disposition_parameters_respect_quotes_and_the_extended_form() {
        let name = |value: &str| {
            let mut headers = HeaderMap::new();
            headers.insert(header::CONTENT_DISPOSITION, axum::http::HeaderValue::from_str(value).unwrap());
            part_file_name(&headers)
        };
        assert_eq!(name(r#"form-data; name="x; filename=evil""#), None);
        assert_eq!(name(r#"form-data; name="x; filename=\"evil.txt\"""#), None);
        assert_eq!(name(r#"form-data; name="x""#), None);
        assert_eq!(name("form-data"), None);
        assert_eq!(name(r#"form-data; name="file"; filename="a;b.txt""#).as_deref(), Some("a;b.txt"));
        assert_eq!(name(r#"form-data; name="file"; filename="""#).as_deref(), Some(""));
        assert_eq!(name(r#"form-data; name="file"; filename="unterminated"#).as_deref(), Some("unterminated"));
        assert_eq!(name(r#"form-data;filename=bare.txt ;name=file"#).as_deref(), Some("bare.txt"));
        assert_eq!(name(r#"form-data; filename*=UTF-8'en'%E2%82%AC.txt"#).as_deref(), Some("€.txt"));
        assert_eq!(name(r#"form-data; filename*=UTF-8''%E2%82; filename="f.txt""#).as_deref(), Some("f.txt"));
        assert_eq!(name(r#"form-data; filename*=UTF-8''%Z1; filename="f.txt""#).as_deref(), Some("f.txt"));
        assert_eq!(name(r#"form-data; filename*=noquotes; filename="f.txt""#).as_deref(), Some("f.txt"));
        assert_eq!(name(r#"form-data; filename*=UTF-8''only.txt"#).as_deref(), Some("only.txt"));
        assert_eq!(
            disposition_params(r#"form-data; name="a\\b"; x = "y" ; flag; z=1"#),
            [("name".to_string(), "a\\b".to_string()), ("x".into(), "y".into()), ("z".into(), "1".into())]
        );
    }

    #[test]
    fn stored_suffixes_keep_only_a_short_plain_extension() {
        let cases = [
            ("a.txt", "a", ".txt"),
            ("a.\u{7}", "a", ""),
            ("a.t\u{0}t", "a", ""),
            ("a.é", "a", ""),
            ("a.txt\u{202e}", "a", ""),
            ("a. txt", "a", ""),
            ("a.b.", "a", ".b"),
            ("x. . .", "x", ""),
            ("x.", "x", ""),
            ("", "file", ""),
            (" ", "file", ""),
            (".", "file", ""),
            ("a..", "a", ""),
            ("a.b.c..", "a.b", ".c"),
        ];
        for (original, base, ext) in cases {
            assert_eq!(stored_suffix(original), (base.to_string(), ext.to_string()), "{original:?}");
        }
        let long: String = "n".repeat(63) + ".." + "x".repeat(17).as_str();
        assert_eq!(stored_suffix(&long), ("n".repeat(63), String::new()), "a cut base does not end in a dot");
    }

    const BOUNDARY: &str = "XBOUNDARYx7";

    /// The bytes of a multipart body: one part per `(Content-Disposition, content)`.
    fn form_body(parts: &[(&str, &[u8])], closed: bool) -> Vec<u8> {
        let mut body = Vec::new();
        for (disposition, data) in parts {
            body.extend_from_slice(format!("--{BOUNDARY}\r\nContent-Disposition: {disposition}\r\n").as_bytes());
            body.extend_from_slice(b"Content-Type: text/plain\r\n\r\n");
            body.extend_from_slice(data);
            body.extend_from_slice(b"\r\n");
        }
        if closed {
            body.extend_from_slice(format!("--{BOUNDARY}--\r\n").as_bytes());
        }
        body
    }

    fn form(parts: &[(&str, &[u8])]) -> Request {
        let body = form_body(parts, true);
        axum::http::Request::builder()
            .method("POST")
            .uri("/api/sessions/s1/uploads")
            .header(header::CONTENT_TYPE, format!("multipart/form-data; boundary={BOUNDARY}"))
            .header(header::CONTENT_LENGTH, body.len())
            .body(axum::body::Body::from(body))
            .unwrap()
    }

    /// The names in a folder exactly as the file system lists them.
    fn listed(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> =
            std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
        names.sort();
        names
    }

    async fn upload_one(data: &Path, disposition: &str) -> ApiResult<Value> {
        upload(data, "s1", form(&[(disposition, b"hello")])).await.map(|mut saved| saved.remove(0))
    }

    /// The review's table: every stored name is clean, and the name recorded is the name on disk.
    #[tokio::test]
    async fn stored_names_and_extensions_are_cleaned_and_match_the_disk() {
        let data = util::test_dir("uploads-names");
        let long_ext = format!("a.{}", "x".repeat(300));
        let mut cases: Vec<(&str, &str, &str)> = vec![
            // (filename sent, originalName, stored name after `att_<id>`)
            ("a.txt:evil", "a.txt:evil", "_a"),
            ("a.t<x>|t", "a.t<x>|t", "_a"),
            (&long_ext, &long_ext, "_a"),
            ("a.txt. . ", "a.txt. . ", "_a.txt"),
            ("CON", "CON", "_CON"),
            ("NUL.txt", "NUL.txt", "_NUL.txt"),
            ("../../x.txt", "x.txt", "_x.txt"),
            ("Report.PDF", "Report.PDF", "_Report.pdf"),
            ("a.ABCDEFGHIJKLMNOP", "a.ABCDEFGHIJKLMNOP", "_a.abcdefghijklmnop"),
            ("a.ABCDEFGHIJKLMNOPQ", "a.ABCDEFGHIJKLMNOPQ", "_a"),
            ("a.tx t", "a.tx t", "_a"),
            ("x.", "x.", "_x"),
            ("...", "...", "_file"),
            ("a..txt", "a..txt", "_a..txt"),
            ("名字.md", "名字.md", "___.md"),
            ("archive.tar.gz", "archive.tar.gz", "_archive.tar.gz"),
            (".hidden", ".hidden", "_.hidden"),
        ];
        if cfg!(windows) {
            cases.push(("..\\..\\x.txt", "x.txt", "_x.txt"));
        }
        let folder = session_dir(&data, "s1");
        for (sent, original, tail) in cases {
            let quoted = sent.replace('\\', "\\\\").replace('"', "\\\"");
            let disposition = format!("form-data; name=\"file\"; filename=\"{quoted}\"");
            let saved = upload_one(&data, &disposition).await.unwrap_or_else(|e| panic!("{sent:?}: {:?}", e.code));
            let stored = saved["filename"].as_str().unwrap();
            assert_eq!(stored, format!("{}{tail}", saved["id"].as_str().unwrap()), "{sent:?}");
            assert_eq!(saved["originalName"], json!(original), "{sent:?}");
            assert!(listed(&folder).iter().any(|n| n == stored), "{sent:?}: {stored:?} not on disk as recorded: {:?}", listed(&folder));
            assert_eq!(saved["localPath"], json!(folder.join(stored).to_string_lossy()), "{sent:?}");
            assert!(saved["url"].as_str().unwrap().ends_with(&encode_component(stored)), "{sent:?}");
        }
        assert!(listed(&folder).iter().all(|n| !n.starts_with(".incoming-")), "{:?}", listed(&folder));
    }

    /// `name="x; filename=evil"` is a plain field whose name holds the words `filename=`.
    #[tokio::test]
    async fn the_disposition_is_parsed_with_its_quotes() {
        let data = util::test_dir("uploads-disposition");
        for plain in [
            r#"form-data; name="x; filename=evil""#,
            r#"form-data; name="x; filename=\"evil.txt\"""#,
            r#"form-data; name="filename""#,
            r#"form-data; name="x"; xfilename="evil.txt""#,
        ] {
            assert_eq!(upload_one(&data, plain).await.err().and_then(|e| e.code), Some("NO_FILE_UPLOADED"), "{plain}");
        }
        for (disposition, original) in [
            (r#"form-data; name="file"; filename="a;b.txt""#, "a;b.txt"),
            (r#"form-data; name="file"; filename="a \"q\".txt""#, "a \"q\".txt"),
            (r#"form-data; name="file"; filename=plain.txt"#, "plain.txt"),
            (r#"form-data; name=file; FILENAME = "upper.txt""#, "upper.txt"),
            ("form-data; name=\"file\"; filename=\"你好.txt\"", "你好.txt"),
            (r#"form-data; name="file"; filename*=UTF-8''%E4%BD%A0%E5%A5%BD.txt"#, "你好.txt"),
            (r#"form-data; name="file"; filename="fallback.txt"; filename*=utf-8''real%20name.txt"#, "real name.txt"),
            (r#"form-data; name="file"; filename*=utf-8''real.txt; filename="fallback.txt""#, "real.txt"),
            (r#"form-data; name="file"; filename*=utf-8''%FF%FE.txt; filename="fallback.txt""#, "fallback.txt"),
            (r#"form-data; name="file"; filename*=iso-8859-1''latin.txt; filename="fallback.txt""#, "fallback.txt"),
            (r#"form-data; name="a;filename=x"; filename="real.txt""#, "real.txt"),
        ] {
            let saved = upload_one(&data, disposition).await.unwrap_or_else(|e| panic!("{disposition}: {:?}", e.code));
            assert_eq!(saved["originalName"], json!(original), "{disposition}");
        }
    }

    /// An `.incoming-*` file older than an hour (a kernel killed mid-upload) is swept by the next
    /// upload to the same session; a recent one (an upload in progress) is left alone.
    #[tokio::test]
    async fn stale_incoming_files_are_swept_by_the_next_upload() {
        let data = util::test_dir("uploads-stale");
        let folder = ensure_session_dir(&data, "s1").unwrap();
        let stale = folder.join(".incoming-stale");
        let recent = folder.join(".incoming-recent");
        std::fs::write(&stale, "left over").unwrap();
        std::fs::write(&recent, "in progress").unwrap();
        let old = std::time::SystemTime::now() - std::time::Duration::from_secs(2 * 3600);
        std::fs::File::options().write(true).open(&stale).unwrap().set_modified(old).unwrap();
        upload_one(&data, r#"form-data; name="file"; filename="a.txt""#).await.unwrap();
        assert!(!stale.exists(), "{:?}", listed(&folder));
        assert!(recent.exists(), "{:?}", listed(&folder));
    }

    /// The handler's future dropped while a file is arriving (a client gone, a shutdown): the
    /// temporary file goes with it.
    #[tokio::test]
    async fn a_dropped_upload_leaves_no_temporary_file() {
        let data = util::test_dir("uploads-dropped");
        let folder = ensure_session_dir(&data, "s1").unwrap();
        let head = form_body(&[(r#"form-data; name="file"; filename="a.txt""#, &[b'x'; 64 * 1024])], false);
        let chunks =
            futures_util::stream::iter([Ok::<_, std::io::Error>(axum::body::Bytes::from(head))]).chain(futures_util::stream::pending());
        let request = axum::http::Request::builder()
            .method("POST")
            .header(header::CONTENT_TYPE, format!("multipart/form-data; boundary={BOUNDARY}"))
            .body(axum::body::Body::from_stream(chunks))
            .unwrap();
        let task = tokio::spawn({
            let data = data.to_path_buf();
            async move { upload(&data, "s1", request).await.map(|_| ()) }
        });
        let started = std::time::Instant::now();
        while !listed(&folder).iter().any(|n| n.starts_with(".incoming-")) {
            assert!(started.elapsed() < std::time::Duration::from_secs(20), "the upload never started");
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        task.abort();
        assert!(task.await.unwrap_err().is_cancelled());
        assert!(listed(&folder).is_empty(), "{:?}", listed(&folder));
    }

    /// A failure on a later file of the same request leaves no file of the request behind (the
    /// request answers an error, so no row records any of them).
    #[tokio::test]
    async fn a_failed_upload_leaves_no_file_behind() {
        let data = util::test_dir("uploads-failed");
        let parts: Vec<(&str, &[u8])> = vec![(r#"form-data; name="file"; filename="a.txt""#, b"fine"); MAX_FILES + 1];
        let result = upload(&data, "s1", form(&parts)).await;
        assert_eq!(result.err().and_then(|e| e.code), Some("UPLOAD_TOO_MANY_FILES"));
        assert!(listed(&session_dir(&data, "s1")).is_empty());
    }

    #[test]
    fn downloads_take_only_a_plain_name_inside_the_session_folder() {
        let data = util::test_dir("uploads-download");
        let folder = ensure_session_dir(&data, "s1").unwrap();
        std::fs::write(folder.join("att_1_a.txt"), "a").unwrap();
        assert!(resolve_download(&data, "s1", "att_1_a.txt").is_some());
        for name in ["", "..", "../x", "a/b", "a:b", "att_1_a.txt::$DATA", "att_1_a.txt.", "att_1_a.txt "] {
            assert!(resolve_download(&data, "s1", name).is_none(), "{name:?}");
        }
    }

    /// `D:Cargo.toml` joined to the session folder is a drive-relative path: it named the file in
    /// the process's current folder on that drive (here the package folder, holding Cargo.toml).
    #[cfg(windows)]
    #[test]
    fn a_drive_relative_download_name_does_not_leave_the_session_folder() {
        let data = util::test_dir("uploads-drive");
        ensure_session_dir(&data, "s1").unwrap();
        let cwd = std::env::current_dir().unwrap();
        assert!(cwd.join("Cargo.toml").is_file());
        let drive = &cwd.to_str().unwrap()[..2];
        assert!(drive.ends_with(':'), "{cwd:?}");
        assert!(resolve_download(&data, "s1", &format!("{drive}Cargo.toml")).is_none());
    }

    #[tokio::test]
    async fn an_unwritable_staging_directory_fails_only_that_upload() {
        let dir = util::test_dir("uploads-missing-staging");
        let missing = dir.join("missing");
        let err = receive(form(&[(r#"form-data; name="file"; filename="a.txt""#, b"hello")]), &missing)
            .await
            .err()
            .expect("upload to a missing staging dir must fail");
        assert_eq!(err.status, StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(err.code, Some("INTERNAL_ERROR"));
        assert!(!missing.exists(), "missing staging dir must not be created");
        assert!(listed(&dir).iter().all(|n| !n.starts_with(".incoming-")), "{:?}", listed(&dir));

        let staged = receive(form(&[(r#"form-data; name="file"; filename="a.txt""#, b"hello")]), &dir)
            .await
            .expect("a subsequent upload to an existing dir must succeed");
        assert_eq!(staged.len(), 1);
        assert_eq!(staged[0].size, 5);
    }
}
