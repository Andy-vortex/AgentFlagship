//! Quarantined work trees (design `stage1-process-containment.md` 3.4; TS
//! `pty/worktree-quarantine.ts` and the quarantine parts of `pty/worktree-manager.ts`).
//!
//! A folder the kernel made for a worker (`<data>/worktrees/<session>/<thread>`) or for a run's
//! candidate (`<temp>/agentoffice-run-*/checkout`) is quarantined when processes may still be
//! inside it: it is then neither cleaned up nor reused, and a rework moves to `<thread>-r2` …
//! The list is the `worktree_quarantine:v1` row of `app_settings` (same key and format as the TS
//! kernel, extra fields kept), registered by [`bind_database`]; until then (unit tests) it
//! lives in memory only.
//!
//! Occupancy is probed, never assumed: POSIX lists the processes whose current directory is in
//! the folder, Windows tries to rename the folder (`contain`). Processes found are only reported,
//! never signalled. A folder that cannot be probed counts as occupied. Recorded pids are never
//! used to decide anything.
//!
//! Nothing leaves the list by itself. A start puts its folders on the list of leftovers (`worktree_unused.rs`); the
//! entry goes with the folder, when the user has it deleted (`worktree_removing.rs`).

use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, Weak};

use rusqlite::{Connection, OptionalExtension, TransactionBehavior};
use serde_json::{Map, Value, json};

use crate::db::busy::{ATTEMPT_BUSY_TIMEOUT, BUSY_BACKOFF, BusyTimeoutGuard, is_busy};
#[cfg(test)]
use crate::db::busy::{DEFAULT_BUSY_TIMEOUT, read_busy_timeout_ms};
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
    /// Something is in the folder that nothing else has, or nobody can tell.
    Unsaved,
}

impl Kind {
    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Unconfirmed => "unconfirmed",
            Kind::Outsider => "outsider",
            Kind::Shutdown => "shutdown",
            Kind::Unsaved => "unsaved",
        }
    }
}

/// The folder to quarantine and what is known of it.
#[derive(Debug, Clone, Default)]
pub struct Target {
    pub path: PathBuf,
    /// The repository the work tree belongs to (its registration goes with the folder).
    pub workspace_path: PathBuf,
    /// The kernel's branch of the work tree.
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

    #[cfg(test)]
    pub fn branch_name(&self) -> Option<&str> {
        self.0.get("branchName").and_then(Value::as_str)
    }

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

enum ParseError {
    Corrupt(String),
    NotArray(&'static str),
}

/// Parses the stored text, distinguishing a readable list (possibly with invalid entries dropped) from an unreadable one.
fn parse_list_checked(text: Option<&str>) -> Result<(Vec<Entry>, usize, Option<String>), ParseError> {
    let Some(text) = text else { return Ok((Vec::new(), 0, None)) };
    let raw: Value = match serde_json::from_str(text) {
        Ok(raw) => raw,
        Err(error) => return Err(ParseError::Corrupt(error.to_string())),
    };
    let Some(items) = raw.as_array() else {
        let kind = match raw {
            Value::Null => "null",
            Value::Bool(_) => "boolean",
            Value::Number(_) => "number",
            Value::String(_) => "string",
            _ => "object",
        };
        return Err(ParseError::NotArray(kind));
    };
    let entries: Vec<Entry> = items.iter().filter_map(Entry::parse).collect();
    let dropped = items.len() - entries.len();
    let problem = (dropped > 0).then(|| format!("丢弃 {dropped} 条无效条目，保留 {} 条", entries.len()));
    Ok((entries, dropped, problem))
}

/// Parses the stored text. Unreadable text or a non-array is an empty list; invalid entries are
/// dropped. The second value describes the problem, if any (logged once by the caller).
fn parse_list(text: Option<&str>) -> (Vec<Entry>, Option<String>) {
    match parse_list_checked(text) {
        Ok((entries, _, problem)) => (entries, problem),
        Err(ParseError::Corrupt(reason)) => (Vec::new(), Some(format!("读取失败或内容损坏，按空清单处理：{reason}"))),
        Err(ParseError::NotArray(kind)) => (Vec::new(), Some(format!("内容不是数组（{kind}），按空清单处理"))),
    }
}

/// Whether a path is on the quarantine list, confirmed absent, or unknown because the list could not be read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QuarantineStatus {
    Quarantined,
    NotQuarantined,
    Unreadable(String),
}

fn serialize(entries: &[Entry]) -> String {
    Value::Array(entries.iter().map(|e| Value::Object(e.0.clone())).collect()).to_string()
}

enum Attempt<V> {
    Done(V),
    Busy(String),
    Failed(String),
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
    /// Normalized dedup key for `last_problem`, so `list()` and `status()` do not log the same
    /// underlying read failure twice despite wording differences.
    last_problem_key: Mutex<Option<String>>,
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

    /// From now on what is stored cannot be read.
    #[cfg(test)]
    pub fn broken_for_test(&self) {
        *lock(&self.0.backend) = Backend::Memory(Some("{ no list".into()));
    }

    /// A memory list that starts from `text` as stored (tests: what the TS kernel wrote, or junk).
    pub fn memory_with(text: Option<&str>) -> Quarantine {
        Quarantine(Arc::new(Inner {
            backend: Mutex::new(Backend::Memory(text.map(str::to_string))),
            last_problem: Mutex::new(None),
            last_problem_key: Mutex::new(None),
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

    /// The process-wide list every [`Worktrees::new`] uses: in memory until [`bind_database`]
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

    pub(crate) fn is_shutting_down(&self) -> bool {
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
        let mut last_key = lock(&self.0.last_problem_key);
        match problem {
            Some(problem) => {
                let key = problem.replacen("，按空清单处理", "", 1);
                if last_key.as_deref() != Some(key.as_str()) {
                    self.warn(&format!("工作树隔离清单{problem}"), json!({}));
                    *last = Some(problem);
                    *last_key = Some(key);
                }
            }
            None => {
                *last = None;
                *last_key = None;
            }
        }
    }

    /// Why the list could not be read as a whole the last time.
    pub fn problem(&self) -> Option<String> {
        lock(&self.0.last_problem).clone()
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

    /// Distinguishes whether `path` is quarantined, confirmed absent, or unknown because the list cannot be read.
    pub async fn status(&self, path: &Path) -> QuarantineStatus {
        let key = path_key(path);
        if lock(&self.0.pending).iter().any(|e| path_key(Path::new(e.path())) == key) {
            return QuarantineStatus::Quarantined;
        }
        let check = |text: Option<&str>, key: &[String]| -> (QuarantineStatus, Option<String>) {
            match parse_list_checked(text) {
                Ok((entries, dropped, problem)) => {
                    let found = entries.iter().any(|e| path_key(Path::new(e.path())) == key);
                    let status = if found {
                        QuarantineStatus::Quarantined
                    } else if dropped > 0 {
                        QuarantineStatus::Unreadable(format!("隔离清单里有 {dropped} 条读不出来"))
                    } else {
                        QuarantineStatus::NotQuarantined
                    };
                    (status, problem)
                }
                Err(ParseError::Corrupt(reason)) => {
                    let logged = format!("读取失败或内容损坏：{reason}");
                    (QuarantineStatus::Unreadable(reason), Some(logged))
                }
                Err(ParseError::NotArray(kind)) => {
                    let reason = format!("内容不是数组（{kind}）");
                    (QuarantineStatus::Unreadable(reason.clone()), Some(reason))
                }
            }
        };
        let weak = match &*lock(&self.0.backend) {
            Backend::Memory(text) => {
                let (status, problem) = check(text.as_deref(), &key);
                self.note(problem);
                return status;
            }
            Backend::Database(weak) => weak.clone(),
        };
        let Some(state) = weak.upgrade() else {
            let why = "数据库不可用".to_string();
            self.note(Some(format!("读取失败：{why}")));
            return QuarantineStatus::Unreadable(why);
        };
        let done = state
            .db
            .call(move |conn| match read_row_raw(conn) {
                Ok(text) => Ok(Ok(check(text.as_deref(), &key))),
                Err(error) => Ok(Err(error.to_string())),
            })
            .await;
        match done {
            Ok(Ok((status, problem))) => {
                self.note(problem);
                status
            }
            Ok(Err(error)) => {
                self.note(Some(format!("读取失败：{error}")));
                QuarantineStatus::Unreadable(error)
            }
            Err(error) => {
                self.note(Some(format!("读取失败：{}", error.message)));
                QuarantineStatus::Unreadable(error.message)
            }
        }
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
pub(crate) fn lexical(path: &Path) -> PathBuf {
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
    #[cfg(not(test))]
    use std::fs::canonicalize;
    #[cfg(test)]
    use tests::by_then::canonicalize;
    let path = lexical(path);
    // The deepest part that exists is resolved; the missing rest is appended as written.
    let mut rest = Vec::new();
    let mut existing = path.as_path();
    loop {
        if let Ok(real) = canonicalize(existing) {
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
    occupied(list, worktrees, target, action).await
}

/// The second half of [`guard`]: whether somebody is in the folder now.
async fn occupied(list: &Quarantine, worktrees: Option<&Path>, target: &Target, action: &str) -> bool {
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
/// `guardCandidateRemoval`). `true`: the candidate is quarantined or occupied and must stay. That it is on the list only
/// for what was in it ([`keep_candidate`]) is no reason: `close` looks again.
pub async fn guard_candidate(execution_path: &Path, workspace_path: &Path) -> bool {
    let target = Target { path: execution_path.into(), workspace_path: workspace_path.into(), ..Target::default() };
    guard_again(&Quarantine::global(), None, &target, "移除候选工作树").await
}

/// [`guard`] for who looks into the folder next: that it is on the list only for what was in it is no reason then.
async fn guard_again(list: &Quarantine, worktrees: Option<&Path>, target: &Target, action: &str) -> bool {
    match kept_unsaved(list, &target.path).await {
        true => occupied(list, worktrees, target, action).await,
        false => guard(list, worktrees, target, action).await,
    }
}

async fn kept_unsaved(list: &Quarantine, path: &Path) -> bool {
    let key = path_key(path);
    list.list().await.iter().any(|e| path_key(Path::new(e.path())) == key && e.str("kind") == Kind::Unsaved.as_str())
}

/// Takes a candidate that [`keep_candidate`] put on the list off it again: `close` has removed it after all.
pub async fn candidate_removed(execution_path: &Path) {
    strike_unsaved(&Quarantine::global(), execution_path, "候选工作树").await;
}

async fn strike_unsaved(list: &Quarantine, path: &Path, what: &str) {
    if kept_unsaved(list, path).await
        && let Err(error) = list.remove(path).await
    {
        let fields = json!({ "path": text(path), "error": error });
        logging::warn("WORKTREE", &format!("{what}已经收掉，隔离清单里的那一条没能划掉"), fields);
    }
}

/// Puts a candidate that `RunIntegration::close` did not remove on the list, and why. `false` as of [`quarantine`]. One
/// that is on it for another reason, like a program in it, stays on it for that.
pub async fn keep_candidate(execution_path: &Path, workspace_path: &Path, reason: &str) -> bool {
    let target = Target { path: execution_path.into(), workspace_path: workspace_path.into(), ..Target::default() };
    keep_unsaved(&Quarantine::global(), None, &target, reason).await
}

async fn keep_unsaved(list: &Quarantine, worktrees: Option<&Path>, target: &Target, reason: &str) -> bool {
    if list.contains(&target.path).await && !kept_unsaved(list, &target.path).await {
        return true;
    }
    add(list, worktrees, target, Kind::Unsaved, reason, &[]).await
}

/// Quarantines a worker's folder (for the exit confirmation: `Unconfirmed`, `Shutdown`, or
/// `Outsider` when someone else is inside). `false` when the folder is not one the kernel makes
/// or the list could not be written.
#[allow(dead_code)] // Called by the exit confirmation (K5).
pub async fn quarantine(state: &Shared, target: &Target, kind: Kind, reason: &str, pids: &[u32]) -> bool {
    Worktrees::new(&state.data_dir).quarantine(target, kind, reason, pids).await
}

/// Where git has its notes of the linked work tree `dir` (`<repository>/.git/worktrees/<name>`), from its `.git` file.
/// Git writes a path relative to the folder there with `worktree.useRelativePaths`.
pub fn linked(dir: &Path) -> Option<PathBuf> {
    let meta = std::fs::symlink_metadata(dir.join(".git")).ok()?;
    if !meta.is_file() || meta.len() > 4096 {
        return None;
    }
    let content = std::fs::read_to_string(dir.join(".git")).ok()?;
    let line = content.lines().next()?.strip_prefix("gitdir:")?.trim();
    let gitdir = if Path::new(line).is_absolute() { PathBuf::from(line) } else { lexical(&dir.join(line)) };
    let kept_there = !line.is_empty() && gitdir.parent()?.file_name()? == "worktrees";
    kept_there.then_some(gitdir)
}

/// The repository a linked work tree belongs to, from its `.git` file.
pub fn owning_repository(dir: &Path) -> Option<PathBuf> {
    let gitdir = linked(dir)?;
    let common = gitdir.parent()?.parent()?;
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

    pub async fn quarantine_status(&self, path: &Path) -> QuarantineStatus {
        self.quarantine_list().status(path).await
    }

    /// TS `quarantineWorktree`: from now on the folder is neither cleaned up nor reused.
    pub async fn quarantine(&self, target: &Target, kind: Kind, reason: &str, pids: &[u32]) -> bool {
        add(self.quarantine_list(), Some(self.base()), target, kind, reason, pids).await
    }

    /// See [`guard`].
    pub(crate) async fn guard(&self, target: &Target, action: &str) -> bool {
        guard(self.quarantine_list(), Some(self.base()), target, action).await
    }

    /// See [`guard_again`].
    pub(crate) async fn guard_again(&self, target: &Target, action: &str) -> bool {
        guard_again(self.quarantine_list(), Some(self.base()), target, action).await
    }

    /// As [`keep_candidate`], for the folder of a member.
    pub(crate) async fn keep_unsaved(&self, target: &Target, reason: &str) -> bool {
        keep_unsaved(self.quarantine_list(), Some(self.base()), target, reason).await
    }

    /// As [`candidate_removed`], for the folder of a member.
    pub(crate) async fn strike_unsaved(&self, path: &Path) {
        strike_unsaved(self.quarantine_list(), path, "成员的工作目录").await;
    }
}

/// Binds the quarantine list to `state`'s database, without anything else a start does. Used by `--mcp-stdio` so
/// quarantined folders recorded by MCP worker runs persist in `app_settings`, where the next start finds them.
/// Under `cfg(test)`, binds the per-`data_dir` list used by [`Worktrees::new`] so unit tests
/// remain isolated from [`Quarantine::global`] and from each other.
pub fn bind_database(state: &Shared) {
    #[cfg(not(test))]
    Quarantine::global().use_database(state);
    #[cfg(test)]
    Quarantine::for_data_dir_for_test(&state.data_dir).use_database(state);
}

#[cfg(test)]
#[path = "worktree_quarantine_tests.rs"]
pub(crate) mod tests;

#[cfg(test)]
#[path = "worktree_quarantine_busy_tests.rs"]
mod busy_tests;
