//! Storing a build of the index without keeping other writers out for long.
//!
//! A large project has more rows than fit in one short transaction, and while one is open nobody
//! else can write: not the kernel that starts, not a run that ends. So a [`Write`] is a row of
//! steps, each at most one short transaction, and the caller may do other things between them:
//!
//! 1. look, without the write lock: what goes, what stays, where every import leads;
//! 2. store the change where the index is, in one transaction, given up when it takes longer than
//!    [`HOLD`]; most builds change a few files and end here;
//! 3. otherwise remove what builds that were stopped have left, so that there is never more than one
//!    whole index beside the one that is read, however often a build is stopped; then write the whole
//!    index anew under a key of its own, in as many transactions as it takes, each ended after
//!    [`HOLD`]. Nobody reads that key;
//! 4. make it the key that is read, in one small transaction;
//! 5. remove, again in short transactions, every key that is not read.
//!
//! Between two steps the caller leaves the write lock free for as long as [`Write::pause`] says.
//!
//! A reader therefore sees the build before or the build after, never a part, and a build that is
//! stopped anywhere leaves the one before; the next build removes what it had written. The caller
//! lets one build of a project work at a time, over all processes (`lock::index`).

use std::collections::{HashMap, HashSet, VecDeque};
use std::time::{Duration, Instant};

use rusqlite::config::DbConfig;
use rusqlite::{Connection, Transaction, TransactionBehavior, params};

use super::store::{self, FileRec, View};
use super::{Edge, Symbol};
use crate::error::ApiResult;

/// How long a transaction goes on taking more rows. What follows (the commit) comes on top.
const HOLD: Duration = Duration::from_millis(100);

/// After this much work the lock is left free for [`GAP`]. Together they bound how long another writer
/// waits: about half a second, well below the second that one try of `Db::write_late` waits.
const TURN: Duration = Duration::from_millis(400);

/// SQLite does not queue writers: one that waits looks again after a sleep of up to 100 ms (the last value
/// of `sqliteDefaultBusyCallback`), and a shorter gap can fall between two looks every time. Windows
/// sleeps up to 16 ms longer.
const GAP: Duration = Duration::from_millis(120);

/// One file's new index rows, or a newer modification time for unchanged content.
pub enum Change {
    Replace { file: FileRec, symbols: Vec<Symbol>, edges: Vec<Edge> },
    Touch { rel_path: String, mtime_ms: i64 },
}

struct EdgeRow {
    specifier: String,
    names: String,
    kind: String,
    resolved: Option<String>,
}

/// A file with all its rows, for a new key.
struct Whole {
    file: FileRec,
    symbols: Vec<Symbol>,
    edges: Vec<EdgeRow>,
}

/// What `look` found out about the index that is read.
struct Found {
    key: String,
    stale: Vec<String>,
    known: HashSet<String>,
    /// Row id and symbol id of the full-text rows that go.
    texts: Vec<(i64, String)>,
    /// Stored imports that lead elsewhere now.
    moved: Vec<(String, Option<String>)>,
}

enum Next {
    Look,
    Change(Found),
    Copy(Found),
    Fill {
        key: String,
        files: Vec<Whole>,
        file: usize,
        row: usize,
    },
    Switch(String),
    /// `then`: what is still to be written afterwards, or nothing when the build is stored.
    LookForUnread {
        then: Option<Found>,
    },
    Remove {
        keys: VecDeque<String>,
        texts: Option<Vec<(i64, String)>>,
        then: Option<Found>,
    },
    Done,
}

pub struct Write {
    ws: String,
    changes: Vec<Change>,
    keep: HashSet<String>,
    now: i64,
    resolve: bool,
    pub(super) hold: Duration,
    pub(super) turn: Duration,
    /// Work since the lock was last left free.
    worked: Duration,
    removed: usize,
    next: Next,
}

impl Write {
    /// `keep`: every file the project has now. `resolve`: look at where imports lead even when no
    /// file changed.
    pub fn new(ws: &str, changes: Vec<Change>, keep: HashSet<String>, now: i64, resolve: bool) -> Write {
        Write {
            ws: ws.to_string(),
            changes,
            keep,
            now,
            resolve,
            hold: HOLD,
            turn: TURN,
            worked: Duration::ZERO,
            removed: 0,
            next: Next::Look,
        }
    }

    /// Files that were in the index and are gone.
    pub fn removed(&self) -> usize {
        self.removed
    }

    pub fn done(&self) -> bool {
        matches!(self.next, Next::Done)
    }

    /// The build is what readers get; only rows nobody reads are left to remove.
    pub fn stored(&self) -> bool {
        matches!(self.next, Next::LookForUnread { then: None } | Next::Remove { then: None, .. } | Next::Done)
    }

    /// How long to leave the write lock free before the next step.
    pub fn pause(&mut self) -> Option<Duration> {
        let due = !self.done() && self.worked >= self.turn;
        due.then(|| {
            self.worked = Duration::ZERO;
            GAP
        })
    }

    /// The next step: at most one write transaction. After an error the write is over.
    pub fn step(&mut self, conn: &mut Connection) -> ApiResult<()> {
        let begun = Instant::now();
        let done = self.go_on(conn);
        self.worked += begun.elapsed();
        done
    }

    fn go_on(&mut self, conn: &mut Connection) -> ApiResult<()> {
        self.next = match std::mem::replace(&mut self.next, Next::Done) {
            Next::Look => {
                let found = self.look(conn)?;
                self.removed = found.stale.len();
                if self.changes.is_empty() && found.stale.is_empty() && found.moved.is_empty() {
                    Next::LookForUnread { then: None }
                } else {
                    Next::Change(found)
                }
            }
            Next::Change(found) => {
                if self.change(conn, &found)? {
                    Next::LookForUnread { then: None }
                } else {
                    Next::LookForUnread { then: Some(found) }
                }
            }
            Next::Copy(found) => Next::Fill { key: store::new_key(&self.ws), files: self.whole(conn, &found)?, file: 0, row: 0 },
            Next::Fill { key, files, file, row } => match self.fill(conn, &key, &files, (file, row))? {
                Some((file, row)) => Next::Fill { key, files, file, row },
                None => Next::Switch(key),
            },
            Next::Switch(key) => {
                let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
                store::set_head(&tx, &self.ws, &key, self.now)?;
                tx.commit()?;
                Next::LookForUnread { then: None }
            }
            Next::LookForUnread { then } => Next::Remove { keys: store::unread_keys(conn, &self.ws)?.into(), texts: None, then },
            Next::Remove { mut keys, texts, then } => match (keys.front(), texts) {
                (None, _) => then.map_or(Next::Done, Next::Copy),
                (Some(key), None) => {
                    let texts = texts_of(conn, key, |_| true)?;
                    Next::Remove { keys, texts: Some(texts), then }
                }
                (Some(key), Some(mut texts)) => {
                    let texts = if self.remove(conn, key, &mut texts)? {
                        keys.pop_front();
                        None
                    } else {
                        Some(texts)
                    };
                    Next::Remove { keys, texts, then }
                }
            },
            Next::Done => Next::Done,
        };
        Ok(())
    }

    /// The files whose rows are new.
    fn replaced(&self) -> HashSet<&str> {
        let new = self.changes.iter().filter(|c| matches!(c, Change::Replace { .. }));
        new.map(Change::rel_path).collect()
    }

    fn look(&self, conn: &mut Connection) -> ApiResult<Found> {
        let view = View::open(conn, &self.ws)?;
        let mut known: HashSet<String> = store::list_files(&view)?.into_iter().map(|f| f.rel_path).collect();
        let stale: Vec<String> = known.iter().filter(|p| !p.is_empty() && !self.keep.contains(*p)).cloned().collect();
        let replaced = self.replaced();
        let goes: HashSet<&str> = replaced.iter().copied().chain(stale.iter().map(String::as_str)).collect();
        let texts =
            if goes.iter().any(|p| known.contains(*p)) { texts_of(view.conn(), view.key(), |rel| goes.contains(rel))? } else { Vec::new() };
        known.retain(|p| !stale.contains(p));
        known.extend(replaced.iter().map(|p| p.to_string()));
        let mut moved = Vec::new();
        if !goes.is_empty() || self.resolve {
            for edge in store::all_edges(&view)? {
                if !goes.contains(edge.source.as_str()) {
                    let resolved = super::resolve_import(&edge.source, &edge.specifier, &known);
                    if resolved != edge.resolved {
                        moved.push((edge.id, resolved));
                    }
                }
            }
        }
        Ok(Found { key: view.key().to_string(), stale, known, texts, moved })
    }

    /// The change in one transaction; `false`, and nothing stored, when it would hold the write lock
    /// for too long.
    fn change(&self, conn: &mut Connection, found: &Found) -> ApiResult<bool> {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let begun = Instant::now();
        let late = || begun.elapsed() >= self.hold;
        let key = found.key.as_str();
        {
            let _quiet = NoTriggers::on(&tx)?;
            for text in &found.texts {
                if late() {
                    return Ok(false);
                }
                remove_text(&tx, text)?;
            }
            for rel in self.replaced().into_iter().chain(found.stale.iter().map(String::as_str)) {
                if late() {
                    return Ok(false);
                }
                for sql in [
                    "DELETE FROM repo_symbols WHERE workspace_path = ? AND rel_path = ?",
                    "DELETE FROM repo_edges WHERE workspace_path = ? AND source_rel_path = ?",
                    "DELETE FROM repo_files WHERE workspace_path = ? AND rel_path = ?",
                ] {
                    tx.prepare_cached(sql)?.execute([key, rel])?;
                }
            }
        }
        for change in &self.changes {
            if late() {
                return Ok(false);
            }
            match change {
                Change::Touch { rel_path, mtime_ms } => {
                    tx.prepare_cached("UPDATE repo_files SET mtime_ms = ?, indexed_at = ? WHERE workspace_path = ? AND rel_path = ?")?
                        .execute(params![mtime_ms, self.now, key, rel_path])?;
                }
                Change::Replace { file, symbols, edges } => {
                    insert_file(&tx, key, file)?;
                    for symbol in symbols {
                        if late() {
                            return Ok(false);
                        }
                        insert_symbol(&tx, key, &file.rel_path, symbol)?;
                    }
                    for edge in edges {
                        insert_edge(&tx, key, &file.rel_path, &edge_row(&file.rel_path, edge, &found.known))?;
                    }
                }
            }
        }
        for (id, resolved) in &found.moved {
            if late() {
                return Ok(false);
            }
            tx.prepare_cached("UPDATE repo_edges SET resolved_rel_path = ? WHERE id = ?")?.execute(params![resolved, id])?;
        }
        tx.commit()?;
        Ok(true)
    }

    /// Every file of the index as this build leaves it: the changed ones, and the others as stored.
    fn whole(&mut self, conn: &mut Connection, found: &Found) -> ApiResult<Vec<Whole>> {
        let view = View::open(conn, &self.ws)?;
        let mut touched = HashMap::new();
        let mut files = Vec::new();
        for change in std::mem::take(&mut self.changes) {
            match change {
                Change::Touch { rel_path, mtime_ms } => {
                    touched.insert(rel_path, mtime_ms);
                }
                Change::Replace { file, symbols, edges } => {
                    let edges = edges.iter().map(|e| edge_row(&file.rel_path, e, &found.known)).collect();
                    files.push(Whole { file, symbols, edges });
                }
            }
        }
        let mut stored: HashMap<String, Whole> = HashMap::new();
        {
            let new: HashSet<&str> = files.iter().map(|w| w.file.rel_path.as_str()).collect();
            for mut file in store::list_files(&view)? {
                if !found.known.contains(&file.rel_path) || new.contains(file.rel_path.as_str()) {
                    continue;
                }
                if let Some(mtime_ms) = touched.get(&file.rel_path) {
                    (file.mtime_ms, file.indexed_at) = (*mtime_ms, self.now);
                }
                stored.insert(file.rel_path.clone(), Whole { file, symbols: Vec::new(), edges: Vec::new() });
            }
        }
        for symbol in store::all_symbols(&view)? {
            if let Some(whole) = stored.get_mut(&symbol.rel_path) {
                whole.symbols.push(symbol.sym);
            }
        }
        for edge in store::all_edges(&view)? {
            if let Some(whole) = stored.get_mut(&edge.source) {
                let resolved = super::resolve_import(&edge.source, &edge.specifier, &found.known);
                whole.edges.push(EdgeRow { specifier: edge.specifier, names: names_text(&edge.names), kind: edge.kind, resolved });
            }
        }
        files.extend(stored.into_values());
        // The ids of the build before are still taken.
        for whole in &mut files {
            whole.file.id = format!("rf_{}", crate::util::uuid_prefix(12));
        }
        Ok(files)
    }

    /// Writes rows from (file, row of that file) on until the time is up; where to go on, or `None`
    /// when all are written. Row 0 is the file itself, then come its symbols, then its edges.
    fn fill(&self, conn: &mut Connection, key: &str, files: &[Whole], from: (usize, usize)) -> ApiResult<Option<(usize, usize)>> {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let begun = Instant::now();
        let (mut file, mut row) = from;
        while let Some(whole) = files.get(file) {
            let rel = &whole.file.rel_path;
            if row == 0 {
                insert_file(&tx, key, &whole.file)?;
            } else if let Some(symbol) = whole.symbols.get(row - 1) {
                insert_symbol(&tx, key, rel, symbol)?;
            } else if let Some(edge) = whole.edges.get(row - 1 - whole.symbols.len()) {
                insert_edge(&tx, key, rel, edge)?;
            }
            row += 1;
            if row > whole.symbols.len() + whole.edges.len() {
                (file, row) = (file + 1, 0);
            }
            if begun.elapsed() >= self.hold {
                break;
            }
        }
        tx.commit()?;
        Ok((file < files.len()).then_some((file, row)))
    }

    /// Removes rows of a key nobody reads until the time is up; `true` when none is left. The files
    /// go last: as long as one is there the key is found again.
    fn remove(&self, conn: &mut Connection, key: &str, texts: &mut Vec<(i64, String)>) -> ApiResult<bool> {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let begun = Instant::now();
        let mut left = true;
        {
            let _quiet = NoTriggers::on(&tx)?;
            'rows: {
                while let Some(text) = texts.pop() {
                    remove_text(&tx, &text)?;
                    if begun.elapsed() >= self.hold {
                        break 'rows;
                    }
                }
                for table in ["repo_symbols", "repo_edges", "repo_files"] {
                    let sql = format!("DELETE FROM {table} WHERE rowid IN (SELECT rowid FROM {table} WHERE workspace_path = ? LIMIT 100)");
                    while tx.prepare_cached(&sql)?.execute([key])? > 0 {
                        if begun.elapsed() >= self.hold {
                            break 'rows;
                        }
                    }
                }
                left = false;
            }
        }
        tx.commit()?;
        Ok(!left)
    }
}

impl Change {
    fn rel_path(&self) -> &str {
        match self {
            Change::Replace { file, .. } => &file.rel_path,
            Change::Touch { rel_path, .. } => rel_path,
        }
    }
}

/// Keeps the triggers of this connection off while it lives. The shared schema's trigger removes a
/// deleted symbol's full-text row by `symbol_id`, which has no index: every symbol would cost a look
/// at the full-text rows of all projects. Here those rows go by their row ids, found beforehand.
struct NoTriggers<'a>(&'a Connection);

impl<'a> NoTriggers<'a> {
    fn on(tx: &'a Transaction) -> ApiResult<NoTriggers<'a>> {
        tx.set_db_config(DbConfig::SQLITE_DBCONFIG_ENABLE_TRIGGER, false)?;
        Ok(NoTriggers(tx))
    }
}

impl Drop for NoTriggers<'_> {
    fn drop(&mut self) {
        let _ = self.0.set_db_config(DbConfig::SQLITE_DBCONFIG_ENABLE_TRIGGER, true);
    }
}

/// The full-text rows of `key` whose file is `wanted`.
fn texts_of(conn: &Connection, key: &str, wanted: impl Fn(&str) -> bool) -> ApiResult<Vec<(i64, String)>> {
    let mut stmt = conn.prepare_cached("SELECT rowid, symbol_id, rel_path FROM repo_symbols_fts WHERE workspace_path = ?")?;
    let rows = stmt.query_map([key], |r| Ok((r.get(0)?, r.get(1)?, r.get::<_, String>(2)?)))?.collect::<Result<Vec<_>, _>>()?;
    Ok(rows.into_iter().filter(|(_, _, rel)| wanted(rel)).map(|(row, id, _)| (row, id)).collect())
}

/// By row id, and only if it is still that symbol's row.
fn remove_text(conn: &Connection, (row, id): &(i64, String)) -> ApiResult<()> {
    conn.prepare_cached("DELETE FROM repo_symbols_fts WHERE rowid = ? AND symbol_id = ?")?.execute(params![row, id])?;
    Ok(())
}

fn names_text(names: &[String]) -> String {
    serde_json::to_string(names).unwrap_or_else(|_| "[]".into())
}

fn edge_row(source: &str, edge: &Edge, known: &HashSet<String>) -> EdgeRow {
    EdgeRow {
        specifier: edge.specifier.clone(),
        names: names_text(&edge.names),
        kind: edge.kind.to_string(),
        resolved: super::resolve_import(source, &edge.specifier, known),
    }
}

fn insert_file(conn: &Connection, key: &str, file: &FileRec) -> ApiResult<()> {
    conn.prepare_cached(
        "INSERT INTO repo_files (id, workspace_path, rel_path, language, size_bytes, line_count, mtime_ms, content_hash, \
         imports_count, exports_count, summary, indexed_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )?
    .execute(params![
        file.id,
        key,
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
    Ok(())
}

/// With its full-text row, which the schema's trigger adds.
fn insert_symbol(conn: &Connection, key: &str, rel: &str, s: &Symbol) -> ApiResult<()> {
    let id = format!("sym_{}", crate::util::uuid_prefix(12));
    conn.prepare_cached(
        "INSERT INTO repo_symbols (id, workspace_path, rel_path, name, qualified_name, kind, signature, start_line, end_line, \
         exported, doc_summary) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )?
    .execute(params![
        id,
        key,
        rel,
        s.name,
        s.qualified_name,
        s.kind,
        s.signature,
        s.start_line,
        s.end_line,
        s.exported as i64,
        s.doc_summary
    ])?;
    Ok(())
}

fn insert_edge(conn: &Connection, key: &str, rel: &str, edge: &EdgeRow) -> ApiResult<()> {
    let id = format!("edge_{}", crate::util::uuid_prefix(12));
    conn.prepare_cached(
        "INSERT INTO repo_edges (id, workspace_path, source_rel_path, target_specifier, resolved_rel_path, imported_names_json, kind) \
         VALUES (?, ?, ?, ?, ?, ?, ?)",
    )?
    .execute(params![id, key, rel, edge.specifier, edge.resolved, edge.names, edge.kind])?;
    Ok(())
}

/// All steps in a row, for tests.
#[cfg(test)]
pub(super) fn apply(
    conn: &mut Connection,
    ws: &str,
    changes: Vec<Change>,
    keep: &HashSet<String>,
    now: i64,
    resolve: bool,
) -> ApiResult<usize> {
    let mut write = Write::new(ws, changes, keep.clone(), now, resolve);
    while !write.done() {
        write.step(conn)?;
    }
    Ok(write.removed())
}

#[cfg(test)]
#[path = "write_tests.rs"]
mod tests;
