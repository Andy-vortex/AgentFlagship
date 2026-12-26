//! `history.db`: opened with the pragmas of process.md, migrated to the same schema as the
//! TypeScript kernel (`SCHEMA_MIGRATIONS` in packages/kernel/src/db/database.ts) up to version 6
//! and then to this kernel's own versions 7 to 12, and used only from one dedicated thread so a slow
//! query never blocks the async server.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::mpsc;
use std::thread::JoinHandle;

use rusqlite::functions::FunctionFlags;
use rusqlite::{Connection, OpenFlags, TransactionBehavior, params};
use serde_json::json;

use crate::error::ApiError;
use crate::{fsutil, logging, util};

/// Highest schema version this kernel knows. Versions 1–6 are shared with the TypeScript kernel
/// (`LATEST_SCHEMA_VERSION` there is 6); versions 7 (the small world), 8 (local folder projects), 9 (the world's layout and ledger rebuild), 10 (the organization), 11 (work on local folder projects) and 12 (scheduled tasks) exist only here.
pub const LATEST_SCHEMA_VERSION: i64 = 12;

pub struct Migration {
    pub version: i64,
    pub name: &'static str,
    pub up: fn(&Connection) -> rusqlite::Result<()>,
}

const SCHEMA_MIGRATIONS_TABLE: &str = include_str!("../sql/000_schema_migrations.sql");

fn v1(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(include_str!("../sql/001_core.sql"))?;
    ensure_column(conn, "sessions", "rolling_summary", "TEXT NOT NULL DEFAULT ''")?;
    ensure_column(conn, "sessions", "summarized_count", "INTEGER NOT NULL DEFAULT 0")?;
    ensure_column(conn, "project_memories", "category", "TEXT NOT NULL DEFAULT 'experience'")?;
    ensure_column(conn, "project_memories", "pinned", "INTEGER NOT NULL DEFAULT 0")?;
    conn.execute_batch(include_str!("../sql/001_fts.sql"))
}
fn v2(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(include_str!("../sql/002_core.sql"))?;
    conn.execute_batch(include_str!("../sql/002_fts.sql"))
}
fn v3(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(include_str!("../sql/003.sql"))
}
fn v4(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(include_str!("../sql/004.sql"))
}
fn v5(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(include_str!("../sql/005.sql"))
}
fn v6(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(include_str!("../sql/006.sql"))
}
/// The small world (stage 2 and 3). Re-entrant: the DDL is `IF NOT EXISTS` and the one profile
/// row is `INSERT OR IGNORE`, so `economy_started_at` keeps the moment of the first upgrade.
fn v7(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(include_str!("../sql/007_world.sql"))?;
    let now = util::now_ms();
    conn.execute("INSERT OR IGNORE INTO world_profile (id, economy_started_at, updated_at) VALUES (1, ?, ?)", params![now, now])?;
    Ok(())
}
/// Local folder projects: the registry of folders that are not Git repositories. Re-entrant.
pub(crate) fn v8(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(include_str!("../sql/008_local_projects.sql"))
}
/// Local folder projects at work: the size the user agreed to and this program's own sync commits.
pub(crate) fn v11(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(include_str!("../sql/011_local_turns.sql"))
}
#[path = "db_busy.rs"]
pub mod busy;
#[path = "db_world_upgrade.rs"]
mod world_upgrade;

pub const MIGRATIONS: &[Migration] = &[
    Migration { version: 1, name: "baseline_v1_core_and_fts", up: v1 },
    Migration { version: 2, name: "v2_repo_code_index", up: v2 },
    Migration { version: 3, name: "v3_blueprints_and_context_packs", up: v3 },
    Migration { version: 4, name: "v4_token_efficiency_telemetry", up: v4 },
    Migration { version: 5, name: "delivery_ledger_and_stage_claims", up: v5 },
    Migration { version: 6, name: "consent_gates", up: v6 },
    Migration { version: 7, name: "world_profiles_and_ledger", up: v7 },
    Migration { version: 8, name: "local_folder_projects", up: v8 },
    Migration { version: 9, name: "world_layout_and_ledger_rebuild", up: world_upgrade::up },
    Migration { version: 10, name: "organization", up: crate::org::store::up },
    Migration { version: 11, name: "local_folder_turns", up: v11 },
    Migration { version: 12, name: "scheduled_tasks", up: crate::schedule::store::up },
];

/// Adds a column only when the table lacks it (`ensureColumn` in the TypeScript kernel).
pub(crate) fn ensure_column(conn: &Connection, table: &str, column: &str, ddl: &str) -> rusqlite::Result<()> {
    let mut stmt = conn.prepare(&format!("PRAGMA table_info({table})"))?;
    let exists = stmt.query_map([], |row| row.get::<_, String>(1))?.flatten().any(|name| name == column);
    if !exists {
        conn.execute_batch(&format!("ALTER TABLE {table} ADD COLUMN {column} {ddl};"))?;
    }
    Ok(())
}

pub fn user_version(conn: &Connection) -> rusqlite::Result<i64> {
    conn.query_row("PRAGMA user_version", [], |row| row.get(0))
}

#[derive(Debug)]
pub enum MigrationError {
    Sql { version: i64, error: rusqlite::Error },
}

impl std::fmt::Display for MigrationError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            MigrationError::Sql { version, error } => write!(f, "迁移到版本 {version} 失败: {error}"),
        }
    }
}

/// Applies every step above the current `user_version`, each in its own transaction that also
/// records the step in `schema_migrations` and sets `user_version`. A failing step is rolled back
/// and stops the run; earlier steps stay committed, as in the TypeScript kernel.
pub fn run_migrations(conn: &Connection, steps: &[Migration]) -> Result<Vec<i64>, MigrationError> {
    migrate(conn, steps, &mut |_| {})
}

/// `run_migrations` with a call before each step's transaction (tests use it to let a second
/// connection upgrade the same file at that moment).
fn migrate(conn: &Connection, steps: &[Migration], before_step: &mut dyn FnMut(i64)) -> Result<Vec<i64>, MigrationError> {
    let wrap = |version| move |error| MigrationError::Sql { version, error };
    conn.execute_batch(SCHEMA_MIGRATIONS_TABLE).map_err(wrap(0))?;
    let current = user_version(conn).map_err(wrap(0))?;
    let mut applied = Vec::new();
    for step in steps.iter().filter(|s| s.version > current) {
        before_step(step.version);
        conn.execute_batch("BEGIN IMMEDIATE;").map_err(wrap(step.version))?;
        // Another process (the kernel and `--mcp-stdio` open the same file) may have applied this
        // step since `current` was read; under the write lock the version is final.
        match user_version(conn) {
            Ok(now) if now >= step.version => {
                conn.execute_batch("COMMIT;").map_err(wrap(step.version))?;
                continue;
            }
            Ok(_) => {}
            Err(error) => {
                let _ = conn.execute_batch("ROLLBACK;");
                return Err(MigrationError::Sql { version: step.version, error });
            }
        }
        let result = (step.up)(conn)
            .and_then(|_| {
                conn.execute(
                    "INSERT OR REPLACE INTO schema_migrations (version, name, applied_at) VALUES (?, ?, ?)",
                    params![step.version, step.name, util::now_ms()],
                )
            })
            .and_then(|_| conn.execute_batch(&format!("PRAGMA user_version = {};", step.version)))
            .and_then(|_| conn.execute_batch("COMMIT;"));
        if let Err(error) = result {
            let _ = conn.execute_batch("ROLLBACK;");
            return Err(MigrationError::Sql { version: step.version, error });
        }
        applied.push(step.version);
    }
    Ok(applied)
}

/// `isTimelineNoise` from packages/shared/src/protocol.ts: SYSTEM_EVENT lines about failed checks
/// and rework rounds are kept out of the windowed timeline.
pub fn is_timeline_noise(content: &str) -> bool {
    if content.contains("未通过质检") {
        return true;
    }
    // /触发第\s*\d+\s*次返工/
    let mut rest = content;
    while let Some(index) = rest.find("触发第") {
        let after = rest[index + "触发第".len()..].trim_start();
        let digits = after.chars().take_while(|c| c.is_ascii_digit()).count();
        if digits > 0 && after[digits..].trim_start().starts_with("次返工") {
            return true;
        }
        rest = &rest[index + "触发第".len()..];
    }
    false
}

#[derive(Debug)]
pub enum OpenError {
    /// The file's `user_version` is above what this kernel supports; nothing was changed.
    Newer {
        found: i64,
    },
    Backup(String),
    Migration(MigrationError),
    Io(String),
    Sql(rusqlite::Error),
}

impl std::fmt::Display for OpenError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            OpenError::Newer { found } => {
                write!(f, "数据库版本 {found} 高于本内核支持的版本 {LATEST_SCHEMA_VERSION}，请使用更新的内核；数据库未被改动")
            }
            OpenError::Backup(text) => write!(f, "升级前备份失败，已停止启动，请检查磁盘和权限: {text}"),
            OpenError::Migration(error) => write!(f, "{error}"),
            OpenError::Io(text) => write!(f, "无法打开数据目录: {text}"),
            OpenError::Sql(error) => write!(f, "无法打开数据库: {error}"),
        }
    }
}

impl From<rusqlite::Error> for OpenError {
    fn from(error: rusqlite::Error) -> Self {
        OpenError::Sql(error)
    }
}

/// Name of the one-time copy taken before an existing database at `version` is migrated.
/// The TypeScript kernel's `history.db.pre-1.7.0.bak` is a different file and is never touched.
pub fn backup_path(db_path: &Path, version: i64) -> PathBuf {
    let mut name = db_path.file_name().unwrap_or_default().to_os_string();
    name.push(format!(".schema-v{version}.bak"));
    db_path.with_file_name(name)
}

pub(crate) fn sibling(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(suffix);
    path.with_file_name(name)
}

/// `user_version` from the 100-byte header of a database file (big-endian at offset 60), or `None`
/// when the file does not start with the SQLite header. Reading the bytes never creates `-wal` or
/// `-shm` files, which even a read-only SQLite connection to a WAL database does.
fn header_version(path: &Path) -> std::io::Result<Option<i64>> {
    use std::io::Read;
    let mut header = [0u8; 100];
    let mut file = fs::File::open(path)?;
    let mut read = 0;
    while read < header.len() {
        match file.read(&mut header[read..])? {
            0 => return Ok(None),
            n => read += n,
        }
    }
    if &header[..16] != b"SQLite format 3\0" {
        return Ok(None);
    }
    Ok(Some(i64::from(i32::from_be_bytes([header[60], header[61], header[62], header[63]]))))
}

/// Reads `user_version` without changing the file and without creating any file next to it.
/// `None` when the file is missing or empty. Only when a `-wal` or `-journal` file is already there
/// (the header may then be older than the committed state) or the header is not SQLite's does it
/// ask SQLite, read-only.
fn existing_version(db_path: &Path) -> Result<Option<i64>, OpenError> {
    match fs::metadata(db_path) {
        Ok(meta) if meta.len() > 0 => {}
        _ => return Ok(None),
    }
    let pending = ["-wal", "-journal"].iter().any(|suffix| fs::symlink_metadata(sibling(db_path, suffix)).is_ok());
    if !pending && let Some(version) = header_version(db_path).map_err(|e| OpenError::Io(e.to_string()))? {
        return Ok(Some(version));
    }
    let conn = Connection::open_with_flags(db_path, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX)?;
    conn.busy_timeout(std::time::Duration::from_secs(5))?;
    let version = user_version(&conn)?;
    Ok(Some(version))
}

/// How a finished backup is published and made durable. The kernel always uses `REAL_PUBLISH`;
/// tests swap single steps to stand in for volumes without hard links and for failures.
struct Publish {
    link: fn(&Path, &Path) -> std::io::Result<()>,
    rename: fn(&Path, &Path) -> std::io::Result<()>,
    sync: fn(&Path) -> std::io::Result<()>,
}

/// Flushes a finished file to the disk (`FlushFileBuffers` needs write access on Windows).
pub(crate) fn sync_file(path: &Path) -> std::io::Result<()> {
    fs::OpenOptions::new().read(true).write(true).open(path)?.sync_all()
}

const REAL_PUBLISH: Publish =
    Publish { link: |from, to| fs::hard_link(from, to), rename: |from, to| fs::rename(from, to), sync: sync_file };

/// An existing file under the backup's name counts when it is a SQLite file of `version`; then it
/// is a backup this or another kernel process finished (only finished, checked copies ever get
/// that name).
fn existing_backup(target: &Path, version: i64) -> Result<bool, OpenError> {
    let meta = match fs::symlink_metadata(target) {
        Ok(meta) => meta,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(OpenError::Backup(format!("{}: {error}", target.display()))),
    };
    let valid = meta.is_file() && matches!(header_version(target), Ok(Some(found)) if found == version);
    if valid { Ok(true) } else { Err(OpenError::Backup(format!("{} 不是有效的备份文件", target.display()))) }
}

/// One complete, checked copy (`VACUUM INTO`, which includes what is still in the WAL), flushed to
/// disk under a temporary name and then published under its final name in one step: with a hard
/// link, so an existing backup is never replaced, or, where the volume has no hard links (FAT32,
/// exFAT, some network shares), with a rename. A backup that another process published first
/// (two kernels starting at once) counts as done. Any other failure stops the start with its
/// reason, and no partial file is ever left under the final name.
fn take_backup(db_path: &Path, version: i64) -> Result<Option<PathBuf>, OpenError> {
    take_backup_with(db_path, version, &REAL_PUBLISH)
}

fn take_backup_with(db_path: &Path, version: i64, publish: &Publish) -> Result<Option<PathBuf>, OpenError> {
    let target = backup_path(db_path, version);
    if existing_backup(&target, version)? {
        return Ok(None);
    }
    let temp = sibling(&target, &format!(".{}.tmp", util::uuid_prefix(8)));
    let result = (|| -> Result<bool, OpenError> {
        let backup_error = |e: std::io::Error| OpenError::Backup(e.to_string());
        let source = Connection::open_with_flags(db_path, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX)?;
        source.busy_timeout(std::time::Duration::from_secs(5))?;
        source.execute("VACUUM INTO ?", [temp.to_string_lossy().as_ref()])?;
        drop(source);
        fsutil::make_file_private(&temp, &mut |m| logging::warn("DB", &m, json!({})));
        let copy = Connection::open_with_flags(&temp, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        let check: String = copy.query_row("PRAGMA quick_check", [], |row| row.get(0))?;
        let copied = user_version(&copy)?;
        drop(copy);
        if check != "ok" {
            return Err(OpenError::Backup("备份校验未通过".into()));
        }
        if copied != version {
            // Another process upgraded the file between the version check and the copy; it took
            // the backup of `version` before it did.
            return if existing_backup(&target, version)? {
                Ok(false)
            } else {
                Err(OpenError::Backup(format!("数据库在备份期间被升级到版本 {copied}，未找到版本 {version} 的备份")))
            };
        }
        (publish.sync)(&temp).map_err(backup_error)?;
        match (publish.link)(&temp, &target) {
            Ok(()) => return Ok(true),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => return existing_backup(&target, version).map(|_| false),
            Err(error) => {
                logging::warn("DB", "无法用硬链接发布升级前备份，改为改名", json!({ "error": error.to_string() }));
            }
        }
        // Without hard links: a rename replaces an existing file, so look first; a backup that
        // appears in between is a complete copy of the same version and is replaced by another one.
        if existing_backup(&target, version)? {
            return Ok(false);
        }
        (publish.rename)(&temp, &target).map_err(backup_error)?;
        #[cfg(unix)]
        if let Some(dir) = target.parent() {
            fs::File::open(dir).and_then(|d| d.sync_all()).map_err(backup_error)?;
        }
        Ok(true)
    })();
    let _ = fs::remove_file(&temp);
    match result {
        Ok(true) => Ok(Some(target)),
        Ok(false) => Ok(None),
        Err(OpenError::Sql(e)) => Err(OpenError::Backup(e.to_string())),
        Err(other) => Err(other),
    }
}

/// Pragmas of process.md "SQLite database".
fn configure(conn: &Connection) -> rusqlite::Result<()> {
    conn.busy_timeout(std::time::Duration::from_secs(5))?;
    conn.execute_batch(
        "PRAGMA journal_mode = WAL;
         PRAGMA foreign_keys = ON;
         PRAGMA wal_autocheckpoint = 200;
         PRAGMA journal_size_limit = 2097152;
         PRAGMA temp_store = MEMORY;",
    )?;
    conn.create_scalar_function("af_timeline_noise", 1, FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_DETERMINISTIC, |ctx| {
        let text: Option<String> = ctx.get(0).ok();
        Ok(i64::from(is_timeline_noise(text.as_deref().unwrap_or(""))))
    })
}

pub struct Opened {
    pub conn: Connection,
    pub previous_version: Option<i64>,
    pub applied: Vec<i64>,
    pub backup: Option<PathBuf>,
}

/// Opens `<data>/history.db` the way the kernel does on start-up. The data folder must exist.
pub fn open_database(data_dir: &Path) -> Result<Opened, OpenError> {
    let path = data_dir.join("history.db");
    let previous_version = existing_version(&path)?;
    if let Some(found) = previous_version
        && found > LATEST_SCHEMA_VERSION
    {
        return Err(OpenError::Newer { found });
    }
    let backup = match previous_version {
        Some(version) if version < LATEST_SCHEMA_VERSION => take_backup(&path, version)?,
        _ => None,
    };
    if !path.exists() {
        // Owner-only before SQLite opens it; -wal and -shm inherit its mode.
        fsutil::write_new_private_file(&path, b"").map_err(|e| OpenError::Io(e.to_string()))?;
    }
    let mut conn = Connection::open(&path)?;
    configure(&conn)?;
    // `transaction()` takes the write lock at its start, where SQLite waits (`busy_timeout`) while
    // another process writes. A deferred one that reads first asks for that lock in the middle, and
    // there SQLite does not wait: it fails at once with "database is locked". Transactions that only
    // read ask for `Deferred` themselves.
    conn.set_transaction_behavior(TransactionBehavior::Immediate);
    // A newer kernel may have upgraded the file since the first look.
    let found = user_version(&conn)?;
    if found > LATEST_SCHEMA_VERSION {
        return Err(OpenError::Newer { found });
    }
    let applied = run_migrations(&conn, MIGRATIONS).map_err(OpenError::Migration)?;
    // Housekeeping as in the TypeScript kernel; failures never block start-up.
    if let Err(error) = conn.execute_batch(
        "UPDATE thread_nodes SET log_snapshot = substr(log_snapshot, -16000) WHERE length(log_snapshot) > 16000;
         PRAGMA optimize;",
    ) {
        logging::warn("DB", "启动维护语句失败", json!({ "error": error.to_string() }));
    }
    for suffix in ["", "-wal", "-shm"] {
        fsutil::make_file_private(&sibling(&path, suffix), &mut |m| logging::warn("DB", &m, json!({})));
    }
    Ok(Opened { conn, previous_version, applied, backup })
}

type Job = Box<dyn FnOnce(&mut Connection) + Send>;

/// Handle to the connection thread. Every query runs there, one at a time.
pub struct Db {
    sender: Mutex<Option<mpsc::Sender<Job>>>,
    thread: Mutex<Option<JoinHandle<()>>>,
    /// Told after every job that changed rows.
    written: std::sync::Arc<tokio::sync::Notify>,
    #[cfg(test)]
    closed_calls: std::sync::atomic::AtomicUsize,
}

impl Db {
    pub fn start(mut conn: Connection) -> Db {
        let (sender, receiver) = mpsc::channel::<Job>();
        let written = std::sync::Arc::new(tokio::sync::Notify::new());
        let tell = written.clone();
        let thread = std::thread::Builder::new()
            .name("af-db".into())
            .spawn(move || {
                while let Ok(job) = receiver.recv() {
                    let before = conn.total_changes();
                    job(&mut conn);
                    if conn.total_changes() != before {
                        tell.notify_waiters();
                    }
                    crate::world::events::hand_off(&conn);
                }
                if let Err((_, error)) = conn.close() {
                    logging::warn("DB", "关闭数据库失败", json!({ "error": error.to_string() }));
                }
            })
            .expect("cannot start the database thread");
        Db {
            sender: Mutex::new(Some(sender)),
            thread: Mutex::new(Some(thread)),
            written,
            #[cfg(test)]
            closed_calls: std::sync::atomic::AtomicUsize::new(0),
        }
    }

    /// Runs `job` on the connection thread and waits for its result without blocking the runtime.
    pub async fn call<T, F>(&self, job: F) -> Result<T, ApiError>
    where
        T: Send + 'static,
        F: FnOnce(&mut Connection) -> Result<T, ApiError> + Send + 'static,
    {
        let (reply, answer) = tokio::sync::oneshot::channel();
        let sender = self.sender.lock().unwrap_or_else(|p| p.into_inner()).clone();
        let Some(sender) = sender else {
            #[cfg(test)]
            self.closed_calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            return Err(ApiError::unavailable());
        };
        sender
            .send(Box::new(move |conn| {
                let _ = reply.send(job(conn));
            }))
            .map_err(|_| {
                #[cfg(test)]
                self.closed_calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                ApiError::unavailable()
            })?;
        answer.await.map_err(|_| ApiError::unavailable())?
    }

    /// Ends after the next job, from now on, that wrote something: the write lock could be had.
    pub fn written(&self) -> std::pin::Pin<Box<dyn Future<Output = ()> + Send>> {
        Box::pin(self.written.clone().notified_owned())
    }

    /// Stops accepting jobs, lets queued ones finish and closes the connection.
    pub fn close(&self) {
        self.sender.lock().unwrap_or_else(|p| p.into_inner()).take();
        if let Some(thread) = self.thread.lock().unwrap_or_else(|p| p.into_inner()).take() {
            let _ = thread.join();
        }
    }

    /// Number of `Db::call` invocations attempted after `close()` (for shutdown tests).
    #[cfg(test)]
    pub fn closed_call_count(&self) -> usize {
        self.closed_calls.load(std::sync::atomic::Ordering::SeqCst)
    }
}

#[cfg(test)]
#[path = "db_tests.rs"]
mod tests;
