//! The code index (indexer/repo-indexer.ts): symbols, line ranges and import edges of a project's
//! source files, kept in the shared `repo_*` tables so both kernels read each other's index.
//!
//! A build runs off the async threads: the walk, the reads and the parsing on the blocking pool
//! (parsing on up to four threads), the writes in short transactions on the database thread
//! ([`write`]). Only one build runs per project at a time, over all processes that share the data
//! folder; a second request waits for it and then, unless forced, is answered from the fresh index.
//! A build stops between files, and between two transactions, when the kernel shuts down.
//!
//! Differences from the TypeScript kernel, all listed in the README:
//! - `.gitignore` files inside the project (and `.git/info/exclude`) are honoured, using the
//!   `ignore` crate's matcher; the TypeScript kernel indexes ignored files too.
//! - TypeScript and JavaScript are read by a declaration scanner ([`js`]) instead of the
//!   TypeScript compiler.
//! - When the 1 500-file limit is reached the answer cannot say so (the contract has no field
//!   for it); the kernel log does, and open-questions.md records it.

pub mod blueprint;
mod generic;
mod js;
mod lex;
pub mod pack;
pub mod query;
pub mod routes;
pub mod store;
pub mod write;

use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ignore::gitignore::{Gitignore, GitignoreBuilder};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::error::{ApiError, ApiResult};
use crate::server::Shared;

pub const MAX_INDEXABLE_FILE_BYTES: u64 = 512 * 1024;
pub const MAX_INDEXED_FILES: usize = 1500;
const INDEX_COOLDOWN_MS: i64 = 15_000;
pub const MAX_SIGNATURE_CHARS: usize = 150;
const PARSE_THREADS: usize = 4;

const IGNORED_DIRS: [&str; 16] = [
    ".git",
    "node_modules",
    "dist",
    "build",
    ".next",
    ".nuxt",
    ".turbo",
    ".cache",
    ".venv",
    "venv",
    "__pycache__",
    "target",
    "coverage",
    "out",
    ".agenthub",
    ".DS_Store",
];

#[derive(Debug, Clone, PartialEq)]
pub struct Symbol {
    pub name: String,
    pub qualified_name: String,
    pub kind: String,
    pub signature: String,
    pub start_line: i64,
    pub end_line: i64,
    pub exported: bool,
    pub doc_summary: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Edge {
    pub specifier: String,
    pub names: Vec<String>,
    pub kind: &'static str,
}

/// `normalizeCompactText`: whitespace runs collapsed to one space, trimmed, and cut to `max`
/// UTF-16 units with `...`.
pub fn compact(text: &str, max: usize) -> String {
    let mut out = String::with_capacity(text.len());
    let mut space = false;
    for c in text.chars() {
        if c.is_whitespace() || c == '\u{feff}' {
            space = true;
        } else {
            if space && !out.is_empty() {
                out.push(' ');
            }
            space = false;
            out.push(c);
        }
    }
    if out.encode_utf16().count() <= max {
        return out;
    }
    let mut cut = String::new();
    let mut units = 0;
    for c in out.chars() {
        units += c.len_utf16();
        if units > max.saturating_sub(3) {
            break;
        }
        cut.push(c);
    }
    cut + "..."
}

/// A JavaScript string's `length` (UTF-16 units).
pub fn ulen(text: &str) -> usize {
    text.encode_utf16().count()
}

/// `text.slice(0, n)` on whole characters.
pub fn uprefix(text: &str, n: usize) -> &str {
    crate::history::utf16_prefix(text, n)
}

/// `content.split(/\r?\n/)`.
pub fn split_lines(content: &str) -> Vec<&str> {
    content.split('\n').map(|l| l.strip_suffix('\r').unwrap_or(l)).collect()
}

/// `path.extname(name).toLowerCase()`: the last dot of the base name, not a leading one.
pub fn extension(name: &str) -> String {
    let base = name.rsplit('/').next().unwrap_or(name);
    base.get(1..).and_then(|rest| rest.rfind('.').map(|i| rest[i..].to_lowercase())).unwrap_or_default()
}

fn language_of(ext: &str) -> Option<&'static str> {
    Some(match ext {
        ".ts" | ".mts" | ".cts" => "typescript",
        ".tsx" => "tsx",
        ".js" | ".mjs" | ".cjs" => "javascript",
        ".jsx" => "jsx",
        ".py" => "python",
        ".go" => "go",
        ".rs" => "rust",
        ".java" => "java",
        _ => return None,
    })
}

fn is_script(ext: &str) -> bool {
    matches!(ext, ".ts" | ".tsx" | ".mts" | ".cts" | ".js" | ".jsx" | ".mjs" | ".cjs")
}

/// `path.posix.normalize` for a relative path.
fn normalize_posix(path: &str) -> String {
    let mut parts: Vec<&str> = Vec::new();
    for seg in path.split('/') {
        match seg {
            "" | "." => {}
            ".." if parts.last().is_some_and(|p| *p != "..") => {
                parts.pop();
            }
            _ => parts.push(seg),
        }
    }
    let mut out = parts.join("/");
    if out.is_empty() {
        out = ".".into();
    }
    if path.ends_with('/') && !out.ends_with('/') {
        out.push('/');
    }
    out
}

/// `resolveRelativeImport`: a relative specifier resolved against the known files, trying the
/// TypeScript extension swaps and index files.
pub fn resolve_import(source: &str, spec: &str, known: &HashSet<String>) -> Option<String> {
    if !spec.starts_with('.') {
        return None;
    }
    let dir = match source.rfind('/') {
        Some(i) => &source[..i],
        None => ".",
    };
    let raw = normalize_posix(&format!("{dir}/{spec}"));
    let ext = extension(&raw);
    let stem = &raw[..raw.len() - ext.len()];
    let mut candidates = vec![raw.clone()];
    if matches!(ext.as_str(), ".js" | ".jsx" | ".mjs" | ".cjs") {
        for e in [".ts", ".tsx", ".mts", ".cts", ".js", ".jsx"] {
            candidates.push(format!("{stem}{e}"));
        }
    } else if ext.is_empty() {
        for e in [".ts", ".tsx", ".mts", ".js", ".jsx", ".py", ".go", "/index.ts", "/index.tsx", "/index.js"] {
            candidates.push(format!("{raw}{e}"));
        }
    }
    candidates.into_iter().find(|c| known.contains(c))
}

pub fn sha256_hex(text: &str) -> String {
    crate::util::hex(&Sha256::digest(text.as_bytes()))
}

/// `isMinifiedOrGenerated`: the first five lines average more than 500 characters.
fn minified(content: &str) -> bool {
    let sample: Vec<&str> = split_lines(content).into_iter().take(5).collect();
    let total: usize = sample.iter().map(|l| l.encode_utf16().count()).sum();
    !sample.is_empty() && total as f64 / sample.len() as f64 > 500.0
}

pub struct Candidate {
    pub rel_path: String,
    pub abs_path: PathBuf,
    pub language: &'static str,
    pub size_bytes: i64,
    pub mtime_ms: i64,
}

fn mtime_ms(meta: &std::fs::Metadata) -> i64 {
    meta.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_millis() as i64)
}

/// The `.gitignore` of a directory, read only when it is a regular file.
fn gitignore_in(dir: &Path, root: &Path) -> Option<Gitignore> {
    let mut builder = GitignoreBuilder::new(dir);
    let mut found = false;
    let mut files = vec![dir.join(".gitignore")];
    if dir == root {
        files.push(root.join(".git").join("info").join("exclude"));
    }
    for file in files {
        if std::fs::symlink_metadata(&file).is_ok_and(|m| m.is_file() && m.len() <= 1024 * 1024) {
            found = true;
            builder.add(file);
        }
    }
    found.then(|| builder.build().ok()).flatten()
}

fn ignored(chain: &[Arc<Gitignore>], path: &Path, is_dir: bool) -> bool {
    for gi in chain.iter().rev() {
        let m = gi.matched(path, is_dir);
        if m.is_ignore() {
            return true;
        }
        if m.is_whitelist() {
            return false;
        }
    }
    false
}

pub struct Walk {
    pub files: Vec<Candidate>,
    /// The file limit was reached before the walk ended.
    pub truncated: bool,
}

/// `collectCandidateFiles`: a depth-first walk in the TypeScript kernel's order, skipping
/// ignored folders, symbolic links, sensitive names, files over 512 KiB and what `.gitignore`
/// excludes, up to 1 500 files.
pub fn collect(root: &Path, cancel: &AtomicBool) -> Walk {
    let mut files = Vec::new();
    let mut stack: Vec<(PathBuf, Vec<Arc<Gitignore>>)> = vec![(root.to_path_buf(), Vec::new())];
    let mut truncated = false;
    while let Some((dir, mut chain)) = stack.pop() {
        if files.len() >= MAX_INDEXED_FILES {
            truncated = true;
            break;
        }
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        let Ok(read) = std::fs::read_dir(&dir) else { continue };
        if let Some(gi) = gitignore_in(&dir, root) {
            chain.push(Arc::new(gi));
        }
        let mut entries: Vec<(String, std::fs::FileType)> =
            read.filter_map(Result::ok).filter_map(|e| Some((e.file_name().to_string_lossy().into_owned(), e.file_type().ok()?))).collect();
        entries.sort_by(|a, b| crate::util::locale_order(&a.0, &b.0));
        for (i, (name, kind)) in entries.iter().enumerate() {
            if files.len() >= MAX_INDEXED_FILES {
                truncated = truncated || i < entries.len();
                break;
            }
            if IGNORED_DIRS.contains(&name.as_str()) || kind.is_symlink() {
                continue;
            }
            let abs = dir.join(name);
            if ignored(&chain, &abs, kind.is_dir()) {
                continue;
            }
            if kind.is_dir() {
                stack.push((abs, chain.clone()));
                continue;
            }
            if !kind.is_file() {
                continue;
            }
            let ext = extension(name);
            let Some(language) = language_of(&ext) else { continue };
            let Ok(rel) = abs.strip_prefix(root) else { continue };
            let rel = rel.to_string_lossy().replace('\\', "/");
            if rel.is_empty() || crate::workspace_files::is_sensitive(&rel) {
                continue;
            }
            let Ok(meta) = std::fs::metadata(&abs) else { continue };
            if !meta.is_file() || meta.len() > MAX_INDEXABLE_FILE_BYTES {
                continue;
            }
            files.push(Candidate { rel_path: rel, abs_path: abs, language, size_bytes: meta.len() as i64, mtime_ms: mtime_ms(&meta) });
        }
    }
    if !stack.is_empty() && files.len() >= MAX_INDEXED_FILES {
        truncated = true;
    }
    Walk { files, truncated }
}

/// Reads a candidate (never through a symbolic link), up to the size limit.
fn read(path: &Path) -> Option<String> {
    let (file, _) = crate::workspace_files::open_regular(path)?;
    let mut buf = Vec::new();
    file.take(MAX_INDEXABLE_FILE_BYTES + 1).read_to_end(&mut buf).ok()?;
    Some(String::from_utf8_lossy(&buf).into_owned())
}

/// The symbols and edges of one file's content.
pub fn parse_file(rel_path: &str, content: &str, language: &str) -> (Vec<Symbol>, Vec<Edge>) {
    let ext = extension(rel_path);
    if is_script(&ext) {
        // As the TypeScript compiler's script kinds: JSX in `.tsx` and every JavaScript file.
        let parsed = js::parse(content, !matches!(ext.as_str(), ".ts" | ".mts" | ".cts"));
        (parsed.symbols, parsed.edges)
    } else {
        generic::parse(content, language)
    }
}

enum Outcome {
    Skipped,
    Unreadable,
    Change(Box<write::Change>),
}

fn examine(c: &Candidate, prev: Option<&store::FileRec>, force: bool, now: i64) -> Outcome {
    if !force && prev.is_some_and(|p| p.mtime_ms == c.mtime_ms) {
        return Outcome::Skipped;
    }
    let Some(content) = read(&c.abs_path) else { return Outcome::Unreadable };
    if minified(&content) {
        return Outcome::Unreadable;
    }
    let hash = sha256_hex(&content);
    if !force && prev.is_some_and(|p| p.content_hash == hash) {
        return Outcome::Change(Box::new(write::Change::Touch { rel_path: c.rel_path.clone(), mtime_ms: c.mtime_ms }));
    }
    let (symbols, edges) = parse_file(&c.rel_path, &content, c.language);
    let file = store::FileRec {
        id: prev.map(|p| p.id.clone()).unwrap_or_else(|| format!("rf_{}", crate::util::uuid_prefix(12))),
        rel_path: c.rel_path.clone(),
        language: c.language.to_string(),
        size_bytes: c.size_bytes,
        line_count: content.split('\n').count() as i64,
        mtime_ms: c.mtime_ms,
        content_hash: hash,
        imports_count: edges.len() as i64,
        exports_count: symbols.iter().filter(|s| s.exported).count() as i64,
        summary: symbols.iter().find(|s| !s.doc_summary.is_empty()).map(|s| s.doc_summary.clone()).unwrap_or_default(),
        indexed_at: now,
    };
    Outcome::Change(Box::new(write::Change::Replace { file, symbols, edges }))
}

pub struct Build {
    pub changes: Vec<write::Change>,
    pub keep: HashSet<String>,
    pub indexed: usize,
    pub touched: usize,
    pub skipped: usize,
    pub truncated: bool,
}

/// The read-and-parse half of `indexWorkspace`; `None` when cancelled.
pub fn build(root: &Path, existing: &HashMap<String, store::FileRec>, force: bool, now: i64, cancel: &AtomicBool) -> Option<Build> {
    let walk = collect(root, cancel);
    let keep: HashSet<String> = walk.files.iter().map(|c| c.rel_path.clone()).collect();
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get()).clamp(1, PARSE_THREADS);
    let chunk = walk.files.len().div_ceil(threads).max(1);
    let outcomes: Vec<Outcome> = std::thread::scope(|scope| {
        let handles: Vec<_> = walk
            .files
            .chunks(chunk)
            .map(|part| {
                scope.spawn(move || {
                    let mut out = Vec::with_capacity(part.len());
                    for c in part {
                        if cancel.load(Ordering::Relaxed) {
                            break;
                        }
                        out.push(examine(c, existing.get(&c.rel_path), force, now));
                    }
                    out
                })
            })
            .collect();
        handles.into_iter().flat_map(|h| h.join().unwrap_or_default()).collect()
    });
    if cancel.load(Ordering::Relaxed) {
        return None;
    }
    let (mut indexed, mut touched, mut skipped) = (0, 0, 0);
    let mut changes = Vec::new();
    for outcome in outcomes {
        match outcome {
            Outcome::Skipped => skipped += 1,
            Outcome::Unreadable => {}
            Outcome::Change(change) => {
                match *change {
                    write::Change::Touch { .. } => touched += 1,
                    write::Change::Replace { .. } => indexed += 1,
                }
                changes.push(*change);
            }
        }
    }
    Some(Build { changes, keep, indexed, touched, skipped, truncated: walk.truncated })
}

/// Index state shared by the routes: one build per project at a time, the last build time of
/// up to 40 projects (the cool-down), and the stop flag for shutdown.
#[derive(Default)]
pub struct Indexer {
    locks: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    last: Mutex<Vec<(String, i64)>>,
    cancel: Arc<AtomicBool>,
}

impl Indexer {
    /// Stops running builds between files; later builds stop at once.
    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }

    fn lock_for(&self, root: &str) -> Arc<tokio::sync::Mutex<()>> {
        let mut locks = self.locks.lock().unwrap_or_else(|p| p.into_inner());
        locks.entry(root.to_string()).or_default().clone()
    }

    fn last_indexed(&self, root: &str) -> i64 {
        let last = self.last.lock().unwrap_or_else(|p| p.into_inner());
        last.iter().find(|(r, _)| r == root).map_or(0, |(_, t)| *t)
    }

    fn mark(&self, root: &str) {
        let mut last = self.last.lock().unwrap_or_else(|p| p.into_inner());
        match last.iter_mut().find(|(r, _)| r == root) {
            Some(entry) => entry.1 = crate::util::now_ms(),
            None => last.push((root.to_string(), crate::util::now_ms())),
        }
        if last.len() > 40 {
            last.remove(0);
        }
    }
}

/// The folder the supervisor's code tools read for `workspace`: the internal copy of a local folder
/// project, any other folder itself (`normalize_root`). The second one is kept until they are done with it.
pub async fn readable_root(state: &Shared, workspace: &str) -> ApiResult<(String, crate::local::work::Reading)> {
    let (folder, reading) = crate::local::work::reading_folder_as(state, workspace, crate::local::work::ReaderKind::CodeIndex)
        .await
        .map_err(|e| ApiError::conflict(e, None))?;
    Ok((normalize_root(&folder), reading))
}

/// `path.resolve(workspacePath)`.
pub fn normalize_root(path: &str) -> String {
    let path = Path::new(path);
    let absolute = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    let mut out = PathBuf::new();
    for c in absolute.components() {
        match c {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                out.pop();
            }
            other => out.push(other),
        }
    }
    out.to_string_lossy().into_owned()
}

fn result(root: &str, counts: [usize; 4], stats: &Value, started: i64, cached: bool) -> Value {
    let mut out = json!({"workspacePath": root, "indexedFiles": counts[0], "touchedFiles": counts[1], "skippedFiles": counts[2],
        "removedFiles": counts[3], "totalFiles": stats["fileCount"], "totalSymbols": stats["symbolCount"], "totalEdges": stats["edgeCount"],
        "durationMs": crate::util::now_ms() - started});
    if cached {
        out["cached"] = json!(true);
    }
    out
}

async fn stats_of(state: &Shared, root: &str) -> ApiResult<Value> {
    let ws = root.to_string();
    state.db.call(move |conn| store::stats(&store::View::open(conn, &ws)?)).await
}

/// Each step is a call of its own, so other work of this process gets on the database thread in
/// between; `rest` is waited for when it is time to let other processes write. Returns how many files
/// were removed.
async fn store_build<R: Future<Output = ()>>(state: &Shared, mut writing: write::Write, rest: impl Fn(Duration) -> R) -> ApiResult<usize> {
    while !writing.done() {
        if state.code_index.cancel.load(Ordering::Relaxed) {
            return Err(ApiError::internal("code index build cancelled"));
        }
        let (back, stored, result) = state
            .db
            .call(move |conn| {
                let stored = writing.stored();
                let result = writing.step(conn);
                Ok((writing, stored, result))
            })
            .await?;
        writing = back;
        match result {
            // What is left are rows nobody reads: the next build removes them.
            Err(e) if stored => {
                crate::logging::warn("code-index", "old index rows left for the next build", json!({"error": e.message}));
                break;
            }
            result => result?,
        }
        if let Some(pause) = writing.pause() {
            rest(pause).await;
        }
    }
    Ok(writing.removed())
}

/// `indexWorkspace`.
pub async fn index(state: &Shared, workspace: &str, force: bool) -> ApiResult<Value> {
    let root = normalize_root(workspace);
    let started = crate::util::now_ms();
    let lock = state.code_index.lock_for(&root);
    let guard = lock.lock_owned().await;
    let stats = stats_of(state, &root).await?;
    if !force && started - state.code_index.last_indexed(&root) < INDEX_COOLDOWN_MS && stats["fileCount"].as_i64().unwrap_or(0) > 0 {
        let files = stats["fileCount"].as_u64().unwrap_or(0) as usize;
        return Ok(result(&root, [0, 0, files, 0], &stats, started, true));
    }
    if !Path::new(&root).exists() {
        return Ok(result(&root, [0; 4], &json!({"fileCount": 0, "symbolCount": 0, "edgeCount": 0}), started, false));
    }
    let _reading = crate::local::work::reading_mirror_in(state, Path::new(&root), crate::local::work::ReaderKind::CodeIndex)
        .await
        .map_err(|e| ApiError::conflict(e, Some("LOCAL_PROJECT_IN_USE")))?;
    // The kernel and every MCP process index the same folders.
    let (data_dir, ws) = (state.data_dir.clone(), root.clone());
    let turn = tokio::task::spawn_blocking(move || crate::local::lock::index(&data_dir, &ws))
        .await
        .map_err(|e| ApiError::internal(e.to_string()))?
        .map_err(|e| ApiError::internal(e.to_string()))?;
    let ws = root.clone();
    let existing: HashMap<String, store::FileRec> = state
        .db
        .call(move |conn| store::list_files(&store::View::open(conn, &ws)?))
        .await?
        .into_iter()
        .map(|f| (f.rel_path.clone(), f))
        .collect();
    let now = crate::util::now_ms();
    let cancel = state.code_index.cancel.clone();
    let path = PathBuf::from(&root);
    let built = tokio::task::spawn_blocking(move || build(&path, &existing, force, now, &cancel))
        .await
        .map_err(|e| ApiError::internal(e.to_string()))?
        .ok_or_else(|| ApiError::internal("code index build cancelled"))?;
    if built.truncated {
        crate::logging::warn(
            "code-index",
            "file limit reached; remaining files not indexed",
            json!({"workspacePath": root, "limit": MAX_INDEXED_FILES}),
        );
    }
    let (indexed, touched, skipped) = (built.indexed, built.touched, built.skipped);
    let writing = write::Write::new(&root, built.changes, built.keep, now, force);
    // To the end even when the caller goes away, or a caller with little patience never gets an index.
    let writer = state.clone();
    let removed = tokio::spawn(async move {
        let _turns = (guard, turn);
        store_build(&writer, writing, tokio::time::sleep).await
    })
    .await
    .map_err(|e| ApiError::internal(e.to_string()))??;
    state.code_index.mark(&root);
    let stats = stats_of(state, &root).await?;
    Ok(result(&root, [indexed, touched, skipped, removed], &stats, started, false))
}

/// `ensureFreshIndex`.
pub async fn ensure_fresh(state: &Shared, root: &str) -> ApiResult<()> {
    index(state, root, false).await.map(|_| ())
}

#[cfg(test)]
#[path = "tests.rs"]
mod tests;
