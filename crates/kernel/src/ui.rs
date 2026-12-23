//! The built UI served from `AGENT_OFFICE_UI_DIST` (process.md "Static UI and
//! Content-Security-Policy"), with the same CSP, cache and type headers as the TypeScript kernel.

use std::path::{Component, Path, PathBuf};

use axum::body::Body;
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};

use crate::util;

pub const PREVIEW_FRAME_CSP: &str = "default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; img-src data: blob:; \
media-src data: blob:; font-src data:; connect-src 'none'; frame-src 'none'; worker-src 'none'; form-action 'none'; base-uri 'none'; \
frame-ancestors 'self'";

const MIME_TYPES: &[(&str, &str)] = &[
    ("html", "text/html; charset=utf-8"),
    ("js", "application/javascript; charset=utf-8"),
    ("mjs", "application/javascript; charset=utf-8"),
    ("css", "text/css; charset=utf-8"),
    ("svg", "image/svg+xml"),
    ("png", "image/png"),
    ("jpg", "image/jpeg"),
    ("jpeg", "image/jpeg"),
    ("webp", "image/webp"),
    ("ico", "image/x-icon"),
    ("woff", "font/woff"),
    ("woff2", "font/woff2"),
    ("json", "application/json; charset=utf-8"),
    ("glb", "model/gltf-binary"),
    ("gltf", "model/gltf+json"),
    ("bin", "application/octet-stream"),
    ("wasm", "application/wasm"),
    ("txt", "text/plain; charset=utf-8"),
];

pub struct Ui {
    root: PathBuf,
    index: PathBuf,
    preview_frame: PathBuf,
    app_csp: String,
}

/// `'sha256-…'` of every inline `<script>` without `src`, like `inlineScriptHashes`.
pub fn inline_script_hashes(html: &str) -> Vec<String> {
    let lower = html.to_ascii_lowercase();
    let mut hashes = Vec::new();
    let mut from = 0;
    while let Some(found) = lower[from..].find("<script") {
        let start = from + found;
        let after_name = start + "<script".len();
        from = after_name;
        if lower[after_name..].chars().next().is_some_and(|c| c.is_alphanumeric() || c == '_') {
            continue;
        }
        let Some(tag_end) = lower[after_name..].find('>').map(|i| after_name + i) else { break };
        let attributes = &lower[after_name..tag_end];
        let Some((body_end, close_end)) = find_script_close(&lower, tag_end + 1) else { break };
        from = close_end;
        if has_src_attribute(attributes) {
            continue;
        }
        let text = normalize_newlines(&html[tag_end + 1..body_end]);
        hashes.push(format!("'sha256-{}'", util::sha256_base64(text.as_bytes())));
    }
    hashes
}

/// The HTML input stream preprocessing step: CRLF and a lone CR become LF before tokenizing, so
/// the script text a browser hashes for CSP never holds a CR (the file may, after a CRLF checkout).
fn normalize_newlines(text: &str) -> String {
    text.replace("\r\n", "\n").replace('\r', "\n")
}

/// Position of the next `</script\s*>` from `from`: (start of the closing tag, end of it).
fn find_script_close(lower: &str, mut from: usize) -> Option<(usize, usize)> {
    loop {
        let start = from + lower[from..].find("</script")?;
        let rest = &lower[start + "</script".len()..];
        let trimmed = rest.trim_start();
        if trimmed.starts_with('>') {
            return Some((start, start + "</script".len() + (rest.len() - trimmed.len()) + 1));
        }
        from = start + 1;
    }
}

fn has_src_attribute(attributes: &str) -> bool {
    let bytes = attributes.as_bytes();
    let mut index = 0;
    while let Some(found) = attributes[index..].find("src") {
        let at = index + found;
        let boundary_before = at == 0 || !(bytes[at - 1].is_ascii_alphanumeric() || bytes[at - 1] == b'_');
        if boundary_before && attributes[at + 3..].trim_start().starts_with('=') {
            return true;
        }
        index = at + 3;
    }
    false
}

/// The page only ever talks to this kernel: `connect-src` names no outside address.
fn app_csp(index_html: &str) -> String {
    let mut script = String::from("script-src 'self'");
    for hash in inline_script_hashes(index_html) {
        script.push(' ');
        script.push_str(&hash);
    }
    [
        "default-src 'self'",
        &script,
        "style-src 'self' 'unsafe-inline'",
        "img-src 'self' data: blob:",
        "font-src 'self' data:",
        "media-src 'self' data: blob:",
        "connect-src 'self' blob: data:",
        "frame-src 'self' blob:",
        "object-src 'none'",
        "base-uri 'none'",
        "form-action 'none'",
        "frame-ancestors 'none'",
    ]
    .join("; ")
}

/// `decodeURIComponent`: `None` for a broken escape or bytes that are not UTF-8.
pub fn percent_decode(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = text.get(i + 1..i + 3)?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

fn text(status: StatusCode, body: &'static str) -> Response {
    (status, [(header::CONTENT_TYPE, "text/plain; charset=UTF-8")], body).into_response()
}

pub fn not_found() -> Response {
    text(StatusCode::NOT_FOUND, "404 Not Found")
}

impl Ui {
    /// Some when `dir` holds `index.html`; the CSP is computed once, at start.
    pub fn load(dir: &Path) -> Option<Ui> {
        let root = std::path::absolute(dir).ok()?;
        let index = root.join("index.html");
        let html = std::fs::read(&index).ok()?;
        let app_csp = app_csp(&String::from_utf8_lossy(&html));
        Some(Ui { preview_frame: root.join("preview-frame.html"), root, index, app_csp })
    }

    /// Resolves the decoded request path inside the root; `None` when it leaves the root.
    fn resolve(&self, decoded: &str) -> Option<PathBuf> {
        let relative = decoded.trim_start_matches('/');
        if relative.is_empty() {
            return Some(self.index.clone());
        }
        let mut path = self.root.clone();
        let mut depth = 0usize;
        let separators: &[char] = if cfg!(windows) { &['/', '\\'] } else { &['/'] };
        for part in relative.split(separators) {
            match part {
                "" | "." => {}
                ".." => {
                    if depth == 0 {
                        return None;
                    }
                    depth -= 1;
                    path.pop();
                }
                other => {
                    // A drive letter, a root or a prefix would leave the folder.
                    if Path::new(other).components().any(|c| !matches!(c, Component::Normal(_))) || other.contains(':') && cfg!(windows) {
                        return None;
                    }
                    depth += 1;
                    path.push(other);
                }
            }
        }
        Some(path)
    }

    pub async fn serve(&self, raw_path: &str) -> Response {
        let Some(decoded) = percent_decode(raw_path) else { return text(StatusCode::BAD_REQUEST, "Bad Request") };
        if decoded.contains('\0') {
            return text(StatusCode::BAD_REQUEST, "Bad Request");
        }
        let Some(candidate) = self.resolve(&decoded) else { return text(StatusCode::FORBIDDEN, "Forbidden") };
        let is_file = tokio::fs::metadata(&candidate).await.map(|m| m.is_file()).unwrap_or(false);
        let target = if is_file {
            candidate
        } else {
            let last = decoded.rsplit('/').next().unwrap_or_default();
            // path.posix.extname: a dot after the first character of the last segment.
            if last != ".." && last.rfind('.').is_some_and(|dot| dot > 0) {
                return not_found();
            }
            self.index.clone()
        };
        let extension = target.extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase).unwrap_or_default();
        let content_type = MIME_TYPES.iter().find(|(e, _)| *e == extension).map(|(_, t)| *t).unwrap_or("application/octet-stream");
        let cache = if extension == "html" { "no-cache, no-store, must-revalidate" } else { "public, max-age=31536000, immutable" };
        let csp = if target == self.preview_frame { PREVIEW_FRAME_CSP } else { &self.app_csp };
        match tokio::fs::read(&target).await {
            Ok(data) => Response::builder()
                .status(StatusCode::OK)
                .header(header::CONTENT_TYPE, content_type)
                .header(header::CACHE_CONTROL, cache)
                .header(header::CONTENT_SECURITY_POLICY, csp)
                .body(Body::from(data))
                .unwrap_or_else(|_| not_found()),
            Err(_) => not_found(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hashes_inline_scripts_only() {
        let html = "<html><SCRIPT>a()</script ><script src=\"/x.js\"></script><scripts>no</scripts><script type=module>b</script></html>";
        let hashes = inline_script_hashes(html);
        assert_eq!(hashes, vec![format!("'sha256-{}'", util::sha256_base64(b"a()")), format!("'sha256-{}'", util::sha256_base64(b"b"))]);
    }

    #[test]
    fn script_hashes_use_the_newlines_a_browser_sees() {
        // Audit item 27: HTML parsing turns CRLF and a lone CR into LF before the script text
        // exists, so the hash must be taken over that text, whatever line endings the file has.
        let lf = "<html>\n<script>\n  var a = 1;\n  init(a);\n</script>\n</html>\n";
        let crlf = lf.replace('\n', "\r\n");
        let cr = lf.replace('\n', "\r");
        let expected = format!("'sha256-{}'", util::sha256_base64(b"\n  var a = 1;\n  init(a);\n"));
        assert_eq!(inline_script_hashes(lf), vec![expected.clone()]);
        assert_eq!(inline_script_hashes(&crlf), vec![expected.clone()]);
        assert_eq!(inline_script_hashes(&cr), vec![expected.clone()]);
        // Mixed endings inside one script; a CRLF pair counts once, never as two newlines.
        let mixed = "<script>\r\n  var a = 1;\r  init(a);\n</script>";
        assert_eq!(inline_script_hashes(mixed), vec![expected.clone()]);
        assert_eq!(app_csp(&crlf), app_csp(lf));
        assert!(app_csp(&crlf).contains(&expected));
    }

    #[test]
    fn the_app_page_connects_only_to_its_own_origin() {
        let csp = app_csp("<html></html>");
        let connect: Vec<&str> = csp.split("; ").filter(|d| d.starts_with("connect-src")).collect();
        assert_eq!(connect, ["connect-src 'self' blob: data:"]);
    }

    #[test]
    fn decodes_like_decode_uri_component() {
        assert_eq!(percent_decode("/a%20b").as_deref(), Some("/a b"));
        assert_eq!(percent_decode("/%E4%BD%A0").as_deref(), Some("/你"));
        assert_eq!(percent_decode("/%E0%A4%A"), None);
        assert_eq!(percent_decode("/%FF"), None);
    }

    #[test]
    fn paths_stay_inside_the_folder() {
        let ui = Ui {
            root: PathBuf::from("/srv/ui"),
            index: PathBuf::from("/srv/ui/index.html"),
            preview_frame: PathBuf::new(),
            app_csp: String::new(),
        };
        assert_eq!(ui.resolve("/"), Some(PathBuf::from("/srv/ui/index.html")));
        assert_eq!(ui.resolve("/a/../b.js"), Some(PathBuf::from("/srv/ui/b.js")));
        assert_eq!(ui.resolve("/../etc/passwd"), None);
        assert_eq!(ui.resolve("/a/../../x"), None);
    }
}
