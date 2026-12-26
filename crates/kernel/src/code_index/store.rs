//! The code index tables (`repo_files`, `repo_symbols`, `repo_edges` with the trigram FTS
//! table), shared with the TypeScript kernel: the same rows, ids and JSON fields
//! (queries-indexing.ts). Everything here runs on the database thread.

use std::collections::HashMap;

use rusqlite::types::ValueRef;
use rusqlite::{Connection, OptionalExtension, Row, Transaction, TransactionBehavior, params, params_from_iter};
use serde_json::{Value, json};

use super::Symbol;
use crate::error::ApiResult;

#[derive(Debug, Clone)]
pub struct FileRec {
    pub id: String,
    pub rel_path: String,
    pub language: String,
    pub size_bytes: i64,
    pub line_count: i64,
    pub mtime_ms: i64,
    pub content_hash: String,
    pub imports_count: i64,
    pub exports_count: i64,
    pub summary: String,
    pub indexed_at: i64,
}

#[derive(Debug, Clone)]
pub struct SymbolRec {
    pub id: String,
    pub rel_path: String,
    pub sym: Symbol,
}

#[derive(Debug, Clone)]
pub struct EdgeRec {
    pub id: String,
    pub source: String,
    pub specifier: String,
    pub resolved: Option<String>,
    pub names: Vec<String>,
    pub kind: String,
}

/// Between a project's path and the rest of a storage key. No path holds it.
const KEY_MARK: char = '\u{1f}';

/// The rows of a project's index are stored under a key (their `workspace_path`): the project's path,
/// or, for a build too long for one transaction (`write`), a key of that build. This settings row
/// names the key that is read; without it, it is the path.
fn head_row(ws: &str) -> String {
    format!("code_index_head:{ws}")
}

pub(super) fn head(conn: &Connection, ws: &str) -> ApiResult<String> {
    let stored: Option<String> =
        conn.prepare_cached("SELECT value_json FROM app_settings WHERE key = ?")?.query_row([head_row(ws)], |r| r.get(0)).optional()?;
    let key = stored.and_then(|text| serde_json::from_str::<String>(&text).ok());
    Ok(key.filter(|k| k.strip_prefix(ws).is_some_and(|rest| rest.starts_with(KEY_MARK))).unwrap_or_else(|| ws.to_string()))
}

pub(super) fn set_head(conn: &Connection, ws: &str, key: &str, now: i64) -> ApiResult<()> {
    conn.execute(
        "INSERT OR REPLACE INTO app_settings (key, value_json, updated_at) VALUES (?, ?, ?)",
        params![head_row(ws), json!(key).to_string(), now],
    )?;
    Ok(())
}

/// A key for a new build of `ws`.
pub(super) fn new_key(ws: &str) -> String {
    format!("{ws}{KEY_MARK}{}", crate::util::uuid_prefix(36))
}

/// Every key of `ws` that has rows and is not read: what an ended build replaced, and what a build
/// that was stopped had written.
pub(super) fn unread_keys(conn: &Connection, ws: &str) -> ApiResult<Vec<String>> {
    let head = head(conn, ws)?;
    let from = format!("{ws}{KEY_MARK}");
    let to = format!("{ws}{}", char::from(KEY_MARK as u8 + 1));
    let mut stmt = conn.prepare_cached(
        "SELECT DISTINCT workspace_path FROM repo_files WHERE workspace_path = ?1 OR (workspace_path >= ?2 AND workspace_path < ?3)",
    )?;
    let keys = stmt.query_map([ws, &from, &to], |r| r.get::<_, String>(0))?.collect::<Result<Vec<_>, _>>()?;
    Ok(keys.into_iter().filter(|k| *k != head).collect())
}

/// One look at a project's index. Everything read through it comes from the same finished build,
/// whatever other processes store meanwhile.
pub struct View<'c> {
    tx: Transaction<'c>,
    ws: String,
    key: String,
}

impl<'c> View<'c> {
    pub fn open(conn: &'c mut Connection, ws: &str) -> ApiResult<View<'c>> {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Deferred)?;
        let key = head(&tx, ws)?;
        Ok(View { tx, ws: ws.to_string(), key })
    }

    pub fn conn(&self) -> &Connection {
        &self.tx
    }

    /// The key the rows seen here are stored under.
    pub fn key(&self) -> &str {
        &self.key
    }

    fn parts(&self) -> (&Connection, &str) {
        (&self.tx, &self.key)
    }
}

fn text(row: &Row, column: &str) -> String {
    match row.get_ref(column) {
        Ok(ValueRef::Text(b)) => String::from_utf8_lossy(b).into_owned(),
        Ok(ValueRef::Integer(i)) => i.to_string(),
        Ok(ValueRef::Real(f)) => f.to_string(),
        _ => String::new(),
    }
}

fn int(row: &Row, column: &str) -> i64 {
    match row.get_ref(column) {
        Ok(ValueRef::Integer(i)) => i,
        Ok(ValueRef::Real(f)) => f as i64,
        Ok(ValueRef::Text(b)) => String::from_utf8_lossy(b).trim().parse().unwrap_or(0),
        _ => 0,
    }
}

fn file_row(row: &Row) -> FileRec {
    FileRec {
        id: text(row, "id"),
        rel_path: text(row, "rel_path"),
        language: text(row, "language"),
        size_bytes: int(row, "size_bytes"),
        line_count: int(row, "line_count"),
        mtime_ms: int(row, "mtime_ms"),
        content_hash: text(row, "content_hash"),
        imports_count: int(row, "imports_count"),
        exports_count: int(row, "exports_count"),
        summary: text(row, "summary"),
        indexed_at: int(row, "indexed_at"),
    }
}

fn symbol_row(row: &Row) -> SymbolRec {
    SymbolRec {
        id: text(row, "id"),
        rel_path: text(row, "rel_path"),
        sym: Symbol {
            name: text(row, "name"),
            qualified_name: text(row, "qualified_name"),
            kind: text(row, "kind"),
            signature: text(row, "signature"),
            start_line: int(row, "start_line"),
            end_line: int(row, "end_line"),
            exported: int(row, "exported") != 0,
            doc_summary: text(row, "doc_summary"),
        },
    }
}

fn edge_row(row: &Row) -> EdgeRec {
    let resolved = match row.get_ref("resolved_rel_path") {
        Ok(ValueRef::Text(b)) => Some(String::from_utf8_lossy(b).into_owned()),
        _ => None,
    };
    let names = serde_json::from_str::<Vec<String>>(&text(row, "imported_names_json")).unwrap_or_default();
    EdgeRec {
        id: text(row, "id"),
        source: text(row, "source_rel_path"),
        specifier: text(row, "target_specifier"),
        resolved,
        names,
        kind: text(row, "kind"),
    }
}

pub fn list_files(view: &View) -> ApiResult<Vec<FileRec>> {
    let (conn, ws) = view.parts();
    let mut stmt = conn.prepare_cached("SELECT * FROM repo_files WHERE workspace_path = ? ORDER BY rel_path ASC")?;
    Ok(stmt.query_map([ws], |r| Ok(file_row(r)))?.collect::<Result<_, _>>()?)
}

pub(super) fn all_symbols(view: &View) -> ApiResult<Vec<SymbolRec>> {
    let mut stmt = view.tx.prepare_cached("SELECT * FROM repo_symbols WHERE workspace_path = ?")?;
    Ok(stmt.query_map([&view.key], |r| Ok(symbol_row(r)))?.collect::<Result<_, _>>()?)
}

pub(super) fn all_edges(view: &View) -> ApiResult<Vec<EdgeRec>> {
    let mut stmt = view.tx.prepare_cached("SELECT * FROM repo_edges WHERE workspace_path = ?")?;
    Ok(stmt.query_map([&view.key], |r| Ok(edge_row(r)))?.collect::<Result<_, _>>()?)
}

pub fn stats(view: &View) -> ApiResult<Value> {
    let (conn, ws) = view.parts();
    let (files, last): (i64, Option<i64>) =
        conn.query_row("SELECT COUNT(*), MAX(indexed_at) FROM repo_files WHERE workspace_path = ?", [ws], |r| Ok((r.get(0)?, r.get(1)?)))?;
    let symbols: i64 = conn.query_row("SELECT COUNT(*) FROM repo_symbols WHERE workspace_path = ?", [ws], |r| r.get(0))?;
    let edges: i64 = conn.query_row("SELECT COUNT(*) FROM repo_edges WHERE workspace_path = ?", [ws], |r| r.get(0))?;
    Ok(json!({"workspacePath": view.ws, "fileCount": files, "symbolCount": symbols, "edgeCount": edges, "lastIndexedAt": last}))
}

pub fn in_degrees(view: &View) -> ApiResult<HashMap<String, i64>> {
    let (conn, ws) = view.parts();
    let mut stmt = conn.prepare_cached(
        "SELECT resolved_rel_path AS rel_path, COUNT(DISTINCT source_rel_path) AS in_degree FROM repo_edges \
         WHERE workspace_path = ? AND resolved_rel_path IS NOT NULL GROUP BY resolved_rel_path",
    )?;
    let rows = stmt.query_map([ws], |r| Ok((text(r, "rel_path"), int(r, "in_degree"))))?;
    Ok(rows.collect::<Result<Vec<_>, _>>()?.into_iter().filter(|(k, _)| !k.is_empty()).collect())
}

fn chunked<T>(conn: &Connection, sql: &str, ws: &str, items: &[String], size: usize, map: fn(&Row) -> T) -> ApiResult<Vec<T>> {
    let mut out = Vec::new();
    for chunk in items.chunks(size) {
        let placeholders = vec!["?"; chunk.len()].join(", ");
        let mut stmt = conn.prepare(&sql.replace("{}", &placeholders))?;
        let args = std::iter::once(ws.to_string()).chain(chunk.iter().cloned());
        let rows = stmt.query_map(params_from_iter(args), |r| Ok(map(r)))?;
        out.extend(rows.collect::<Result<Vec<_>, _>>()?);
    }
    Ok(out)
}

pub fn symbols_by_files(view: &View, rels: &[String]) -> ApiResult<Vec<SymbolRec>> {
    let (conn, ws) = view.parts();
    let sql = "SELECT * FROM repo_symbols WHERE workspace_path = ? AND rel_path IN ({}) ORDER BY rel_path ASC, start_line ASC";
    chunked(conn, sql, ws, rels, 200, symbol_row)
}

/// `queryRepoEdgesByColumn`: edges leaving (`source_rel_path`) or reaching (`resolved_rel_path`)
/// the given files.
pub fn edges_by(view: &View, column: &str, rels: &[String]) -> ApiResult<Vec<EdgeRec>> {
    let (conn, ws) = view.parts();
    let column = if column == "source_rel_path" { "source_rel_path" } else { "resolved_rel_path" };
    let sql = format!("SELECT * FROM repo_edges WHERE workspace_path = ? AND {column} IN ({{}})");
    chunked(conn, &sql, ws, rels, 150, edge_row)
}

/// `searchRepoSymbols`: trigram full-text candidates for words of three or more characters, then
/// `LIKE` candidates, ranked by name, qualified name, signature and path matches, export and how
/// often the file is imported.
pub fn search(view: &View, query: &str, kind: Option<&str>, prefix: Option<&str>, limit: f64) -> ApiResult<Vec<SymbolRec>> {
    let (conn, ws) = view.parts();
    let raw = query.trim();
    if raw.is_empty() {
        return Ok(Vec::new());
    }
    let limit = js_clamp_floor(limit, 1.0, 50.0) as usize;
    let lower = raw.to_lowercase();
    let mut tokens: Vec<String> = Vec::new();
    for t in lower.split(|c: char| c.is_whitespace() || "./:()<>[],;".contains(c)).map(str::trim).filter(|t| !t.is_empty()) {
        if !tokens.iter().any(|x| x == t) {
            tokens.push(t.to_string());
        }
    }
    if tokens.is_empty() {
        tokens.push(lower.clone());
    }
    let kind = kind.filter(|k| !k.is_empty());
    let prefix = prefix.filter(|p| !p.is_empty());
    let mut candidates: Vec<SymbolRec> = Vec::new();
    let add = |s: SymbolRec, candidates: &mut Vec<SymbolRec>| {
        if kind.is_some_and(|k| s.sym.kind.to_lowercase() != k.to_lowercase()) || prefix.is_some_and(|p| !s.rel_path.starts_with(p)) {
            return;
        }
        match candidates.iter().position(|c| c.id == s.id) {
            Some(i) => candidates[i] = s,
            None => candidates.push(s),
        }
    };
    let fts: Vec<&String> = tokens.iter().filter(|t| t.chars().count() >= 3).take(6).collect();
    if !fts.is_empty() {
        let expr = fts.iter().map(|t| format!("\"{}\"", t.replace('"', "\"\""))).collect::<Vec<_>>().join(" OR ");
        let rows = conn
            .prepare_cached(
                "SELECT s.* FROM repo_symbols_fts f JOIN repo_symbols s ON s.id = f.symbol_id \
                 WHERE f.repo_symbols_fts MATCH ? AND s.workspace_path = ? LIMIT 200",
            )
            .and_then(|mut stmt| stmt.query_map(params![expr, ws], |r| Ok(symbol_row(r)))?.collect::<Result<Vec<_>, _>>());
        // Full-text search may be unavailable or refuse the expression: LIKE below still runs.
        for s in rows.unwrap_or_default() {
            add(s, &mut candidates);
        }
    }
    let like = format!("%{lower}%");
    let mut sql = String::from(
        "SELECT * FROM repo_symbols WHERE workspace_path = ? AND (lower(name) LIKE ? OR lower(qualified_name) LIKE ? OR lower(signature) LIKE ? OR lower(rel_path) LIKE ?)",
    );
    let mut args: Vec<String> = vec![ws.into(), like.clone(), like.clone(), like.clone(), like];
    if let Some(k) = kind {
        sql.push_str(" AND lower(kind) = ?");
        args.push(k.to_lowercase());
    }
    if let Some(p) = prefix {
        sql.push_str(" AND rel_path LIKE ?");
        args.push(format!("{p}%"));
    }
    sql.push_str(" LIMIT 200");
    let mut stmt = conn.prepare(&sql)?;
    for s in stmt.query_map(params_from_iter(args), |r| Ok(symbol_row(r)))?.collect::<Result<Vec<_>, _>>()? {
        add(s, &mut candidates);
    }
    if candidates.is_empty() {
        return Ok(Vec::new());
    }
    let degrees = in_degrees(view)?;
    let mut scored: Vec<(i64, SymbolRec)> = candidates
        .into_iter()
        .map(|s| {
            let name = s.sym.name.to_lowercase();
            let qual = s.sym.qualified_name.to_lowercase();
            let sig = s.sym.signature.to_lowercase();
            let path = s.rel_path.to_lowercase();
            let mut score = if name == lower {
                100
            } else if qual == lower {
                90
            } else if name.starts_with(&lower) {
                65
            } else if qual.ends_with(&format!(".{lower}")) {
                60
            } else if name.contains(&lower) {
                45
            } else if qual.contains(&lower) {
                35
            } else if sig.contains(&lower) {
                20
            } else if path.contains(&lower) {
                10
            } else {
                0
            };
            for t in &tokens {
                score += if name.contains(t.as_str()) { 8 } else { 0 }
                    + if qual.contains(t.as_str()) { 5 } else { 0 }
                    + if path.contains(t.as_str()) { 3 } else { 0 };
            }
            if s.sym.exported {
                score += 12;
            }
            score += (degrees.get(&s.rel_path).copied().unwrap_or(0) * 2).min(15);
            (score, s)
        })
        .collect();
    scored.sort_by(|(sa, a), (sb, b)| {
        sb.cmp(sa).then_with(|| crate::util::locale_order(&a.rel_path, &b.rel_path)).then_with(|| a.sym.start_line.cmp(&b.sym.start_line))
    });
    Ok(scored.into_iter().take(limit).map(|(_, s)| s).collect())
}

/// `Math.max(lo, Math.min(hi, Math.floor(x)))` with JavaScript's NaN behaviour (NaN stays NaN,
/// which `slice` reads as 0).
pub fn js_clamp_floor(x: f64, lo: f64, hi: f64) -> f64 {
    if x.is_nan() {
        return 0.0;
    }
    x.floor().min(hi).max(lo)
}

/// `findRepoSymbolInFile`: exact qualified name, then name (case-insensitive), then a `.name`
/// suffix of the qualified name.
pub fn find_in_file(view: &View, rel: &str, name: &str) -> ApiResult<Option<SymbolRec>> {
    let (conn, ws) = view.parts();
    let target = name.trim();
    if target.is_empty() {
        return Ok(None);
    }
    let base = "SELECT * FROM repo_symbols WHERE workspace_path = ? AND rel_path = ? AND ";
    let queries = [
        ("qualified_name = ? ORDER BY start_line ASC LIMIT 1", target.to_string()),
        ("lower(name) = ? ORDER BY exported DESC, start_line ASC LIMIT 1", target.to_lowercase()),
        ("lower(qualified_name) LIKE ? ORDER BY exported DESC, start_line ASC LIMIT 1", format!("%.{}", target.to_lowercase())),
    ];
    for (tail, arg) in queries {
        let found = conn.prepare_cached(&format!("{base}{tail}"))?.query_row(params![ws, rel, arg], |r| Ok(symbol_row(r))).optional()?;
        if found.is_some() {
            return Ok(found);
        }
    }
    Ok(None)
}

/// `findRepoEdgesForReferences`: edges into the defining files, and edges importing the name
/// (or everything).
pub fn edges_for_references(view: &View, files: &[String], symbol: &str) -> ApiResult<Vec<EdgeRec>> {
    let (conn, ws) = view.parts();
    let mut out: Vec<EdgeRec> = Vec::new();
    let add = |e: EdgeRec, out: &mut Vec<EdgeRec>| match out.iter().position(|x| x.id == e.id) {
        Some(i) => out[i] = e,
        None => out.push(e),
    };
    let sql = "SELECT * FROM repo_edges WHERE workspace_path = ? AND resolved_rel_path IN ({})";
    for e in chunked(conn, sql, ws, files, 100, edge_row)? {
        add(e, &mut out);
    }
    let clean = symbol.trim();
    if !clean.is_empty() {
        let mut stmt = conn.prepare_cached("SELECT * FROM repo_edges WHERE workspace_path = ? AND imported_names_json LIKE ? LIMIT 200")?;
        for e in stmt.query_map(params![ws, format!("%{clean}%")], |r| Ok(edge_row(r)))?.collect::<Result<Vec<_>, _>>()? {
            if e.names.iter().any(|n| n == clean || n == "*") {
                add(e, &mut out);
            }
        }
    }
    Ok(out)
}

pub fn get_blueprint(conn: &Connection, ws: &str) -> ApiResult<Option<Value>> {
    let row = conn
        .prepare_cached("SELECT * FROM project_blueprints WHERE workspace_path = ?")?
        .query_row([ws], |r| {
            let parse = |c: &str, fallback: Value| serde_json::from_str::<Value>(&text(r, c)).unwrap_or(fallback);
            Ok(json!({
                "workspacePath": text(r, "workspace_path"),
                "techStack": parse("tech_stack_json", json!([])),
                "packageManager": text(r, "package_manager"),
                "scripts": parse("scripts_json", json!({})),
                "moduleMap": parse("module_map_json", json!([])),
                "conventions": parse("conventions_json", json!([])),
                "blueprintMarkdown": text(r, "blueprint_markdown"),
                "sourceFingerprint": text(r, "source_fingerprint"),
                "updatedAt": int(r, "updated_at"),
            }))
        })
        .optional()?;
    Ok(row)
}

pub fn save_blueprint(conn: &Connection, bp: &Value) -> ApiResult<()> {
    conn.execute(
        "INSERT OR REPLACE INTO project_blueprints (workspace_path, tech_stack_json, package_manager, scripts_json, module_map_json, \
         conventions_json, blueprint_markdown, source_fingerprint, updated_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
        params![
            bp["workspacePath"].as_str(),
            bp["techStack"].to_string(),
            bp["packageManager"].as_str().unwrap_or_default(),
            bp["scripts"].to_string(),
            bp["moduleMap"].to_string(),
            bp["conventions"].to_string(),
            bp["blueprintMarkdown"].as_str(),
            bp["sourceFingerprint"].as_str().unwrap_or_default(),
            bp["updatedAt"].as_i64()
        ],
    )?;
    Ok(())
}

pub fn save_context_pack(conn: &Connection, pack: &Value) -> ApiResult<()> {
    conn.execute(
        "INSERT OR REPLACE INTO context_packs (id, session_id, thread_id, workspace_path, task_title, target_files_json, \
         forbidden_files_json, dependency_files_json, pack_text, estimated_tokens, created_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        params![
            pack["id"].as_str(),
            pack["sessionId"].as_str(),
            pack["threadId"].as_str(),
            pack["workspacePath"].as_str(),
            pack["taskTitle"].as_str(),
            pack["targetFiles"].to_string(),
            pack["forbiddenFiles"].to_string(),
            pack["dependencyFiles"].to_string(),
            pack["packText"].as_str(),
            pack["estimatedTokens"].as_i64(),
            pack["createdAt"].as_i64()
        ],
    )?;
    Ok(())
}
