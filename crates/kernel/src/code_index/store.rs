//! The code index tables (`repo_files`, `repo_symbols`, `repo_edges` with the trigram FTS
//! table), shared with the TypeScript kernel: the same rows, ids and JSON fields
//! (queries-indexing.ts). Everything here runs on the database thread.

use std::collections::{HashMap, HashSet};

use rusqlite::types::ValueRef;
use rusqlite::{Connection, OptionalExtension, Row, params, params_from_iter};
use serde_json::{Value, json};

use super::{Edge, Symbol};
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
    EdgeRec { id: text(row, "id"), source: text(row, "source_rel_path"), specifier: text(row, "target_specifier"), resolved, names }
}

pub fn list_files(conn: &Connection, ws: &str) -> ApiResult<Vec<FileRec>> {
    let mut stmt = conn.prepare_cached("SELECT * FROM repo_files WHERE workspace_path = ? ORDER BY rel_path ASC")?;
    Ok(stmt.query_map([ws], |r| Ok(file_row(r)))?.collect::<Result<_, _>>()?)
}

/// One file's new index rows, or a newer modification time for unchanged content.
pub enum Change {
    Replace { file: FileRec, symbols: Vec<Symbol>, edges: Vec<Edge> },
    Touch { rel_path: String, mtime_ms: i64 },
}

/// Applies one build in a single transaction: replaced and touched files, removed files, and
/// (when anything changed or `resolve` is set) the resolved targets of relative imports.
/// Returns the number of removed files.
pub fn apply(conn: &mut Connection, ws: &str, changes: Vec<Change>, keep: &HashSet<String>, now: i64, resolve: bool) -> ApiResult<usize> {
    let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let mut indexed = 0usize;
    let existing: Vec<String> = {
        let mut stmt = tx.prepare_cached("SELECT rel_path FROM repo_files WHERE workspace_path = ?")?;
        stmt.query_map([ws], |r| r.get::<_, String>(0))?.collect::<Result<_, _>>()?
    };
    let stale: Vec<String> = existing.into_iter().filter(|p| !p.is_empty() && !keep.contains(p)).collect();
    // The shared schema's delete trigger removes a symbol's full-text row by `symbol_id`, an
    // unindexed column, so each deleted symbol scans the whole full-text table. Removing the rows
    // of every file about to be replaced or dropped first, a few statements for the whole build,
    // and deleting all old rows before inserting new ones, leaves those scans little to look at.
    // The end state is the same as the TypeScript kernel's file-by-file replacement.
    let replaced: Vec<String> = changes
        .iter()
        .filter_map(|c| match c {
            Change::Replace { file, .. } => Some(file.rel_path.clone()),
            Change::Touch { .. } => None,
        })
        .chain(stale.iter().cloned())
        .collect();
    for chunk in replaced.chunks(200) {
        let sql = format!("DELETE FROM repo_symbols_fts WHERE workspace_path = ? AND rel_path IN ({})", vec!["?"; chunk.len()].join(", "));
        tx.execute(&sql, params_from_iter(std::iter::once(ws.to_string()).chain(chunk.iter().cloned())))?;
    }
    for rel in &stale {
        tx.execute("DELETE FROM repo_files WHERE workspace_path = ? AND rel_path = ?", params![ws, rel])?;
    }
    {
        let mut delete = tx.prepare_cached("DELETE FROM repo_files WHERE workspace_path = ? AND rel_path = ?")?;
        let mut insert_file = tx.prepare_cached(
            "INSERT INTO repo_files (id, workspace_path, rel_path, language, size_bytes, line_count, mtime_ms, content_hash, \
             imports_count, exports_count, summary, indexed_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )?;
        let mut insert_symbol = tx.prepare_cached(
            "INSERT INTO repo_symbols (id, workspace_path, rel_path, name, qualified_name, kind, signature, start_line, end_line, \
             exported, doc_summary) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )?;
        let mut insert_edge = tx.prepare_cached(
            "INSERT INTO repo_edges (id, workspace_path, source_rel_path, target_specifier, resolved_rel_path, imported_names_json, kind) \
             VALUES (?, ?, ?, ?, ?, ?, ?)",
        )?;
        let mut touch =
            tx.prepare_cached("UPDATE repo_files SET mtime_ms = ?, indexed_at = ? WHERE workspace_path = ? AND rel_path = ?")?;
        // Every old row goes before any new one, so the delete trigger's scans (above) never see
        // the rows this build inserts.
        for change in &changes {
            if let Change::Replace { file, .. } = change {
                delete.execute(params![ws, file.rel_path])?;
            }
        }
        for change in changes {
            match change {
                Change::Touch { rel_path, mtime_ms } => {
                    touch.execute(params![mtime_ms, now, ws, rel_path])?;
                }
                Change::Replace { file, symbols, edges } => {
                    indexed += 1;
                    insert_file.execute(params![
                        file.id,
                        ws,
                        file.rel_path,
                        file.language,
                        file.size_bytes,
                        file.line_count,
                        file.mtime_ms,
                        file.content_hash,
                        file.imports_count,
                        file.exports_count,
                        file.summary,
                        file.indexed_at
                    ])?;
                    for s in &symbols {
                        let id = format!("sym_{}", crate::util::uuid_prefix(12));
                        insert_symbol.execute(params![
                            id,
                            ws,
                            file.rel_path,
                            s.name,
                            s.qualified_name,
                            s.kind,
                            s.signature,
                            s.start_line,
                            s.end_line,
                            s.exported as i64,
                            s.doc_summary
                        ])?;
                    }
                    for e in &edges {
                        let id = format!("edge_{}", crate::util::uuid_prefix(12));
                        let names = serde_json::to_string(&e.names).unwrap_or_else(|_| "[]".into());
                        insert_edge.execute(params![id, ws, file.rel_path, e.specifier, Option::<String>::None, names, e.kind])?;
                    }
                }
            }
        }
    }
    if indexed > 0 || !stale.is_empty() || resolve {
        let known: HashSet<String> = {
            let mut stmt = tx.prepare_cached("SELECT rel_path FROM repo_files WHERE workspace_path = ?")?;
            stmt.query_map([ws], |r| r.get::<_, String>(0))?.collect::<Result<_, _>>()?
        };
        let edges: Vec<EdgeRec> = {
            let mut stmt = tx.prepare_cached("SELECT * FROM repo_edges WHERE workspace_path = ?")?;
            stmt.query_map([ws], |r| Ok(edge_row(r)))?.collect::<Result<_, _>>()?
        };
        let mut update = tx.prepare_cached("UPDATE repo_edges SET resolved_rel_path = ? WHERE workspace_path = ? AND id = ?")?;
        for edge in edges {
            let next = super::resolve_import(&edge.source, &edge.specifier, &known);
            if next != edge.resolved {
                update.execute(params![next, ws, edge.id])?;
            }
        }
    }
    tx.commit()?;
    Ok(stale.len())
}

pub fn stats(conn: &Connection, ws: &str) -> ApiResult<Value> {
    let (files, last): (i64, Option<i64>) =
        conn.query_row("SELECT COUNT(*), MAX(indexed_at) FROM repo_files WHERE workspace_path = ?", [ws], |r| Ok((r.get(0)?, r.get(1)?)))?;
    let symbols: i64 = conn.query_row("SELECT COUNT(*) FROM repo_symbols WHERE workspace_path = ?", [ws], |r| r.get(0))?;
    let edges: i64 = conn.query_row("SELECT COUNT(*) FROM repo_edges WHERE workspace_path = ?", [ws], |r| r.get(0))?;
    Ok(json!({"workspacePath": ws, "fileCount": files, "symbolCount": symbols, "edgeCount": edges, "lastIndexedAt": last}))
}

pub fn in_degrees(conn: &Connection, ws: &str) -> ApiResult<HashMap<String, i64>> {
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

pub fn symbols_by_files(conn: &Connection, ws: &str, rels: &[String]) -> ApiResult<Vec<SymbolRec>> {
    let sql = "SELECT * FROM repo_symbols WHERE workspace_path = ? AND rel_path IN ({}) ORDER BY rel_path ASC, start_line ASC";
    chunked(conn, sql, ws, rels, 200, symbol_row)
}

/// `queryRepoEdgesByColumn`: edges leaving (`source_rel_path`) or reaching (`resolved_rel_path`)
/// the given files.
pub fn edges_by(conn: &Connection, ws: &str, column: &str, rels: &[String]) -> ApiResult<Vec<EdgeRec>> {
    let column = if column == "source_rel_path" { "source_rel_path" } else { "resolved_rel_path" };
    let sql = format!("SELECT * FROM repo_edges WHERE workspace_path = ? AND {column} IN ({{}})");
    chunked(conn, &sql, ws, rels, 150, edge_row)
}

/// `searchRepoSymbols`: trigram full-text candidates for words of three or more characters, then
/// `LIKE` candidates, ranked by name, qualified name, signature and path matches, export and how
/// often the file is imported.
pub fn search(conn: &Connection, ws: &str, query: &str, kind: Option<&str>, prefix: Option<&str>, limit: f64) -> ApiResult<Vec<SymbolRec>> {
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
    let degrees = in_degrees(conn, ws)?;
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
pub fn find_in_file(conn: &Connection, ws: &str, rel: &str, name: &str) -> ApiResult<Option<SymbolRec>> {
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
pub fn edges_for_references(conn: &Connection, ws: &str, files: &[String], symbol: &str) -> ApiResult<Vec<EdgeRec>> {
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

#[cfg(test)]
mod tests {
    use super::*;

    fn file(rel: &str) -> FileRec {
        FileRec {
            id: format!("rf_{rel}"),
            rel_path: rel.into(),
            language: "typescript".into(),
            size_bytes: 1,
            line_count: 1,
            mtime_ms: 1,
            content_hash: "h".into(),
            imports_count: 1,
            exports_count: 1,
            summary: String::new(),
            indexed_at: 1,
        }
    }

    fn symbol(name: &str) -> Symbol {
        Symbol {
            name: name.into(),
            qualified_name: name.into(),
            kind: "function".into(),
            signature: format!("export function {name}()"),
            start_line: 1,
            end_line: 1,
            exported: true,
            doc_summary: String::new(),
        }
    }

    fn replace(rel: &str, names: &[&str], import: &str) -> Change {
        let edges = vec![Edge { specifier: import.into(), names: vec!["x".into()], kind: "import" }];
        Change::Replace { file: file(rel), symbols: names.iter().map(|n| symbol(n)).collect(), edges }
    }

    fn count(conn: &Connection, sql: &str) -> i64 {
        conn.query_row(sql, ["/w"], |r| r.get(0)).unwrap()
    }

    #[test]
    fn builds_keep_full_text_rows_in_step_and_resolve_imports() {
        let dir = crate::util::test_dir("index-store");
        let mut conn = crate::db::open_database(&dir).unwrap().conn;
        let keep: HashSet<String> = ["a.ts", "b.ts"].iter().map(|s| s.to_string()).collect();
        let changes = vec![replace("a.ts", &["alpha", "alphaTwo"], "./b.js"), replace("b.ts", &["beta"], "./a")];
        assert_eq!(apply(&mut conn, "/w", changes, &keep, 1, false).unwrap(), 0);
        let fts = "SELECT count(*) FROM repo_symbols_fts WHERE workspace_path = ?";
        let symbols = "SELECT count(*) FROM repo_symbols WHERE workspace_path = ?";
        assert_eq!((count(&conn, symbols), count(&conn, fts)), (3, 3));
        let edges = edges_by(&conn, "/w", "source_rel_path", &["a.ts".into(), "b.ts".into()]).unwrap();
        let resolved: Vec<Option<&str>> = edges.iter().map(|e| e.resolved.as_deref()).collect();
        assert_eq!(resolved, vec![Some("b.ts"), Some("a.ts")]);

        // A forced rebuild replaces everything; a file that went away is dropped with its rows.
        let keep: HashSet<String> = ["a.ts".to_string()].into();
        let removed = apply(&mut conn, "/w", vec![replace("a.ts", &["alpha"], "./b.js")], &keep, 2, true).unwrap();
        assert_eq!(removed, 1);
        assert_eq!((count(&conn, symbols), count(&conn, fts)), (1, 1));
        let edges = edges_by(&conn, "/w", "source_rel_path", &["a.ts".into()]).unwrap();
        assert_eq!(edges[0].resolved, None);
        assert_eq!(search(&conn, "/w", "alpha", None, None, 10.0).unwrap().len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
