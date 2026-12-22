//! Quarantined work trees (design `stage1-process-containment.md` 3.4; TS
//! `pty/worktree-quarantine.ts` and the quarantine parts of `pty/worktree-manager.ts`).
//!
//! A folder the kernel made for a worker (`<data>/worktrees/<session>/<thread>`) or for a run's
//! candidate (`<temp>/agentoffice-run-*/checkout`) is quarantined when processes may still be
//! inside it: it is then neither cleaned up nor reused, and a rework moves to `<thread>-r2` …
//! The list is the `worktree_quarantine:v1` row of `app_settings` (same key and format as the TS
//! kernel, extra fields kept), registered by [`clean_up_on_start`]; until then (unit tests) it
//! lives in memory only.
//!
//! Occupancy is probed, never assumed: POSIX lists the processes whose current directory is in
//! the folder, Windows tries to rename the folder (`contain`). Processes found are only reported,
//! never signalled. A folder that cannot be probed counts as occupied. Recorded pids are never
//! used to decide anything: reclaiming looks at the folder again.
//!
//! Reclaiming ([`Worktrees::reclaim_quarantined`]) runs once per start, before the prune of
//! leftover work trees: entries whose folder is gone leave the list, idle folders are removed and
//! then leave the list, the rest stay. It removes only folders the kernel itself makes (see
//! [`managed`]); an entry naming anything else leaves the list and its folder is not touched.

use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, Weak};

use rusqlite::{Connection, OptionalExtension, TransactionBehavior};
use serde_json::{Map, Value, json};

#[cfg(test)]
use crate::error::ApiError;
use crate::logging;
use crate::orchestrator::orphans;
use crate::server::{AppState, Shared};
use crate::worktree::{self, Worktrees};

/// The `app_settings` key, shared with the TS kernel.
pub const SETTINGS_KEY: &str = "worktree_quarantine:v1";

/// Why a folder was quarantined (the optional `kind` field; the TS kernel ignores it).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// The worker's process tree could not be confirmed dead in time.
    #[allow(dead_code)] // Written by the exit confirmation (K5).
    Unconfirmed,
    /// Processes were found inside the folder when it was to be removed or reused.
    Outsider,
    /// The kernel stopped while the worker's exit was still unconfirmed.
    #[allow(dead_code)] // Written by the exit confirmation's shutdown step (K5).
    Shutdown,
}

impl Kind {
    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Unconfirmed => "unconfirmed",
            Kind::Outsider => "outsider",
            Kind::Shutdown => "shutdown",
        }
    }
}

/// The folder to quarantine and what reclaiming it later needs.
#[derive(Debug, Clone, Default)]
pub struct Target {
    pub path: PathBuf,
    /// The repository the work tree belongs to (its registration is removed on reclaim).
    pub workspace_path: PathBuf,
    /// The kernel's branch of the work tree; deleted on reclaim. `None` keeps the branch.
    pub branch_name: Option<String>,
    pub thread_id: Option<String>,
}

/// One valid list entry: `{path, workspacePath, branchName?, reason, pids, at}` plus whatever
/// else it carries (kept when the list is rewritten).
#[derive(Debug, Clone, PartialEq)]
pub struct Entry(Map<String, Value>);

impl Entry {
    /// The TS schema (zod, not strict): invalid entries are dropped.
    fn parse(value: &Value) -> Option<Entry> {
        let map = value.as_object()?;
        let text = |key: &str| map.get(key).and_then(Value::as_str).is_some_and(|s| !s.is_empty());
        let integer = |v: &Value| v.is_i64() || v.is_u64() || v.as_f64().is_some_and(|f| f.fract() == 0.0);
        let valid = text("path")
            && text("workspacePath")
            && (!map.contains_key("branchName") || text("branchName"))
            && map.get("reason").is_some_and(Value::is_string)
            && map.get("pids").and_then(Value::as_array).is_some_and(|p| p.iter().all(integer))
            && map.get("at").is_some_and(Value::is_number);
        valid.then(|| Entry(map.clone()))
    }

    fn str(&self, key: &str) -> &str {
        self.0.get(key).and_then(Value::as_str).unwrap_or_default()
    }

    pub fn path(&self) -> &str {
        self.str("path")
    }

    pub fn workspace_path(&self) -> &str {
        self.str("workspacePath")
    }

    pub fn branch_name(&self) -> Option<&str> {
        self.0.get("branchName").and_then(Value::as_str)
    }

    #[cfg(test)]
    pub fn reason(&self) -> &str {
        self.str("reason")
    }

    #[cfg(test)]
    pub fn kind(&self) -> Option<&str> {
        self.0.get("kind").and_then(Value::as_str)
    }

    #[cfg(test)]
    pub fn fields_for_test(&self) -> Map<String, Value> {
        self.0.clone()
    }

    #[cfg(test)]
    pub fn pids(&self) -> Vec<i64> {
        self.0.get("pids").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_f64).map(|f| f as i64).collect()
    }
}

/// Parses the stored text. Unreadable text or a non-array is an empty list; invalid entries are
/// dropped. The second value describes the problem, if any (logged once by the caller).
fn parse_list(text: Option<&str>) -> (Vec<Entry>, Option<String>) {
    let Some(text) = text else { return (Vec::new(), None) };
    let raw: Value = match serde_json::from_str(text) {
        Ok(raw) => raw,
        Err(error) => return (Vec::new(), Some(format!("读取失败或内容损坏，按空清单处理：{error}"))),
    };
    let Some(items) = raw.as_array() else {
        let kind = match raw {
            Value::Null => "null",
            Value::Bool(_) => "boolean",
            Value::Number(_) => "number",
            Value::String(_) => "string",
            _ => "object",
        };
        return (Vec::new(), Some(format!("内容不是数组（{kind}），按空清单处理")));
    };
    let entries: Vec<Entry> = items.iter().filter_map(Entry::parse).collect();
    let dropped = items.len() - entries.len();
    let problem = (dropped > 0).then(|| format!("丢弃 {dropped} 条无效条目，保留 {} 条", entries.len()));
    (entries, problem)
}

fn serialize(entries: &[Entry]) -> String {
    Value::Array(entries.iter().map(|e| Value::Object(e.0.clone())).collect()).to_string()
}

/// Pauses between attempts when another connection still holds the write lock after this
/// connection's busy timeout; the number of attempts is this length + 1.
const BUSY_BACKOFF: [std::time::Duration; 4] = [
    std::time::Duration::from_millis(100),
    std::time::Duration::from_millis(250),
    std::time::Duration::from_millis(500),
    std::time::Duration::from_millis(1000),
];

/// Per-attempt SQLite busy timeout inside a quarantine write so 5 attempts hold the database
/// thread for at most ~5 s total (matching the connection's default timeout).
const ATTEMPT_BUSY_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(1);

/// Fallback timeout restored if reading the connection's prior `PRAGMA busy_timeout` fails.
const DEFAULT_BUSY_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);

fn read_busy_timeout_ms(conn: &Connection) -> rusqlite::Result<u64> {
    let ms: i64 = conn.pragma_query_value(None, "busy_timeout", |row| row.get(0))?;
    Ok(ms.max(0) as u64)
}

/// Temporarily caps `conn`'s SQLite busy timeout for one attempt and restores it on drop.
struct BusyTimeoutGuard<'a> {
    conn: &'a mut Connection,
    previous: std::time::Duration,
}

impl<'a> BusyTimeoutGuard<'a> {
    fn enter(conn: &'a mut Connection, limit: std::time::Duration) -> rusqlite::Result<Self> {
        let previous = read_busy_timeout_ms(conn).map(std::time::Duration::from_millis).unwrap_or(DEFAULT_BUSY_TIMEOUT);
        conn.busy_timeout(limit.min(previous))?;
        Ok(Self { conn, previous })
    }
}

impl Drop for BusyTimeoutGuard<'_> {
    fn drop(&mut self) {
        let _ = self.conn.busy_timeout(self.previous);
    }
}

enum Attempt<V> {
    Done(V),
    Busy(String),
    Failed(String),
}

fn is_busy(error: &rusqlite::Error) -> bool {
    matches!(
        error,
        rusqlite::Error::SqliteFailure(err, _)
            if matches!(err.code, rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked)
    )
}

fn read_row_raw(conn: &Connection) -> rusqlite::Result<Option<String>> {
    conn.query_row("SELECT value_json FROM app_settings WHERE key = ?", [SETTINGS_KEY], |row| row.get(0)).optional()
}

fn write_row_raw(conn: &Connection, text: &str) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT OR REPLACE INTO app_settings (key, value_json, updated_at) VALUES (?, ?, ?)",
        rusqlite::params![SETTINGS_KEY, text, crate::util::now_ms()],
    )?;
    Ok(())
}

#[cfg(test)]
fn read_row(conn: &Connection) -> Result<Option<String>, ApiError> {
    Ok(read_row_raw(conn)?)
}

#[cfg(test)]
fn write_row(conn: &Connection, text: &str) -> Result<(), ApiError> {
    write_row_raw(conn, text)?;
    Ok(())
}

enum Backend {
    Memory(Option<String>),
    Database(Weak<AppState>),
}

struct Inner {
    backend: Mutex<Backend>,
    /// The last read problem logged; the same problem is logged once until a read is clean.
    last_problem: Mutex<Option<String>>,
    /// Entries that could not be persisted to SQLite; kept quarantined in this process and flushed
    /// on the next successful database write.
    pending: Mutex<Vec<Entry>>,
    #[cfg(test)]
    warn_count: std::sync::atomic::AtomicUsize,
    #[cfg(test)]
    db_attempts: std::sync::atomic::AtomicUsize,
    #[cfg(test)]
    attempt_busy_timeout_ms: std::sync::atomic::AtomicU64,
    #[cfg(test)]
    db_busy_timeout_total_ms: std::sync::atomic::AtomicU64,
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|p| p.into_inner())
}

/// A handle to the quarantine list. Clones share the list.
#[derive(Clone)]
pub struct Quarantine(Arc<Inner>);

impl Quarantine {
    /// A list kept in memory only.
    pub fn memory() -> Quarantine {
        Quarantine::memory_with(None)
    }

    /// A memory list that starts from `text` as stored (tests: what the TS kernel wrote, or junk).
    pub fn memory_with(text: Option<&str>) -> Quarantine {
        Quarantine(Arc::new(Inner {
            backend: Mutex::new(Backend::Memory(text.map(str::to_string))),
            last_problem: Mutex::new(None),
            pending: Mutex::new(Vec::new()),
            #[cfg(test)]
            warn_count: std::sync::atomic::AtomicUsize::new(0),
            #[cfg(test)]
            db_attempts: std::sync::atomic::AtomicUsize::new(0),
            #[cfg(test)]
            attempt_busy_timeout_ms: std::sync::atomic::AtomicU64::new(ATTEMPT_BUSY_TIMEOUT.as_millis() as u64),
            #[cfg(test)]
            db_busy_timeout_total_ms: std::sync::atomic::AtomicU64::new(0),
        }))
    }

    /// The process-wide list every [`Worktrees::new`] uses: in memory until [`clean_up_on_start`]
    /// points it at the database.
    pub fn global() -> Quarantine {
        static GLOBAL: OnceLock<Quarantine> = OnceLock::new();
        GLOBAL.get_or_init(Quarantine::memory).clone()
    }

    /// Test-only per-data-dir memory list used by [`Worktrees::new`] under `cfg(test)` so
    /// concurrent unit tests with distinct `data_dir`s never share [`Quarantine::global`].
    /// Entries accumulate in this map for the lifetime of the test process, which is acceptable
    /// in unit tests.
    #[cfg(test)]
    pub(crate) fn for_data_dir_for_test(data_dir: &Path) -> Quarantine {
        use std::collections::HashMap;
        static BY_DATA_DIR: OnceLock<Mutex<HashMap<Vec<String>, Quarantine>>> = OnceLock::new();
        let map = BY_DATA_DIR.get_or_init(|| Mutex::new(HashMap::new()));
        lock(map).entry(path_key(data_dir)).or_insert_with(Quarantine::memory).clone()
    }

    fn use_database(&self, state: &Shared) {
        *lock(&self.0.backend) = Backend::Database(Arc::downgrade(state));
    }

    fn is_shutting_down(&self) -> bool {
        let weak = match &*lock(&self.0.backend) {
            Backend::Memory(_) => return false,
            Backend::Database(weak) => weak.clone(),
        };
        weak.upgrade().is_none_or(|state| state.orchestrator.shutting_down())
    }

    fn warn(&self, message: &str, fields: Value) {
        #[cfg(test)]
        self.0.warn_count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        logging::warn("WORKTREE", message, fields);
    }

    #[cfg(test)]
    pub fn warn_count_for_test(&self) -> usize {
        self.0.warn_count.load(std::sync::atomic::Ordering::SeqCst)
    }

    #[cfg(test)]
    pub fn db_attempts_for_test(&self) -> usize {
        self.0.db_attempts.load(std::sync::atomic::Ordering::SeqCst)
    }

    #[cfg(test)]
    pub fn set_attempt_busy_timeout_for_test(&self, timeout: std::time::Duration) {
        self.0.attempt_busy_timeout_ms.store(timeout.as_millis() as u64, std::sync::atomic::Ordering::SeqCst);
    }

    #[cfg(test)]
    pub fn db_busy_timeout_total_ms_for_test(&self) -> u64 {
        self.0.db_busy_timeout_total_ms.load(std::sync::atomic::Ordering::SeqCst)
    }

    fn attempt_busy_timeout(&self) -> std::time::Duration {
        #[cfg(test)]
        {
            std::time::Duration::from_millis(self.0.attempt_busy_timeout_ms.load(std::sync::atomic::Ordering::SeqCst))
        }
        #[cfg(not(test))]
        {
            ATTEMPT_BUSY_TIMEOUT
        }
    }

    fn note(&self, problem: Option<String>) {
        let mut last = lock(&self.0.last_problem);
        match problem {
            Some(problem) if last.as_deref() != Some(problem.as_str()) => {
                self.warn(&format!("工作树隔离清单{problem}"), json!({}));
                *last = Some(problem);
            }
            Some(_) => {}
            None => *last = None,
        }
    }

    /// Reads the list without taking a SQLite write lock.
    async fn read_only<T, F>(&self, inspect: F) -> Result<T, String>
    where
        T: Send + 'static,
        F: FnOnce(&[Entry]) -> T + Send + 'static,
    {
        let weak = match &*lock(&self.0.backend) {
            Backend::Memory(text) => {
                let (entries, problem) = parse_list(text.as_deref());
                let out = inspect(&entries);
                self.note(problem);
                return Ok(out);
            }
            Backend::Database(weak) => weak.clone(),
        };
        let Some(state) = weak.upgrade() else { return Err("数据库不可用".into()) };
        let done = state
            .db
            .call(move |conn| match read_row_raw(conn) {
                Ok(text) => {
                    let (entries, problem) = parse_list(text.as_deref());
                    let out = inspect(&entries);
                    Ok(Ok((out, problem)))
                }
                Err(error) => Ok(Err(error.to_string())),
            })
            .await;
        match done {
            Ok(Ok((out, problem))) => {
                self.note(problem);
                Ok(out)
            }
            Ok(Err(error)) => Err(error),
            Err(error) => Err(error.message),
        }
    }

    /// Reads the list, lets `change` edit it and writes it back when `change` says so, all inside
    /// a `BEGIN IMMEDIATE` SQLite transaction so concurrent writers in separate processes (e.g. the
    /// HTTP kernel and an `--mcp-stdio` process) serialize on the database write lock and never
    /// lose each other's updates.
    async fn transact<T, F>(&self, change: F) -> Result<T, String>
    where
        T: Send + 'static,
        F: Fn(&mut Vec<Entry>) -> (T, bool) + Clone + Send + 'static,
    {
        let weak = match &mut *lock(&self.0.backend) {
            Backend::Memory(text) => {
                let (mut entries, problem) = parse_list(text.as_deref());
                let (out, changed) = change(&mut entries);
                if changed {
                    *text = Some(serialize(&entries));
                }
                self.note(problem);
                return Ok(out);
            }
            Backend::Database(weak) => weak.clone(),
        };
        let Some(state) = weak.upgrade() else { return Err("数据库不可用".into()) };
        for (attempt, delay) in BUSY_BACKOFF.iter().copied().map(Some).chain(std::iter::once(None)).enumerate() {
            let pending_snapshot = lock(&self.0.pending).clone();
            let flushed_keys: Vec<Vec<String>> = pending_snapshot.iter().map(|e| path_key(Path::new(e.path()))).collect();
            let step = change.clone();
            let attempt_timeout = self.attempt_busy_timeout();
            #[cfg(test)]
            let inner_for_wait = Arc::clone(&self.0);
            let done = state
                .db
                .call(move |conn| {
                    let outcome: rusqlite::Result<(T, Option<String>)> = (|| {
                        let guard = BusyTimeoutGuard::enter(conn, attempt_timeout)?;
                        #[cfg(test)]
                        if let Ok(active_ms) = read_busy_timeout_ms(guard.conn) {
                            inner_for_wait.db_busy_timeout_total_ms.fetch_add(active_ms, std::sync::atomic::Ordering::SeqCst);
                        }
                        let tx = guard.conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
                        let text = read_row_raw(&tx)?;
                        let (mut entries, problem) = parse_list(text.as_deref());
                        let mut changed = false;
                        if !pending_snapshot.is_empty() {
                            for item in pending_snapshot {
                                let key = path_key(Path::new(item.path()));
                                entries.retain(|e| path_key(Path::new(e.path())) != key);
                                entries.push(item);
                            }
                            changed = true;
                        }
                        let (out, edit_changed) = step(&mut entries);
                        if changed || edit_changed {
                            write_row_raw(&tx, &serialize(&entries))?;
                        }
                        tx.commit()?;
                        Ok((out, problem))
                    })();
                    Ok(match outcome {
                        Ok(value) => Attempt::Done(value),
                        Err(error) if is_busy(&error) => Attempt::Busy(error.to_string()),
                        Err(error) => Attempt::Failed(error.to_string()),
                    })
                })
                .await;
            #[cfg(test)]
            self.0.db_attempts.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            match done {
                Ok(Attempt::Done((out, problem))) => {
                    if !flushed_keys.is_empty() {
                        lock(&self.0.pending).retain(|e| !flushed_keys.contains(&path_key(Path::new(e.path()))));
                    }
                    self.note(problem);
                    return Ok(out);
                }
                Ok(Attempt::Busy(reason)) => match delay {
                    Some(delay) if !self.is_shutting_down() => tokio::time::sleep(delay).await,
                    _ => return Err(format!("数据库忙（SQLITE_BUSY），已尝试 {} 次：{reason}", attempt + 1)),
                },
                Ok(Attempt::Failed(reason)) => return Err(reason),
                Err(error) => return Err(error.message),
            }
        }
        unreachable!("retry loop returns on the final attempt")
    }

    /// The valid entries; an unreadable list is empty (and logged once).
    pub async fn list(&self) -> Vec<Entry> {
        let mut entries = match self.read_only(|entries| entries.to_vec()).await {
            Ok(entries) => entries,
            Err(error) => {
                self.note(Some(format!("读取失败，按空清单处理：{error}")));
                Vec::new()
            }
        };
        let pending = lock(&self.0.pending).clone();
        for item in pending {
            let key = path_key(Path::new(item.path()));
            if !entries.iter().any(|e| path_key(Path::new(e.path())) == key) {
                entries.push(item);
            }
        }
        entries
    }

    pub async fn contains(&self, path: &Path) -> bool {
        let key = path_key(path);
        self.list().await.iter().any(|e| path_key(Path::new(e.path())) == key)
    }

    /// Adds `fields` (which must hold a valid entry), replacing an entry for the same folder.
    async fn insert(&self, fields: Map<String, Value>) -> Result<(), String> {
        let entry = Entry::parse(&Value::Object(fields)).ok_or("invalid quarantine entry")?;
        let key = path_key(Path::new(entry.path()));
        let fallback = entry.clone();
        let fallback_key = key.clone();
        let result = self
            .transact(move |entries| {
                entries.retain(|e| path_key(Path::new(e.path())) != key);
                entries.push(entry.clone());
                ((), true)
            })
            .await;
        if result.is_err() && matches!(*lock(&self.0.backend), Backend::Database(_)) {
            let mut pending = lock(&self.0.pending);
            pending.retain(|e| path_key(Path::new(e.path())) != fallback_key);
            pending.push(fallback);
        }
        result
    }

    /// Removes the entry for `path`, if any.
    pub async fn remove(&self, path: &Path) -> Result<(), String> {
        let key = path_key(path);
        lock(&self.0.pending).retain(|e| path_key(Path::new(e.path())) != key);
        self.transact(move |entries| {
            let before = entries.len();
            entries.retain(|e| path_key(Path::new(e.path())) != key);
            ((), entries.len() != before)
        })
        .await
    }
}

// ---------------------------------------------------------------------------------------------
// Paths

/// `path` without the Windows `\\?\` (or `\\?\UNC\`) prefix that `canonicalize` adds.
fn plain(path: &Path) -> PathBuf {
    let text = path.to_string_lossy();
    if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
        return PathBuf::from(format!(r"\\{rest}"));
    }
    if let Some(rest) = text.strip_prefix(r"\\?\") {
        return PathBuf::from(rest);
    }
    path.to_path_buf()
}

/// Absolute, `.` and `..` folded by text, separators made native.
fn lexical(path: &Path) -> PathBuf {
    let path = plain(path);
    let absolute = if path.is_absolute() { path } else { std::env::current_dir().map(|d| d.join(&path)).unwrap_or(path) };
    let mut out = PathBuf::new();
    for part in absolute.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// The form paths are stored and compared in: absolute, real (links and Windows short names
/// resolved as far as the path exists), without the `\\?\` prefix (as `git_run::realpath`).
pub fn resolve(path: &Path) -> PathBuf {
    let path = lexical(path);
    // The deepest part that exists is resolved; the missing rest is appended as written.
    let mut rest = Vec::new();
    let mut existing = path.as_path();
    loop {
        if let Ok(real) = std::fs::canonicalize(existing) {
            let mut out = plain(&real);
            out.extend(rest.iter().rev());
            return out;
        }
        match (existing.parent(), existing.file_name()) {
            (Some(parent), Some(name)) => {
                rest.push(name.to_os_string());
                existing = parent;
            }
            _ => return path,
        }
    }
}

/// The components of the resolved path, compared without case on Windows (NTFS folders are not
/// case sensitive there; elsewhere they are compared exactly).
fn parts(path: &Path) -> Vec<String> {
    resolve(path)
        .components()
        .filter(|c| !matches!(c, Component::RootDir))
        .map(|c| {
            let text = c.as_os_str().to_string_lossy().into_owned();
            if cfg!(windows) { text.to_lowercase() } else { text }
        })
        .collect()
}

/// Two paths name the same folder when their keys are equal.
pub fn path_key(path: &Path) -> Vec<String> {
    parts(path)
}

/// Which kind of kernel-made folder a path is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Managed {
    /// `<worktrees>/<session>/<thread>`.
    Worktree,
    /// `<temp>/agentoffice-run-*/checkout`.
    Candidate,
}

/// Whether `path` is a folder the kernel itself makes, and which (TS `isManagedPath`, narrowed to
/// the exact depth the kernel uses). `worktrees` is `<data>/worktrees`, when known.
pub fn managed(path: &Path, worktrees: Option<&Path>) -> Option<Managed> {
    let target = parts(path);
    if let Some(base) = worktrees {
        let base = parts(base);
        if target.len() == base.len() + 2 && target.starts_with(&base) && target[base.len()..].iter().all(|id| worktree::valid_id(id)) {
            return Some(Managed::Worktree);
        }
    }
    let temp = parts(&std::env::temp_dir());
    if target.len() == temp.len() + 2 && target.starts_with(&temp) {
        let scratch = &target[temp.len()];
        if target[temp.len() + 1] == "checkout" && scratch.starts_with(orphans::PREFIX) && scratch.len() > orphans::PREFIX.len() {
            return Some(Managed::Candidate);
        }
    }
    None
}

// ---------------------------------------------------------------------------------------------
// Occupancy

/// What the occupancy probe found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Occupancy {
    Missing,
    Idle,
    /// Held by processes (POSIX names them; the Windows probe cannot, so `pids` is empty there).
    InUse(Vec<u32>),
    /// The probe failed; treated as occupied.
    Unknown(String),
}

fn probe_now(dir: &Path) -> Occupancy {
    #[cfg(unix)]
    let found = contain::posix::dir_use(dir);
    #[cfg(windows)]
    let found = contain::windows::probe_folder(dir);
    match found {
        Ok(contain::common::DirUse::Idle) => Occupancy::Idle,
        Ok(contain::common::DirUse::Missing(_)) => Occupancy::Missing,
        Ok(contain::common::DirUse::InUse { pids }) => Occupancy::InUse(pids),
        Err(error) => Occupancy::Unknown(error.to_string()),
    }
}

/// Probes `dir` off the runtime threads (the Windows probe may wait up to about 5 s).
pub async fn occupancy(dir: &Path) -> Occupancy {
    let dir = dir.to_path_buf();
    tokio::task::spawn_blocking(move || probe_now(&dir)).await.unwrap_or_else(|e| Occupancy::Unknown(e.to_string()))
}

// ---------------------------------------------------------------------------------------------
// Quarantining

fn text(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

/// Adds `target` to `list` when it is a kernel-made folder. `false` when it is not (nothing is
/// written) or the list could not be written.
async fn add(list: &Quarantine, worktrees: Option<&Path>, target: &Target, kind: Kind, reason: &str, pids: &[u32]) -> bool {
    if managed(&target.path, worktrees).is_none() {
        logging::warn("WORKTREE", "不是内核建的目录，不隔离", json!({ "path": text(&target.path) }));
        return false;
    }
    let path = resolve(&target.path);
    let mut fields = Map::new();
    fields.insert("path".into(), json!(text(&path)));
    fields.insert("workspacePath".into(), json!(text(&resolve(&target.workspace_path))));
    if let Some(branch) = target.branch_name.as_deref().filter(|b| !b.is_empty()) {
        fields.insert("branchName".into(), json!(branch));
    }
    fields.insert("reason".into(), json!(reason));
    fields.insert("pids".into(), json!(pids));
    fields.insert("at".into(), json!(crate::util::now_ms()));
    if let Some(thread) = &target.thread_id {
        fields.insert("threadId".into(), json!(thread));
    }
    fields.insert("kind".into(), json!(kind.as_str()));
    fields.insert("kernel".into(), json!("rust"));
    match list.insert(fields).await {
        Ok(()) => {
            logging::warn(
                "WORKTREE",
                &format!("工作树已隔离：{}；{reason}", text(&path)),
                json!({ "path": text(&path), "kind": kind.as_str(), "pids": pids }),
            );
            true
        }
        Err(error) => {
            logging::warn(
                "WORKTREE",
                "工作树隔离清单写入失败，已在本进程内保留隔离，待数据库可写时补写",
                json!({ "path": text(&path), "error": error }),
            );
            false
        }
    }
}

/// TS `guardOccupied`: before `action` (removing or reusing the folder), a quarantined folder is
/// skipped and an occupied one (or one that cannot be probed) is quarantined. `true` means the
/// folder must be left as it is. Processes found are only reported.
async fn guard(list: &Quarantine, worktrees: Option<&Path>, target: &Target, action: &str) -> bool {
    if list.contains(&target.path).await {
        logging::warn("WORKTREE", &format!("工作树处于隔离中，跳过{action}"), json!({ "path": text(&target.path) }));
        return true;
    }
    let (reason, pids) = match occupancy(&target.path).await {
        Occupancy::Missing | Occupancy::Idle => return false,
        Occupancy::InUse(pids) => (format!("{action}前发现进程仍停留在工作树内"), pids),
        Occupancy::Unknown(error) => (format!("{action}前无法检查工作树内的进程（{error}）"), Vec::new()),
    };
    logging::warn("WORKTREE", &format!("{reason}（仅报告，未结束）"), json!({ "path": text(&target.path), "pids": pids }));
    add(list, worktrees, target, Kind::Outsider, &reason, &pids).await;
    true
}

/// The check `RunIntegration::close` makes before removing its candidate (TS
/// `guardCandidateRemoval`). `true`: the candidate is quarantined or occupied and must stay.
pub async fn guard_candidate(execution_path: &Path, workspace_path: &Path) -> bool {
    let target = Target { path: execution_path.into(), workspace_path: workspace_path.into(), ..Target::default() };
    guard(&Quarantine::global(), None, &target, "移除候选工作树").await
}

/// Quarantines a worker's folder (for the exit confirmation: `Unconfirmed`, `Shutdown`, or
/// `Outsider` when someone else is inside). `false` when the folder is not one the kernel makes
/// or the list could not be written.
#[allow(dead_code)] // Called by the exit confirmation (K5).
pub async fn quarantine(state: &Shared, target: &Target, kind: Kind, reason: &str, pids: &[u32]) -> bool {
    Worktrees::new(&state.data_dir).quarantine(target, kind, reason, pids).await
}

/// What [`Worktrees::reclaim_quarantined`] did.
#[derive(Debug, Default, PartialEq)]
pub struct Reclaimed {
    /// Entries that left the list (folder removed or already gone).
    pub reclaimed: Vec<String>,
    /// Entries that stay (folder still occupied, not probeable or not removable).
    pub kept: Vec<String>,
    /// Entries that named a folder the kernel does not make: dropped, folder untouched.
    pub dropped: Vec<String>,
}

/// The repository a linked work tree belongs to, from its `.git` file.
pub fn owning_repository(dir: &Path) -> Option<PathBuf> {
    let meta = std::fs::symlink_metadata(dir.join(".git")).ok()?;
    if !meta.is_file() || meta.len() > 4096 {
        return None;
    }
    let content = std::fs::read_to_string(dir.join(".git")).ok()?;
    let gitdir = Path::new(content.lines().next()?.strip_prefix("gitdir:")?.trim());
    let worktrees = gitdir.parent()?;
    if worktrees.file_name()? != "worktrees" {
        return None;
    }
    let common = worktrees.parent()?;
    if common.file_name()? == ".git" { common.parent().map(Path::to_path_buf) } else { Some(common.to_path_buf()) }
}

impl Worktrees {
    /// Whether `path` is a kernel-made folder (a work tree under this data folder or a candidate).
    pub fn managed(&self, path: &Path) -> Option<Managed> {
        managed(path, Some(self.base()))
    }

    pub async fn is_quarantined(&self, path: &Path) -> bool {
        self.quarantine_list().contains(path).await
    }

    /// TS `quarantineWorktree`: from now on the folder is neither cleaned up nor reused.
    pub async fn quarantine(&self, target: &Target, kind: Kind, reason: &str, pids: &[u32]) -> bool {
        add(self.quarantine_list(), Some(self.base()), target, kind, reason, pids).await
    }

    /// See [`guard`].
    pub(crate) async fn guard(&self, target: &Target, action: &str) -> bool {
        guard(self.quarantine_list(), Some(self.base()), target, action).await
    }

    /// Restart reclaim (design 3.4 "重启回收", TS `reclaimQuarantined`).
    pub async fn reclaim_quarantined(&self) -> Reclaimed {
        let list = self.quarantine_list();
        let mut done = Reclaimed::default();
        if list.is_shutting_down() {
            return done;
        }
        for entry in list.list().await {
            if list.is_shutting_down() {
                break;
            }
            let path = PathBuf::from(entry.path());
            let shown = entry.path().to_string();
            let Some(kind) = self.managed(&path) else {
                if list.is_shutting_down() {
                    break;
                }
                list.warn("隔离清单里的路径不是内核建的目录，移出清单，目录不动", json!({ "path": shown }));
                let _ = list.remove(&path).await;
                done.dropped.push(shown);
                continue;
            };
            match occupancy(&path).await {
                Occupancy::Missing => {
                    if list.is_shutting_down() {
                        break;
                    }
                    self.finish_reclaimed_metadata(&entry, &path, kind, true).await;
                    if list.is_shutting_down() {
                        break;
                    }
                    if list.remove(&path).await.is_ok() {
                        logging::info("WORKTREE", &format!("隔离目录已不存在，移出清单：{shown}"), json!({}));
                        done.reclaimed.push(shown);
                    } else {
                        done.kept.push(shown);
                    }
                }
                Occupancy::InUse(pids) => {
                    if list.is_shutting_down() {
                        break;
                    }
                    list.warn(&format!("隔离目录内仍有进程（仅报告，未结束），继续隔离：{shown}"), json!({ "pids": pids }));
                    done.kept.push(shown);
                }
                Occupancy::Unknown(error) => {
                    if list.is_shutting_down() {
                        break;
                    }
                    list.warn(&format!("无法检查隔离目录内的进程，继续隔离：{shown}"), json!({ "error": error }));
                    done.kept.push(shown);
                }
                Occupancy::Idle => {
                    if list.is_shutting_down() {
                        break;
                    }
                    let removed = self.remove_reclaimed(&entry, &path, kind).await;
                    if list.is_shutting_down() {
                        break;
                    }
                    if removed && list.remove(&path).await.is_ok() {
                        logging::info("WORKTREE", &format!("隔离目录内已无进程，已回收：{shown}"), json!({}));
                        done.reclaimed.push(shown);
                    } else {
                        list.warn(&format!("隔离目录回收失败，继续隔离：{shown}"), json!({}));
                        done.kept.push(shown);
                    }
                }
            }
        }
        done
    }

    /// Removes an idle quarantined folder: the work tree registration (repository still there),
    /// the folder, then the kernel's own branch of it. `true` when the folder is gone.
    async fn remove_reclaimed(&self, entry: &Entry, path: &Path, kind: Managed) -> bool {
        // Never follow a link: a link where a kernel folder should be is left alone.
        let real_dir = std::fs::symlink_metadata(path).is_ok_and(|m| m.is_dir() && !m.file_type().is_symlink());
        if !real_dir {
            return false;
        }
        let workspace = PathBuf::from(entry.workspace_path());
        let repository = workspace.is_dir();
        if repository {
            worktree::git(&workspace, &["worktree", "remove", "--force", &text(path)]).await;
        }
        if std::fs::symlink_metadata(path).is_ok() {
            let _ = std::fs::remove_dir_all(path);
        }
        if std::fs::symlink_metadata(path).is_ok() {
            return false;
        }
        if self.quarantine_list().is_shutting_down() {
            return true;
        }
        self.finish_reclaimed_metadata(entry, path, kind, false).await;
        true
    }

    /// Cleans up post-removal artifacts for a reclaimed folder: for a work tree, removes any
    /// stale registration for `path` (when the folder was already missing) and deletes the
    /// kernel's own branch (`agentoffice/<folder_name>`); for a candidate, removes its empty
    /// temp directory.
    async fn finish_reclaimed_metadata(&self, entry: &Entry, path: &Path, kind: Managed, remove_missing_registration: bool) {
        let workspace = PathBuf::from(entry.workspace_path());
        let repository = workspace.is_dir();
        match kind {
            Managed::Worktree => {
                // Only the branch the kernel names after this folder; a candidate's branch is kept.
                let own = path.file_name().map(|n| format!("agentoffice/{}", n.to_string_lossy()));
                if repository {
                    if remove_missing_registration {
                        worktree::git(&workspace, &["worktree", "remove", "--force", &text(path)]).await;
                    }
                    if self.quarantine_list().is_shutting_down() {
                        return;
                    }
                    if let Some(branch) = entry.branch_name()
                        && own.as_deref() == Some(branch)
                    {
                        worktree::delete_branch(&workspace, branch, None, worktree::GIT_TIME_LIMIT).await;
                    }
                }
            }
            Managed::Candidate => {
                // The candidate's own temp folder goes too once it is empty.
                if let Some(scratch) = path.parent() {
                    let _ = std::fs::remove_dir(scratch);
                }
            }
        }
    }
}

/// Binds the quarantine list to `state`'s database without running any start-up reclaim or
/// stale-worktree pruning. Used by `--mcp-stdio` so quarantined folders recorded by MCP worker
/// runs persist in `app_settings` and are reclaimed by the HTTP kernel on its next start.
/// Under `cfg(test)`, binds the per-`data_dir` list used by [`Worktrees::new`] so unit tests
/// remain isolated from [`Quarantine::global`] and from each other.
pub fn bind_database(state: &Shared) {
    #[cfg(not(test))]
    Quarantine::global().use_database(state);
    #[cfg(test)]
    Quarantine::for_data_dir_for_test(&state.data_dir).use_database(state);
}

/// Start-up clean-up of work trees, called once by `main` after the app state exists. The
/// quarantine list is pointed at the database first (synchronously), then a background task
/// reclaims quarantined work trees and afterwards prunes leftover work trees of sessions that no
/// longer exist (quarantined folders are skipped there). `active_sessions` is `None` when the
/// session list could not be read, and then nothing is pruned.
pub fn clean_up_on_start(state: &Shared, worktrees: Worktrees, active_sessions: Option<Vec<String>>) {
    bind_database(state);
    let state = Arc::downgrade(state);
    tokio::spawn(async move {
        let shutting_down = || state.upgrade().is_none_or(|s| s.orchestrator.shutting_down());
        if shutting_down() {
            return;
        }
        let done = worktrees.reclaim_quarantined().await;
        if shutting_down() {
            return;
        }
        if !done.reclaimed.is_empty() || !done.kept.is_empty() || !done.dropped.is_empty() {
            logging::info(
                "WORKTREE",
                "隔离目录回收完成",
                json!({ "reclaimed": done.reclaimed, "kept": done.kept, "dropped": done.dropped }),
            );
        }
        if let Some(active) = active_sessions
            && !shutting_down()
        {
            worktrees.prune_stale(Some(&active)).await;
        }
    });
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// What the TS kernel stores (`JSON.stringify` of its entries): one with a branch, one without.
    pub const TS_SAMPLE: &str = r#"[{"path":"/home/u/.agenthub/worktrees/sess_a/t1","workspacePath":"/home/u/repo","branchName":"agentoffice/t1","reason":"清理前发现进程仍停留在工作树内","pids":[4242],"at":1766000000000},{"path":"/tmp/agentoffice-run-abc123/checkout","workspacePath":"/home/u/repo","reason":"移除候选工作树前发现进程仍停留在工作树内","pids":[],"at":1766000000001}]"#;

    #[test]
    fn the_ts_format_is_read_and_bad_lists_are_empty() {
        let (entries, problem) = parse_list(Some(TS_SAMPLE));
        assert_eq!(problem, None);
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].path(), "/home/u/.agenthub/worktrees/sess_a/t1");
        assert_eq!(entries[0].branch_name(), Some("agentoffice/t1"));
        assert_eq!(entries[0].pids(), [4242]);
        assert_eq!(entries[1].branch_name(), None);

        for (junk, problem) in [("{not json", "读取失败"), ("{}", "不是数组（object）"), ("null", "不是数组（null）")] {
            let (entries, found) = parse_list(Some(junk));
            assert!(entries.is_empty(), "{junk}");
            assert!(found.unwrap().contains(problem), "{junk}");
        }
        assert_eq!(parse_list(None), (Vec::new(), None));
    }

    #[test]
    fn invalid_entries_are_dropped_and_extra_fields_kept() {
        let text = json!([
            {"path": "/a", "workspacePath": "/w", "reason": "r", "pids": [1, 2.0], "at": 1, "kind": "outsider", "kernel": "rust", "threadId": "t"},
            {"path": "", "workspacePath": "/w", "reason": "r", "pids": [], "at": 1},
            {"path": "/b", "workspacePath": "/w", "branchName": null, "reason": "r", "pids": [], "at": 1},
            {"path": "/c", "workspacePath": "/w", "branchName": "", "reason": "r", "pids": [], "at": 1},
            {"path": "/d", "workspacePath": "/w", "reason": "r", "pids": [1.5], "at": 1},
            {"path": "/e", "workspacePath": "/w", "reason": 3, "pids": [], "at": 1},
            {"path": "/f", "workspacePath": "/w", "reason": "r", "pids": [], "at": "now"},
            {"path": "/g", "reason": "r", "pids": [], "at": 1},
            "not an object"
        ])
        .to_string();
        let (entries, problem) = parse_list(Some(&text));
        assert_eq!(entries.len(), 1);
        assert_eq!(problem.as_deref(), Some("丢弃 8 条无效条目，保留 1 条"));
        assert_eq!(entries[0].kind(), Some("outsider"));
        let again: Value = serde_json::from_str(&serialize(&entries)).unwrap();
        assert_eq!(again[0]["kernel"], "rust");
        assert_eq!(again[0]["threadId"], "t");
    }

    #[tokio::test]
    async fn a_memory_list_adds_replaces_and_removes_by_folder() {
        let list = Quarantine::memory_with(Some(TS_SAMPLE));
        assert_eq!(list.list().await.len(), 2);
        let dir = crate::util::test_dir("wq-mem");
        let mut fields = Map::new();
        for (k, v) in
            [("path", json!(text(&dir))), ("workspacePath", json!("/w")), ("reason", json!("a")), ("pids", json!([])), ("at", json!(1))]
        {
            fields.insert(k.into(), v);
        }
        list.insert(fields.clone()).await.unwrap();
        fields.insert("reason".into(), json!("b"));
        list.insert(fields).await.unwrap();
        let entries = list.list().await;
        assert_eq!(entries.len(), 3, "the same folder is listed once");
        assert_eq!(entries[2].reason(), "b");
        assert!(list.contains(&dir).await);
        list.remove(&dir).await.unwrap();
        assert!(!list.contains(&dir).await);
        // The TS entries are kept as they were.
        assert_eq!(list.list().await, parse_list(Some(TS_SAMPLE)).0);
    }

    #[test]
    fn the_database_row_round_trips_and_a_corrupt_row_reads_as_empty() {
        let dir = crate::util::test_dir("wq-db");
        let conn = crate::db::open_database(&dir).unwrap().conn;
        assert_eq!(read_row(&conn).unwrap(), None);
        write_row(&conn, TS_SAMPLE).unwrap();
        assert_eq!(parse_list(read_row(&conn).unwrap().as_deref()).0.len(), 2);
        write_row(&conn, "[{]").unwrap();
        let (entries, problem) = parse_list(read_row(&conn).unwrap().as_deref());
        assert!(entries.is_empty() && problem.is_some());
        drop(conn);
    }

    #[tokio::test]
    async fn the_database_list_is_shared_with_the_ts_kernel_and_survives_a_restart() {
        use crate::{code_index, db, install, orchestrator, pty, quota, relays, secret, server};
        let data = crate::util::test_dir("wq-state");
        let hub = Arc::new(server::Hub::default());
        let state: Shared = Arc::new(server::AppState {
            access: crate::access::Access::new(0, false),
            db: db::Db::start(db::open_database(&data).unwrap().conn),
            secrets: Arc::new(secret::SecretBox::new(data.join("secret.key"))),
            pty: pty::PtyManager::new(server::pty_events(hub.clone())),
            hub,
            installs: install::Installs::default(),
            home: data.to_path_buf(),
            data_dir: data.to_path_buf(),
            workspace: data.to_string_lossy().into_owned(),
            ui: None,
            cli_store: std::sync::RwLock::new(Vec::new()),
            first_installed_cli: "claude".into(),
            orchestrator: orchestrator::Orchestrator::default(),
            quotas: quota::Tracker::load(&data),
            skills: crate::skills::Library::open(&data),
            relays: relays::Cache::default(),
            code_index: code_index::Indexer::default(),
        });
        // What the TS kernel left behind is kept as it is.
        state.db.call(|conn| write_row(conn, TS_SAMPLE)).await.unwrap();
        let list = Quarantine::memory();
        list.use_database(&state);
        let worktrees = Worktrees::with_quarantine(&data, list.clone());
        let folder = worktrees.base().join("sess_b").join("t2");
        let target = Target {
            path: folder.clone(),
            workspace_path: data.to_path_buf(),
            branch_name: Some("agentoffice/t2".into()),
            thread_id: Some("t2".into()),
        };
        assert!(worktrees.quarantine(&target, Kind::Shutdown, "关机时退出仍未确认", &[7, 8]).await);
        let stored = state.db.call(|conn| read_row(conn)).await.unwrap().unwrap();
        let (entries, problem) = parse_list(Some(&stored));
        assert_eq!(problem, None);
        assert_eq!(entries.len(), 3);
        assert_eq!(&entries[..2], &parse_list(Some(TS_SAMPLE)).0[..]);
        let mine = &entries[2];
        assert_eq!(mine.kind(), Some("shutdown"));
        assert_eq!(mine.pids(), [7, 8]);
        assert_eq!(mine.fields_for_test()["threadId"], "t2");
        assert_eq!(mine.fields_for_test()["kernel"], "rust");
        // A second handle on the same database (a restart) sees it.
        let again = Quarantine::memory();
        again.use_database(&state);
        assert!(again.contains(&folder).await);
        // A folder the kernel does not make is never listed.
        let outside = Target { path: data.join("elsewhere"), workspace_path: data.to_path_buf(), ..Target::default() };
        assert!(!worktrees.quarantine(&outside, Kind::Outsider, "x", &[]).await);
        assert_eq!(again.list().await.len(), 3);
        // Once the database is closed nothing is written; reads are empty.
        state.db.close();
        assert!(!worktrees.quarantine(&target, Kind::Outsider, "x", &[]).await);
        assert!(again.list().await.is_empty());
    }

    #[test]
    fn windows_paths_compare_without_case_and_without_the_long_path_prefix() {
        let dir = crate::util::test_dir("wq-case");
        let inner = dir.join("Thread-A");
        std::fs::create_dir_all(&inner).unwrap();
        let shown = text(&inner);
        if cfg!(windows) {
            assert_eq!(path_key(Path::new(&shown.to_uppercase())), path_key(&inner));
            assert_eq!(path_key(Path::new(&shown.to_lowercase())), path_key(&inner));
            assert_eq!(path_key(Path::new(&format!(r"\\?\{shown}"))), path_key(&inner));
            assert_eq!(path_key(Path::new(&shown.replace('\\', "/"))), path_key(&inner));
            // A folder that does not exist yet compares the same way.
            let missing = dir.join("Missing");
            assert_eq!(path_key(Path::new(&format!(r"\\?\{}", text(&missing).to_uppercase()))), path_key(&missing));
            assert!(!resolve(Path::new(&format!(r"\\?\{shown}"))).to_string_lossy().starts_with(r"\\?\"));
        } else if cfg!(target_os = "linux") {
            // Case matters on Linux. (macOS folders are usually not case sensitive: an existing
            // folder resolves to its real case there, so no assertion either way.)
            assert_ne!(path_key(Path::new(&shown.to_uppercase())), path_key(&inner));
        }
        assert_eq!(path_key(&inner.join("x").join("..")), path_key(&inner));
        assert_eq!(path_key(&inner.join(".")), path_key(&inner));
    }

    #[test]
    fn only_folders_the_kernel_makes_are_managed() {
        let data = crate::util::test_dir("wq-managed");
        let base = data.join("worktrees");
        std::fs::create_dir_all(&base).unwrap();
        assert_eq!(managed(&base.join("s1").join("t1"), Some(&base)), Some(Managed::Worktree));
        assert_eq!(managed(&base.join("s1").join("t1-r2"), Some(&base)), Some(Managed::Worktree));
        for not_ours in [
            base.clone(),
            base.join("s1"),
            base.join("s1").join("t1").join("deeper"),
            base.join("s1").join("t 1"),
            base.join("s1").join("..").join("..").join("elsewhere").join("x"),
            data.join("other").join("s1").join("t1"),
        ] {
            assert_eq!(managed(&not_ours, Some(&base)), None, "{}", not_ours.display());
        }
        let temp = std::env::temp_dir();
        assert_eq!(managed(&temp.join("agentoffice-run-ab12cd").join("checkout"), None), Some(Managed::Candidate));
        assert_eq!(managed(&temp.join("agentoffice-run-").join("checkout"), None), None);
        assert_eq!(managed(&temp.join("agentoffice-run-ab12cd").join("other"), None), None);
        assert_eq!(managed(&temp.join("x").join("agentoffice-run-ab12cd").join("checkout"), None), None);
        if cfg!(windows) {
            let upper = PathBuf::from(text(&base.join("S1").join("T1")).to_uppercase());
            assert_eq!(managed(&upper, Some(&base)), Some(Managed::Worktree));
            let long = PathBuf::from(format!(r"\\?\{}", text(&base.join("s1").join("t1"))));
            assert_eq!(managed(&long, Some(&base)), Some(Managed::Worktree));
        }
    }

    #[tokio::test]
    async fn separate_data_dirs_have_isolated_quarantine_lists_in_tests() {
        let dir_a = crate::util::test_dir("wq-iso-a");
        let dir_b = crate::util::test_dir("wq-iso-b");
        let wt_a = dir_a.join("worktrees").join("s1").join("t1");
        let wt_b = dir_b.join("worktrees").join("s1").join("t1");
        std::fs::create_dir_all(&wt_a).unwrap();
        std::fs::create_dir_all(&wt_b).unwrap();

        let target_a = Target {
            path: wt_a.clone(),
            workspace_path: dir_a.to_path_buf(),
            branch_name: Some("agentoffice/t1".into()),
            thread_id: Some("t1".into()),
        };
        let target_b = Target {
            path: wt_b.clone(),
            workspace_path: dir_b.to_path_buf(),
            branch_name: Some("agentoffice/t1".into()),
            thread_id: Some("t1".into()),
        };

        let trees_a = Worktrees::new(&dir_a);
        let trees_b = Worktrees::new(&dir_b);
        assert!(trees_a.quarantine(&target_a, Kind::Shutdown, "a", &[1]).await);

        // Same data_dir shares the same list; another data_dir and Quarantine::global() do not.
        let trees_a_again = Worktrees::new(&dir_a);
        let entries_a = trees_a_again.quarantine_list().list().await;
        assert_eq!(entries_a.len(), 1);
        assert_eq!(entries_a[0].kind(), Some("shutdown"));
        assert!(trees_a_again.is_quarantined(&wt_a).await);
        assert!(!trees_b.is_quarantined(&wt_a).await);
        assert!(trees_b.quarantine_list().list().await.is_empty());
        assert!(!Quarantine::global().contains(&wt_a).await);

        // Writing to B does not leak into A.
        assert!(trees_b.quarantine(&target_b, Kind::Unconfirmed, "b", &[2]).await);
        assert_eq!(trees_a.quarantine_list().list().await.len(), 1);
        assert_eq!(trees_b.quarantine_list().list().await.len(), 1);
        assert!(!trees_a.is_quarantined(&wt_b).await);
    }

    pub(super) fn test_state(data: &Path) -> Shared {
        use crate::{code_index, db, install, orchestrator, pty, quota, relays, secret, server};
        let hub = Arc::new(server::Hub::default());
        Arc::new(server::AppState {
            access: crate::access::Access::new(0, false),
            db: db::Db::start(db::open_database(data).unwrap().conn),
            secrets: Arc::new(secret::SecretBox::new(data.join("secret.key"))),
            pty: pty::PtyManager::new(server::pty_events(hub.clone())),
            hub,
            installs: install::Installs::default(),
            home: data.to_path_buf(),
            data_dir: data.to_path_buf(),
            workspace: data.to_string_lossy().into_owned(),
            ui: None,
            cli_store: std::sync::RwLock::new(Vec::new()),
            first_installed_cli: "claude".into(),
            orchestrator: orchestrator::Orchestrator::default(),
            quotas: quota::Tracker::read_only(data),
            skills: crate::skills::Library::open(data),
            relays: relays::Cache::default(),
            code_index: code_index::Indexer::default(),
        })
    }

    #[tokio::test]
    async fn bind_database_persists_entries_reopens_and_does_not_clean_up() {
        let data = crate::util::test_dir("wq-bind-db");
        let other = crate::util::test_dir("wq-bind-other");
        let existing_wt = data.join("worktrees").join("sess_old").join("t_old");
        let stale_wt = data.join("worktrees").join("stale_sess").join("t_stale");
        let new_wt = data.join("worktrees").join("sess_mcp").join("t_mcp");
        std::fs::create_dir_all(&existing_wt).unwrap();
        std::fs::create_dir_all(&stale_wt).unwrap();
        std::fs::create_dir_all(&new_wt).unwrap();

        let state = test_state(&data);
        let pre = json!([{
            "path": text(&resolve(&existing_wt)),
            "workspacePath": text(&resolve(&data)),
            "branchName": "agentoffice/t_old",
            "reason": "预先存在的空闲隔离目录",
            "pids": [],
            "at": 1766000000000i64,
            "kind": "shutdown",
            "kernel": "rust"
        }])
        .to_string();
        state.db.call(move |conn| write_row(conn, &pre)).await.unwrap();

        bind_database(&state);

        let target = Target {
            path: new_wt.clone(),
            workspace_path: data.to_path_buf(),
            branch_name: Some("agentoffice/t_mcp".into()),
            thread_id: Some("t_mcp".into()),
        };
        assert!(Worktrees::new(&data).quarantine(&target, Kind::Unconfirmed, "mcp 退出未确认", &[99]).await);

        // Persisted to DB immediately and isolated from Quarantine::global() and other data_dirs.
        let stored = state.db.call(|conn| read_row(conn)).await.unwrap().unwrap();
        let (entries, problem) = parse_list(Some(&stored));
        assert_eq!(problem, None);
        assert_eq!(entries.len(), 2);
        assert!(!Quarantine::global().contains(&new_wt).await);
        assert!(!Worktrees::new(&other).is_quarantined(&new_wt).await);

        // Idle quarantined folder and stale worktree folder are untouched (no reclaim/prune).
        assert!(existing_wt.is_dir(), "bind_database must not reclaim quarantined folders");
        assert!(stale_wt.is_dir(), "bind_database must not prune stale worktrees");

        // Close and reopen the database: both entries remain readable.
        state.db.close();
        let reopened = test_state(&data);
        bind_database(&reopened);
        let trees_after = Worktrees::new(&data);
        assert!(trees_after.is_quarantined(&existing_wt).await);
        assert!(trees_after.is_quarantined(&new_wt).await);
        assert_eq!(trees_after.quarantine_list().list().await.len(), 2);
        reopened.db.close();
    }

    #[tokio::test]
    async fn concurrent_database_connections_do_not_lose_quarantine_updates() {
        let data = crate::util::test_dir("wq-concurrent-db");
        let state_a = test_state(&data);
        let state_b = test_state(&data);

        let list_a = Quarantine::memory();
        list_a.use_database(&state_a);
        let list_b = Quarantine::memory();
        list_b.use_database(&state_b);

        let trees_a = Worktrees::with_quarantine(&data, list_a.clone());
        let trees_b = Worktrees::with_quarantine(&data, list_b.clone());

        let count = 12usize;
        let write_a = async {
            for i in 0..count {
                let target = Target {
                    path: data.join("worktrees").join("http_sess").join(format!("t_a_{i}")),
                    workspace_path: data.to_path_buf(),
                    branch_name: Some(format!("agentoffice/t_a_{i}")),
                    thread_id: Some(format!("t_a_{i}")),
                };
                assert!(trees_a.quarantine(&target, Kind::Outsider, "http writer", &[]).await);
            }
        };
        let write_b = async {
            for i in 0..count {
                let target = Target {
                    path: data.join("worktrees").join("mcp_sess").join(format!("t_b_{i}")),
                    workspace_path: data.to_path_buf(),
                    branch_name: Some(format!("agentoffice/t_b_{i}")),
                    thread_id: Some(format!("t_b_{i}")),
                };
                assert!(trees_b.quarantine(&target, Kind::Unconfirmed, "mcp writer", &[]).await);
            }
        };
        tokio::join!(write_a, write_b);

        let entries = list_a.list().await;
        assert_eq!(entries.len(), count * 2, "concurrent writers on separate connections must not lose updates");
        for i in 0..count {
            assert!(list_a.contains(&data.join("worktrees").join("http_sess").join(format!("t_a_{i}"))).await);
            assert!(list_b.contains(&data.join("worktrees").join("mcp_sess").join(format!("t_b_{i}"))).await);
        }
        state_a.db.close();
        state_b.db.close();
    }

    #[tokio::test]
    async fn reclaim_stops_quietly_without_touching_db_or_logging_warn_when_shutting_down() {
        let data = crate::util::test_dir("wq-shutdown-guard");
        let folder = data.join("worktrees").join("sess_sd").join("t_sd");
        std::fs::create_dir_all(&folder).unwrap();

        let state = test_state(&data);
        let stored = json!([{
            "path": text(&resolve(&folder)),
            "workspacePath": text(&resolve(&data)),
            "branchName": "agentoffice/t_sd",
            "reason": "shutting down test",
            "pids": [],
            "at": 1766000000000i64,
            "kind": "outsider",
            "kernel": "rust"
        }])
        .to_string();
        state.db.call(move |conn| write_row(conn, &stored)).await.unwrap();

        let list = Quarantine::memory();
        list.use_database(&state);
        let worktrees = Worktrees::with_quarantine(&data, list.clone());

        state.orchestrator.shut_down();
        state.db.close();

        let done = worktrees.reclaim_quarantined().await;
        assert_eq!(done, Reclaimed::default(), "reclaim must stop immediately when shutting down");
        assert_eq!(state.db.closed_call_count(), 0, "reclaim must not call Db::call after shutdown starts");
        assert_eq!(list.warn_count_for_test(), 0, "reclaim must exit quietly without WARN logs on shutdown");
        assert!(folder.is_dir(), "folder must not be removed once shutdown has started");

        // Reopen DB and verify the quarantine list entry is still intact.
        let reopened = test_state(&data);
        let persisted = reopened.db.call(|conn| read_row(conn)).await.unwrap().unwrap();
        let (entries, problem) = parse_list(Some(&persisted));
        assert_eq!(problem, None);
        assert_eq!(entries.len(), 1);
        assert_eq!(path_key(Path::new(entries[0].path())), path_key(&folder));
        reopened.db.close();
    }

    // TS: worktree-quarantine.test.ts — 隔离清单存储的 JSON 损坏：不抛错，按空清单处理，并写一条内核日志
    #[tokio::test]
    async fn corrupt_json_degrades_to_empty_logs_once_and_recovers_after_insert() {
        let data = crate::util::test_dir("wq-corrupt-json");
        let wt = data.join("worktrees").join("s1").join("t1");
        let list = Quarantine::memory_with(Some("{not json"));

        assert!(list.list().await.is_empty());
        assert_eq!(list.warn_count_for_test(), 1, "first corrupt read logs once");
        let corrupt_msg = lock(&list.0.last_problem).clone().expect("corrupt read must record warning text");
        assert!(
            corrupt_msg.starts_with("读取失败或内容损坏，按空清单处理：") && corrupt_msg.len() > "读取失败或内容损坏，按空清单处理：".len(),
            "unexpected corrupt warning text: {corrupt_msg}"
        );
        assert!(list.list().await.is_empty());
        assert_eq!(list.warn_count_for_test(), 1, "repeated identical corruption must not log again");

        let trees = Worktrees::with_quarantine(&data, list.clone());
        let target = Target {
            path: wt.clone(),
            workspace_path: data.to_path_buf(),
            branch_name: Some("agentoffice/t1".into()),
            thread_id: Some("t1".into()),
        };
        assert!(trees.quarantine(&target, Kind::Unconfirmed, "退出未确认", &[42]).await);

        let entries = list.list().await;
        assert_eq!(entries.len(), 1);
        assert_eq!(path_key(Path::new(entries[0].path())), path_key(&wt));
        assert_eq!(list.warn_count_for_test(), 1, "valid list after insert must not add warnings");
        assert_eq!(*lock(&list.0.last_problem), None, "clean read after recovery clears last_problem");
    }

    // TS: worktree-quarantine.test.ts — 隔离清单读取异常、非数组、含无效条目：均降级处理并各记一条日志
    #[tokio::test]
    async fn non_array_and_read_failure_degrade_and_deduplicate_warnings() {
        let data = crate::util::test_dir("wq-non-array");
        let wt = data.join("worktrees").join("s1").join("t2");
        let non_array = Quarantine::memory_with(Some("{}"));

        assert!(non_array.list().await.is_empty());
        assert_eq!(non_array.warn_count_for_test(), 1, "non-array object logs once");
        assert_eq!(
            lock(&non_array.0.last_problem).as_deref(),
            Some("内容不是数组（object），按空清单处理"),
            "non-array warning must name the unexpected JSON kind"
        );
        assert!(non_array.list().await.is_empty());
        assert_eq!(non_array.warn_count_for_test(), 1, "repeated non-array must not log again");

        let trees = Worktrees::with_quarantine(&data, non_array.clone());
        let target = Target {
            path: wt.clone(),
            workspace_path: data.to_path_buf(),
            branch_name: Some("agentoffice/t2".into()),
            thread_id: Some("t2".into()),
        };
        assert!(trees.quarantine(&target, Kind::Outsider, "ok", &[]).await);
        assert_eq!(non_array.list().await.len(), 1);
        assert_eq!(non_array.warn_count_for_test(), 1, "normal read after valid write must not log");
        assert_eq!(*lock(&non_array.0.last_problem), None);

        // Closed database triggers the read-failure fallback branch and logs once with the underlying error reason.
        let state = test_state(&data);
        let db_list = Quarantine::memory();
        db_list.use_database(&state);
        state.db.close();
        assert!(db_list.list().await.is_empty());
        assert_eq!(db_list.warn_count_for_test(), 1, "read failure must log once");
        let read_err = lock(&db_list.0.last_problem).clone().expect("read failure must record warning text");
        assert!(
            read_err.starts_with("读取失败，按空清单处理：") && read_err.len() > "读取失败，按空清单处理：".len(),
            "read failure warning must include underlying reason: {read_err}"
        );
        assert!(db_list.list().await.is_empty());
        assert_eq!(db_list.warn_count_for_test(), 1, "repeated identical read failure is deduplicated");
    }
}

#[cfg(test)]
#[path = "worktree_quarantine_busy_tests.rs"]
mod busy_tests;
