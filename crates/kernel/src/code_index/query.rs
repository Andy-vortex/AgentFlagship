//! Reading the index: the project skeleton (`buildRepoMap`), a symbol's source lines
//! (`readSymbolBody`) and where a name is used (`findReferences`), as in repo-indexer.ts.

use std::collections::HashSet;
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::sync::LazyLock;

use regex::Regex;
use serde_json::{Value, json};

use super::store::{self, SymbolRec, View};
use super::{compact, split_lines, ulen, uprefix};
use crate::error::ApiResult;
use crate::server::Shared;

const MAX_BODY_LINES: i64 = 260;

/// `Math.max(lo, Math.min(hi, Math.floor(x)))` for a finite `x`.
fn clamp_floor(x: f64, lo: f64, hi: f64) -> i64 {
    x.floor().min(hi).max(lo) as i64
}

pub struct MapOptions {
    pub focus_dir: Option<String>,
    pub query: Option<String>,
    pub max_chars: f64,
    /// Files shown at most (5 to 120; 45 when not given).
    pub max_files: f64,
    /// Files ranked first and shown with more symbols (`targetFiles`).
    pub target_files: Vec<String>,
}

fn is_entry_file(lower: &str) -> bool {
    static ENTRY: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(index|main|server|app|orchestrator|repository|database)\.[tj]sx?$").expect("entry pattern"));
    ENTRY.is_match(lower)
}

/// `buildRepoMap` with the orchestrator's answer around it.
pub async fn repo_map(state: &Shared, root: &str, opts: MapOptions) -> ApiResult<Value> {
    super::ensure_fresh(state, root).await?;
    let ws = root.to_string();
    let (text, shown, stats) = state.db.call(move |conn| build_map(&View::open(conn, &ws)?, &opts)).await?;
    Ok(json!({"workspacePath": root, "map": text, "shownFiles": shown,
        "stats": {"fileCount": stats["fileCount"], "symbolCount": stats["symbolCount"], "edgeCount": stats["edgeCount"], "lastIndexedAt": stats["lastIndexedAt"]}}))
}

/// `buildRepoMapContextBlock` for the planner (no tool hint): empty when the project has no
/// indexed file or the map cannot be built.
pub async fn planning_block(state: &Shared, root: &str, max_chars: f64, max_files: f64) -> String {
    let opts = MapOptions { focus_dir: None, query: None, max_chars, max_files, target_files: Vec::new() };
    context_block(state, root, opts).await
}

/// `buildRepoMapContextBlock` without the tool hint: empty when the project has no indexed file
/// or the map cannot be built.
pub async fn context_block(state: &Shared, root: &str, opts: MapOptions) -> String {
    let Ok(map) = repo_map(state, root, opts).await else { return String::new() };
    let text = map["map"].as_str().unwrap_or_default();
    let count = map["stats"]["fileCount"].as_i64().unwrap_or(0);
    if text.is_empty() || count == 0 {
        return String::new();
    }
    format!("[代码库结构骨架图 (Repo Map · {}/{count} 文件)]\n{text}", map["shownFiles"])
}

fn build_map(view: &View, opts: &MapOptions) -> ApiResult<(String, usize, Value)> {
    let stats = store::stats(view)?;
    let files = store::list_files(view)?;
    if files.is_empty() {
        return Ok((String::new(), 0, stats));
    }
    let degrees = store::in_degrees(view)?;
    let max_chars = clamp_floor(opts.max_chars, 800.0, 20_000.0) as usize;
    let max_files = clamp_floor(opts.max_files, 5.0, 120.0) as usize;
    let focus = opts.focus_dir.as_deref().unwrap_or_default().replace('\\', "/");
    let focus = focus.trim_matches('/').to_string();
    let targets: Vec<String> = opts
        .target_files
        .iter()
        .map(|f| {
            let f = f.replace('\\', "/");
            f.strip_prefix("./").map(str::to_string).unwrap_or(f)
        })
        .collect();
    let mut tokens: Vec<String> = Vec::new();
    let query = opts.query.as_deref().unwrap_or_default().to_lowercase();
    for t in query.split(|c: char| c.is_whitespace() || "/.,:;()[]{}'\"`".contains(c)).map(str::trim) {
        if ulen(t) >= 2 && !tokens.iter().any(|x| x == t) {
            tokens.push(t.to_string());
        }
    }
    tokens.truncate(16);
    let mut ranked: Vec<(i64, i64, store::FileRec)> = files
        .into_iter()
        .map(|f| {
            let lower = f.rel_path.to_lowercase();
            let deg = degrees.get(&f.rel_path).copied().unwrap_or(0);
            let mut score = (deg * 6).min(60) + (f.exports_count * 2).min(30);
            if targets.contains(&f.rel_path) {
                score += 200;
            }
            if !focus.is_empty() && (f.rel_path == focus || f.rel_path.starts_with(&format!("{focus}/"))) {
                score += 90;
            }
            if is_entry_file(&lower) {
                score += 18;
            }
            for t in &tokens {
                if lower.contains(t.as_str()) {
                    score += 28;
                }
                if !f.summary.is_empty() && f.summary.to_lowercase().contains(t.as_str()) {
                    score += 10;
                }
            }
            (score, deg, f)
        })
        .collect();
    ranked.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| crate::util::locale_order(&a.2.rel_path, &b.2.rel_path)));
    ranked.truncate(max_files);
    let rels: Vec<String> = ranked.iter().map(|r| r.2.rel_path.clone()).collect();
    let symbols = store::symbols_by_files(view, &rels)?;
    let header = format!(
        "工作区代码骨架 (共 {} 文件 / {} 符号{})",
        stats["fileCount"],
        stats["symbolCount"],
        if focus.is_empty() { String::new() } else { format!("，聚焦: {focus}") }
    );
    let mut used = ulen(&header);
    let mut blocks = vec![header];
    let mut shown = 0;
    for (_, deg, f) in &ranked {
        let file_syms: Vec<&SymbolRec> = symbols.iter().filter(|s| s.rel_path == f.rel_path).collect();
        let ordered: Vec<&SymbolRec> =
            file_syms.iter().filter(|s| s.sym.exported).chain(file_syms.iter().filter(|s| !s.sym.exported)).copied().collect();
        let per_file = if targets.contains(&f.rel_path) { 16 } else { 8 };
        let chosen = &ordered[..ordered.len().min(per_file)];
        let refs = if *deg > 0 { format!(", refs:{deg}") } else { String::new() };
        let mut lines = vec![format!("\n## {} ({}L{refs})", f.rel_path, f.line_count)];
        for s in chosen {
            lines.push(format!("  - L{}-{} {}", s.sym.start_line, s.sym.end_line, s.sym.signature));
        }
        if file_syms.len() > chosen.len() {
            lines.push(format!("  - ... (+{} 个内部符号，可用 read_symbol_body 查看)", file_syms.len() - chosen.len()));
        }
        let block = lines.join("\n");
        let len = ulen(&block);
        if used + len + 1 > max_chars {
            if shown == 0 {
                let room = (max_chars as i64 - used as i64 - 4).max(200) as usize;
                blocks.push(format!("{}...", uprefix(&block, room)));
                shown += 1;
            }
            break;
        }
        blocks.push(block);
        used += len + 1;
        shown += 1;
    }
    Ok((blocks.join("\n"), shown, stats))
}

/// `findSymbol` with the orchestrator's answer around it.
pub async fn find_symbol(
    state: &Shared,
    root: &str,
    query: String,
    kind: Option<String>,
    prefix: Option<String>,
    limit: f64,
) -> ApiResult<Value> {
    super::ensure_fresh(state, root).await?;
    let ws = root.to_string();
    let found =
        state.db.call(move |conn| store::search(&View::open(conn, &ws)?, &query, kind.as_deref(), prefix.as_deref(), limit)).await?;
    let symbols: Vec<Value> = found
        .iter()
        .map(|s| {
            json!({"name": s.sym.name, "qualifiedName": s.sym.qualified_name, "kind": s.sym.kind, "relPath": s.rel_path,
                "startLine": s.sym.start_line, "endLine": s.sym.end_line, "exported": s.sym.exported, "signature": s.sym.signature,
                "docSummary": s.sym.doc_summary})
        })
        .collect();
    Ok(json!({"workspacePath": root, "total": symbols.len(), "symbols": symbols}))
}

pub struct BodyOptions {
    pub file: String,
    pub symbol: Option<String>,
    pub start_line: Option<f64>,
    pub end_line: Option<f64>,
    pub context_lines: Option<f64>,
}

/// Lexical `path.resolve(root, rel)`.
fn resolve_in(root: &Path, rel: &str) -> PathBuf {
    let joined = root.join(rel);
    let mut out = PathBuf::new();
    for c in joined.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other),
        }
    }
    out
}

fn body_miss(root: &str, rel: &str, symbol: Option<&str>, total: usize, error: String) -> Value {
    let mut out = json!({"found": false, "workspacePath": root, "relPath": rel});
    if let Some(name) = symbol {
        out["symbolName"] = json!(name);
    }
    for (k, v) in
        [("startLine", json!(0)), ("endLine", json!(0)), ("totalLines", json!(total)), ("truncated", json!(false)), ("content", json!(""))]
    {
        out[k] = v;
    }
    out["error"] = json!(error);
    out
}

/// The file `read_symbol_body` asks for, as its path inside the project and its text; or the miss
/// answer. Refused: a path outside the project by its words or its real path; a `:` or a segment
/// ending in a dot or a space (an alternate data stream such as `.env::$DATA`, or a name Windows
/// trims such as `server.key.`); a credential file by the asked name or by the real one (an 8.3
/// short name such as `ENV~1`). The text is read through the real path and confirmed on the open
/// handle, so a link swapped in after the check is not followed.
fn body_source(root: &str, file: &str) -> Result<(String, String), Value> {
    let clean = file.replace('\\', "/");
    let clean = clean.strip_prefix("./").unwrap_or(&clean).trim().to_string();
    let root_path = PathBuf::from(root);
    let abs = resolve_in(&root_path, &clean);
    let real_root = std::fs::canonicalize(&root_path).unwrap_or_else(|_| root_path.clone());
    let real = std::fs::canonicalize(&abs).ok();
    if crate::workspace_files::has_alias_syntax(&clean)
        || !abs.starts_with(&root_path)
        || real.as_ref().is_some_and(|r| !r.starts_with(&real_root))
    {
        return Err(body_miss(root, &clean, None, 0, "禁止访问工作区目录之外的文件路径".into()));
    }
    let rel = abs.strip_prefix(&root_path).map(|p| p.to_string_lossy().replace('\\', "/")).unwrap_or_default();
    let real_sensitive = real.as_deref().is_some_and(|r| crate::workspace_files::check_real(&real_root, r).is_err());
    if crate::workspace_files::is_sensitive(&rel) || real_sensitive {
        return Err(body_miss(root, &rel, None, 0, "禁止读取敏感凭证文件".into()));
    }
    let content = real.as_deref().and_then(|r| crate::workspace_files::open_verified(&real_root, r)).and_then(|(file, _)| {
        let mut buf = Vec::new();
        let mut file = file;
        file.read_to_end(&mut buf).ok().map(|_| String::from_utf8_lossy(&buf).into_owned())
    });
    match content {
        Some(content) => Ok((rel, content)),
        None => Err(body_miss(root, &rel, None, 0, format!("文件不存在: {rel}"))),
    }
}

/// `readSymbolBody`: the lines of a symbol (from the index, or the first line naming it), or of
/// a line range, at most 260, refused outside the project and for credential files.
pub async fn symbol_body(state: &Shared, root: &str, opts: BodyOptions) -> ApiResult<Value> {
    let _reading = crate::local::work::reading_mirror_in(state, Path::new(root), crate::local::work::ReaderKind::CodeIndex)
        .await
        .map_err(|e| crate::error::ApiError::conflict(e, Some("LOCAL_PROJECT_IN_USE")))?;
    let (rel, content) = match body_source(root, &opts.file) {
        Ok(found) => found,
        Err(miss) => return Ok(miss),
    };
    let lines = split_lines(&content);
    let total = lines.len() as i64;
    let context = clamp_floor(opts.context_lines.unwrap_or(2.0), 0.0, 30.0);
    let mut start = 1;
    let mut end = total.min(MAX_BODY_LINES);
    let symbol = opts.symbol.as_deref().map(str::trim).filter(|s| !s.is_empty()).map(str::to_string);
    if let Some(name) = &symbol {
        super::ensure_fresh(state, root).await?;
        let (ws, r, n) = (root.to_string(), rel.clone(), name.clone());
        match state.db.call(move |conn| store::find_in_file(&View::open(conn, &ws)?, &r, &n)).await? {
            Some(found) => {
                start = (found.sym.start_line - context).max(1);
                end = total.min(found.sym.end_line + context);
            }
            None => {
                let Some(index) = lines.iter().position(|l| l.contains(name.as_str())) else {
                    return Ok(body_miss(root, &rel, Some(name), lines.len(), format!("未在 {rel} 中找到符号 {name}")));
                };
                let line = index as i64 + 1;
                start = (line - context.max(3)).max(1);
                end = total.min(line + 60);
            }
        }
    } else if let Some(first) = opts.start_line {
        start = (first.floor().max(1.0)) as i64;
        let requested = match opts.end_line {
            Some(last) => (last.floor().max(start as f64)) as i64,
            None => total.min(start + 119),
        };
        end = total.min(requested);
    }
    let mut truncated = false;
    if end - start + 1 > MAX_BODY_LINES {
        end = start + MAX_BODY_LINES - 1;
        truncated = true;
    }
    let mut rendered = Vec::new();
    let mut n = start;
    while n <= end {
        rendered.push(format!("L{n}: {}", lines.get((n - 1) as usize).copied().unwrap_or_default()));
        n += 1;
    }
    let mut out = json!({"found": true, "workspacePath": root, "relPath": rel});
    if let Some(name) = &symbol {
        out["symbolName"] = json!(name);
    }
    for (k, v) in [
        ("startLine", json!(start)),
        ("endLine", json!(end)),
        ("totalLines", json!(total)),
        ("truncated", json!(truncated)),
        ("content", json!(rendered.join("\n"))),
    ] {
        out[k] = v;
    }
    Ok(out)
}

fn is_word(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_' || c == '$'
}

/// `(^|[^A-Za-z0-9_$])name(?=$|[^A-Za-z0-9_$])`.
pub fn has_word(line: &str, name: &str) -> bool {
    line.match_indices(name).any(|(i, _)| {
        let before = line[..i].chars().next_back();
        let after = line[i + name.len()..].chars().next();
        !before.is_some_and(is_word) && !after.is_some_and(is_word)
    })
}

fn is_import_line(line: &str) -> bool {
    static IMPORT: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^\s*(?:import|export\s+.*from|from\s+.*import)(?-u:\b)").expect("import pattern"));
    IMPORT.is_match(line)
}

fn read_text(path: &Path) -> Option<String> {
    let (mut file, _) = crate::workspace_files::open_regular(path)?;
    let mut buf = Vec::new();
    file.read_to_end(&mut buf).ok()?;
    Some(String::from_utf8_lossy(&buf).into_owned())
}

/// `findReferences` with the orchestrator's answer around it.
pub async fn references(state: &Shared, root: &str, symbol: &str, limit: f64) -> ApiResult<Value> {
    let _reading = crate::local::work::reading_mirror_in(state, Path::new(root), crate::local::work::ReaderKind::CodeIndex)
        .await
        .map_err(|e| crate::error::ApiError::conflict(e, Some("LOCAL_PROJECT_IN_USE")))?;
    let name = symbol.trim().to_string();
    let limit = clamp_floor(limit, 1.0, 80.0) as usize;
    super::ensure_fresh(state, root).await?;
    let (ws, n) = (root.to_string(), name.clone());
    let (definitions, edges, files) = state
        .db
        .call(move |conn| {
            let view = View::open(conn, &ws)?;
            let defs: Vec<SymbolRec> = store::search(&view, &n, None, None, 15.0)?
                .into_iter()
                .filter(|s| s.sym.name == n || s.sym.qualified_name == n || s.sym.qualified_name.ends_with(&format!(".{n}")))
                .collect();
            let mut def_files: Vec<String> = Vec::new();
            for d in &defs {
                if !def_files.contains(&d.rel_path) {
                    def_files.push(d.rel_path.clone());
                }
            }
            let edges = store::edges_for_references(&view, &def_files, &n)?;
            Ok((defs, edges, store::list_files(&view)?))
        })
        .await?;
    let def_lines: HashSet<(String, i64)> = definitions.iter().map(|d| (d.rel_path.clone(), d.sym.start_line)).collect();
    let first: HashSet<&str> = edges.iter().map(|e| e.source.as_str()).chain(definitions.iter().map(|d| d.rel_path.as_str())).collect();
    let order =
        files.iter().filter(|f| first.contains(f.rel_path.as_str())).chain(files.iter().filter(|f| !first.contains(f.rel_path.as_str())));
    let root_path = PathBuf::from(root);
    let mut refs: Vec<Value> = Vec::new();
    for file in order {
        if refs.len() >= limit {
            break;
        }
        let Some(content) = read_text(&root_path.join(&file.rel_path)) else { continue };
        if !content.contains(name.as_str()) {
            continue;
        }
        for (i, line) in split_lines(&content).into_iter().enumerate() {
            if refs.len() >= limit {
                break;
            }
            let number = i as i64 + 1;
            if def_lines.contains(&(file.rel_path.clone(), number)) || !has_word(line, &name) {
                continue;
            }
            refs.push(json!({"relPath": file.rel_path, "line": number, "snippet": compact(line, 160),
                "matchType": if is_import_line(line) { "import" } else { "usage" }}));
        }
    }
    let definitions: Vec<Value> = definitions
        .iter()
        .map(|d| {
            json!({"name": d.sym.name, "qualifiedName": d.sym.qualified_name, "kind": d.sym.kind, "relPath": d.rel_path,
                "startLine": d.sym.start_line, "endLine": d.sym.end_line, "signature": d.sym.signature})
        })
        .collect();
    let edges: Vec<Value> = edges
        .iter()
        .map(
            |e| json!({"sourceRelPath": e.source, "targetSpecifier": e.specifier, "resolvedRelPath": e.resolved, "importedNames": e.names}),
        )
        .collect();
    Ok(json!({"workspacePath": root, "symbolName": name, "definitions": definitions, "importEdges": edges, "references": refs}))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A project with a source file and the credential files the review read through aliases.
    fn project(label: &str) -> (crate::util::TestDir, PathBuf, String) {
        let dir = crate::util::test_dir(label);
        let root = dir.join("project");
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::write(root.join("src/app.ts"), "export function app() {}\n").unwrap();
        std::fs::write(root.join("my notes.txt"), "plain notes\n").unwrap();
        std::fs::write(root.join(".gitignore"), "target\n").unwrap();
        std::fs::write(dir.join("outside.ts"), "export const outside = 1;\n").unwrap();
        for (name, body) in [(".env", "TOKEN=env-secret"), ("credentials.json", "cred-secret"), ("server.key", "key-secret")] {
            std::fs::write(root.join(name), body).unwrap();
        }
        let text = root.to_string_lossy().into_owned();
        (dir, root, text)
    }

    fn refusal(found: Result<(String, String), Value>) -> String {
        match found {
            Ok((rel, content)) => panic!("read {rel}: {content}"),
            Err(miss) => {
                assert_eq!(miss["found"], json!(false));
                miss["error"].as_str().unwrap().to_string()
            }
        }
    }

    #[test]
    fn the_symbol_body_source_refuses_streams_trimmed_names_and_escapes() {
        let (_dir, _root, root) = project("query-body-alias");
        for file in [".env::$DATA", ".env:", "server.key.", "server.key::$DATA", "credentials.json. ", "src/app.ts::$DATA", "a:b"] {
            assert_eq!(refusal(body_source(&root, file)), "禁止访问工作区目录之外的文件路径", "{file:?}");
        }
        assert_eq!(refusal(body_source(&root, "../outside.ts")), "禁止访问工作区目录之外的文件路径");
        for file in [".env", "./credentials.json", "server.key"] {
            assert_eq!(refusal(body_source(&root, file)), "禁止读取敏感凭证文件", "{file:?}");
        }
        assert_eq!(refusal(body_source(&root, "src/missing.ts")), "文件不存在: src/missing.ts");
        for (file, rel, text) in [
            ("src/app.ts", "src/app.ts", "export function app() {}\n"),
            ("./src\\app.ts", "src/app.ts", "export function app() {}\n"),
            ("src/../src/app.ts", "src/app.ts", "export function app() {}\n"),
            ("my notes.txt", "my notes.txt", "plain notes\n"),
            (".gitignore", ".gitignore", "target\n"),
        ] {
            assert_eq!(body_source(&root, file).unwrap(), (rel.to_string(), text.to_string()), "{file:?}");
        }
    }

    /// `read_symbol_body` is a tool the model calls: an 8.3 short name must not reach `.env`.
    #[cfg(windows)]
    #[test]
    fn the_symbol_body_source_refuses_short_names_of_credential_files() {
        use std::os::windows::process::CommandExt;
        let (_dir, root_path, root) = project("query-body-short");
        let listing = std::process::Command::new("cmd")
            .args(["/c", "dir", "/x", "/a"])
            .current_dir(&root_path)
            .stdin(std::process::Stdio::null())
            .creation_flags(0x0800_0000) // CREATE_NO_WINDOW
            .output()
            .unwrap();
        let listing = String::from_utf8_lossy(&listing.stdout).into_owned();
        let shorts: Vec<(&str, String)> = [".env", "credentials.json"]
            .into_iter()
            .filter_map(|long| {
                listing.lines().find_map(|line| match line.split_whitespace().collect::<Vec<_>>().as_slice() {
                    [.., short, name] if *name == long && short.contains('~') => Some((long, short.to_string())),
                    _ => None,
                })
            })
            .collect();
        if shorts.is_empty() {
            eprintln!("SKIPPED short-name aliases: the volume of {root} gives no 8.3 short names");
        }
        for (long, short) in shorts {
            eprintln!("short-name alias checked: {short} -> {long}");
            assert_eq!(refusal(body_source(&root, &short)), "禁止读取敏感凭证文件", "{short} -> {long}");
        }
    }

    #[test]
    fn words_are_matched_whole() {
        assert!(has_word("foo(bar)", "bar"));
        assert!(has_word("bar", "bar"));
        assert!(!has_word("foobar", "bar"));
        assert!(!has_word("$bar", "bar"));
        assert!(has_word("x_bar bar", "bar"));
        assert!(has_word("中bar", "bar"));
    }

    #[test]
    fn import_lines_are_recognised() {
        assert!(is_import_line("import x from './x'"));
        assert!(is_import_line("  export { a } from './a'"));
        assert!(is_import_line("from x import y"));
        assert!(!is_import_line("const importer = 1"));
        assert!(!is_import_line("exported()"));
    }

    // TS: workspace-boundary.test.ts — file routes resolve real paths: a symlinked directory pointing outside the workspace is refused
    #[cfg(unix)]
    #[test]
    fn body_source_refuses_symlinked_directory_pointing_outside_workspace() {
        let dir = crate::util::test_dir("query-body-symlink");
        let root_path = dir.join("workspace");
        let outside = dir.join("outside");
        std::fs::create_dir_all(&root_path).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("private.ts"), "export const secret = 'TOP_SECRET';\n").unwrap();
        std::os::unix::fs::symlink(&outside, root_path.join("linked")).unwrap();

        let root = root_path.to_string_lossy().into_owned();
        let err = body_source(&root, "linked/private.ts").unwrap_err();
        assert_eq!(err["error"], json!("禁止访问工作区目录之外的文件路径"));
        assert!(!err.to_string().contains("TOP_SECRET"), "outside file content leaked: {err}");
    }
}
