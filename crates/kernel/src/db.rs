//! `history.db`: opened with the pragmas of process.md, migrated to the same schema as the
//! TypeScript kernel (`SCHEMA_MIGRATIONS` in packages/kernel/src/db/database.ts) up to version 6
//! and then to this kernel's own versions 7 to 9, and used only from one dedicated thread so a slow
//! query never blocks the async server.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::mpsc;
use std::thread::JoinHandle;

use rusqlite::functions::FunctionFlags;
use rusqlite::{Connection, OpenFlags, params};
use serde_json::json;

use crate::error::ApiError;
use crate::{fsutil, logging, util};

/// Highest schema version this kernel knows. Versions 1–6 are shared with the TypeScript kernel
/// (`LATEST_SCHEMA_VERSION` there is 6); versions 7 (the small world), 8 (local folder projects) and 9 (the world's layout and ledger rebuild) exist only here.
pub const LATEST_SCHEMA_VERSION: i64 = 9;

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
];

/// Adds a column only when the table lacks it (`ensureColumn` in the TypeScript kernel).
fn ensure_column(conn: &Connection, table: &str, column: &str, ddl: &str) -> rusqlite::Result<()> {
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
    let conn = Connection::open(&path)?;
    configure(&conn)?;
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
    #[cfg(test)]
    closed_calls: std::sync::atomic::AtomicUsize,
}

impl Db {
    pub fn start(mut conn: Connection) -> Db {
        let (sender, receiver) = mpsc::channel::<Job>();
        let thread = std::thread::Builder::new()
            .name("af-db".into())
            .spawn(move || {
                while let Ok(job) = receiver.recv() {
                    job(&mut conn);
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
mod tests {
    use super::*;

    fn schema(conn: &Connection) -> Vec<(String, String, String)> {
        let mut stmt = conn
            .prepare("SELECT type, name, coalesce(sql, '') FROM sqlite_master WHERE name NOT LIKE 'sqlite_%' ORDER BY type, name")
            .unwrap();
        stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).unwrap().map(Result::unwrap).collect()
    }

    fn migrated_to(version: i64) -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        configure(&conn).unwrap();
        let steps: Vec<&Migration> = MIGRATIONS.iter().filter(|m| m.version <= version).collect();
        for step in steps {
            run_migrations(&conn, std::slice::from_ref(step)).unwrap();
        }
        conn
    }

    #[test]
    fn bundled_sqlite_has_fts5_with_trigram() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch("CREATE VIRTUAL TABLE t USING fts5(x, tokenize='trigram'); INSERT INTO t VALUES ('你好契约');").unwrap();
        let n: i64 = conn.query_row("SELECT count(*) FROM t WHERE t MATCH '好契约'", [], |r| r.get(0)).unwrap();
        assert_eq!(n, 1);
    }

    /// Every object version 7 adds, as (type, name). `sqlite_sequence` is SQLite's own table for
    /// the first AUTOINCREMENT table; the autoindexes back the PRIMARY KEY and UNIQUE constraints.
    const V7_OBJECTS: &[(&str, &str)] = &[
        ("index", "sqlite_autoindex_member_equipment_1"),
        ("index", "sqlite_autoindex_member_equipment_2"),
        ("index", "sqlite_autoindex_member_profiles_1"),
        ("index", "sqlite_autoindex_world_balances_1"),
        ("index", "sqlite_autoindex_world_ledger_1"),
        ("index", "sqlite_autoindex_world_owned_items_1"),
        ("index", "sqlite_autoindex_world_owned_items_2"),
        ("index", "world_ledger_agent"),
        ("index", "world_ledger_run"),
        ("index", "world_owned_owner"),
        ("table", "member_equipment"),
        ("table", "member_profiles"),
        ("table", "sqlite_sequence"),
        ("table", "world_balances"),
        ("table", "world_ledger"),
        ("table", "world_owned_items"),
        ("table", "world_profile"),
        ("trigger", "world_ledger_no_delete"),
        ("trigger", "world_ledger_no_overwrite"),
        ("trigger", "world_ledger_no_update"),
        ("trigger", "world_ledger_post"),
    ];

    /// Every object of sqlite_master, internal ones included, as (type, name, sql).
    fn full_schema(conn: &Connection) -> Vec<(String, String, String)> {
        let mut stmt = conn.prepare("SELECT type, name, coalesce(sql, '') FROM sqlite_master ORDER BY type, name").unwrap();
        stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).unwrap().map(Result::unwrap).collect()
    }

    #[test]
    fn version_7_adds_exactly_the_world_objects_and_leaves_version_6_untouched() {
        let before = full_schema(&migrated_to(6));
        let after = full_schema(&migrated_to(7));
        for object in &before {
            assert!(after.contains(object), "a version 6 object changed or vanished: {object:?}");
        }
        let added: Vec<(&str, &str)> = after.iter().filter(|o| !before.contains(o)).map(|(t, n, _)| (t.as_str(), n.as_str())).collect();
        assert_eq!(added, V7_OBJECTS);
    }

    #[test]
    fn fresh_database_reaches_the_latest_version_with_every_step_recorded() {
        let conn = migrated_to(0);
        let applied = run_migrations(&conn, MIGRATIONS).unwrap();
        assert_eq!(applied, (1..=LATEST_SCHEMA_VERSION).collect::<Vec<_>>());
        assert_eq!(user_version(&conn).unwrap(), LATEST_SCHEMA_VERSION);
        let rows: Vec<(i64, String)> = conn
            .prepare("SELECT version, name FROM schema_migrations ORDER BY version")
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        let expected: Vec<(i64, String)> = MIGRATIONS.iter().map(|m| (m.version, m.name.to_string())).collect();
        assert_eq!(rows, expected);
        for table in [
            "sessions",
            "messages_fts",
            "repo_symbols_fts",
            "external_source_consents",
            "workspace_command_approvals",
            "world_profile",
            "member_profiles",
            "world_ledger",
            "world_balances",
            "world_owned_items",
            "member_equipment",
            "local_projects",
        ] {
            assert!(schema(&conn).iter().any(|(_, name, _)| name == table), "{table}");
        }
        let (rows, name, started, updated): (i64, String, i64, i64) = conn
            .query_row("SELECT count(*), display_name, economy_started_at, updated_at FROM world_profile", [], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
            })
            .unwrap();
        assert_eq!((rows, name.as_str()), (1, "我的办公室"));
        assert!(started > 0 && started == updated);
        let columns: Vec<String> =
            conn.prepare("PRAGMA table_info(sessions)").unwrap().query_map([], |r| r.get(1)).unwrap().map(Result::unwrap).collect();
        assert!(columns.contains(&"rolling_summary".to_string()) && columns.contains(&"summarized_count".to_string()));
    }

    #[test]
    fn every_intermediate_version_migrates_to_the_same_schema_and_keeps_data() {
        let fresh = migrated_to(LATEST_SCHEMA_VERSION);
        let reference = schema(&fresh);
        for start in 1..LATEST_SCHEMA_VERSION {
            let conn = migrated_to(start);
            assert_eq!(user_version(&conn).unwrap(), start);
            conn.execute(
                "INSERT INTO sessions (id, title, workspace_path, supervisor_agent_id, created_at, updated_at) VALUES ('s1', 't', '/w', 'claude', 1, 1)",
                [],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO messages (id, session_id, sender_id, type, content, timestamp) VALUES ('m1', 's1', 'user', 'USER_TEXT', '迁移前的消息', 2)",
                [],
            )
            .unwrap();
            let applied = run_migrations(&conn, MIGRATIONS).unwrap();
            assert_eq!(applied, ((start + 1)..=LATEST_SCHEMA_VERSION).collect::<Vec<_>>(), "from {start}");
            assert_eq!(user_version(&conn).unwrap(), LATEST_SCHEMA_VERSION);
            assert_eq!(schema(&conn), reference, "schema after migrating from {start}");
            let hits: i64 =
                conn.query_row("SELECT count(*) FROM messages_fts WHERE messages_fts MATCH '迁移前'", [], |r| r.get(0)).unwrap();
            assert_eq!(hits, 1);
        }
    }

    #[test]
    fn a_failing_step_rolls_back_and_stops() {
        fn broken(conn: &Connection) -> rusqlite::Result<()> {
            conn.execute_batch("CREATE TABLE half_done (x); THIS IS NOT SQL;")
        }
        let conn = migrated_to(5);
        let steps = [Migration { version: 6, name: "broken", up: broken }];
        let error = run_migrations(&conn, &steps).unwrap_err();
        assert!(matches!(error, MigrationError::Sql { version: 6, .. }));
        assert_eq!(user_version(&conn).unwrap(), 5);
        assert!(!schema(&conn).iter().any(|(_, name, _)| name == "half_done"));
        let recorded: i64 = conn.query_row("SELECT count(*) FROM schema_migrations WHERE version = 6", [], |r| r.get(0)).unwrap();
        assert_eq!(recorded, 0);
    }

    #[test]
    fn newer_database_is_refused_without_changes() {
        let dir = util::test_dir("newer");
        let path = dir.join("history.db");
        {
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch(&format!("CREATE TABLE future (x); PRAGMA user_version = {};", LATEST_SCHEMA_VERSION + 1)).unwrap();
        }
        let before = fs::read(&path).unwrap();
        let error = open_database(&dir).err().expect("must refuse");
        assert!(matches!(error, OpenError::Newer { found } if found == LATEST_SCHEMA_VERSION + 1));
        assert_eq!(fs::read(&path).unwrap(), before);
        assert!(!backup_path(&path, LATEST_SCHEMA_VERSION + 1).exists());
        fs::remove_dir_all(&dir).unwrap();
    }

    fn names_in(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(dir).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
        names.sort();
        names
    }

    /// Ruling 11: the version is read from the header, so a WAL database above the latest version is refused
    /// without a `-wal` or `-shm` file (a read-only SQLite connection leaves both behind).
    #[test]
    fn a_newer_wal_database_is_refused_without_any_new_file() {
        let dir = util::test_dir("newer-wal");
        let path = dir.join("history.db");
        {
            let conn = Connection::open(&path).unwrap();
            configure(&conn).unwrap();
            run_migrations(&conn, MIGRATIONS).unwrap();
            conn.execute_batch(&format!("PRAGMA user_version = {};", LATEST_SCHEMA_VERSION + 1)).unwrap();
        }
        let names = names_in(&dir);
        assert_eq!(names, ["history.db"], "the closing connection removed its -wal and -shm");
        let before = fs::read(&path).unwrap();
        let error = open_database(&dir).err().expect("must refuse");
        assert!(matches!(error, OpenError::Newer { found } if found == LATEST_SCHEMA_VERSION + 1), "{error}");
        assert_eq!(names_in(&dir), names);
        assert_eq!(fs::read(&path).unwrap(), before);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_header_gives_the_same_version_as_sqlite() {
        let dir = util::test_dir("header");
        let path = dir.join("history.db");
        for version in [0, 1, 7, 8, 65_536, i64::from(i32::MAX), -1] {
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch(&format!("CREATE TABLE IF NOT EXISTS t (x); PRAGMA user_version = {version};")).unwrap();
            drop(conn);
            assert_eq!(header_version(&path).unwrap(), Some(version));
            assert_eq!(existing_version(&path).unwrap(), Some(version));
        }
        let other = dir.join("not-a-db");
        fs::write(&other, vec![b'x'; 200]).unwrap();
        assert_eq!(header_version(&other).unwrap(), None);
        assert!(matches!(existing_version(&other), Err(OpenError::Sql(_))), "SQLite reports a file that is not a database");
        fs::write(&other, b"SQLite format 3\0short").unwrap();
        assert_eq!(header_version(&other).unwrap(), None);
        fs::remove_dir_all(&dir).unwrap();
    }

    /// A version 4 database in `dir`, as an earlier kernel left it.
    fn version_4_database(name: &str) -> (util::TestDir, PathBuf) {
        let dir = util::test_dir(name);
        let path = dir.join("history.db");
        let conn = Connection::open(&path).unwrap();
        configure(&conn).unwrap();
        run_migrations(&conn, &MIGRATIONS[..4]).unwrap();
        conn.execute(
            "INSERT INTO sessions (id, title, workspace_path, supervisor_agent_id, created_at, updated_at) VALUES ('s1', '旧', '/w', 'claude', 1, 1)",
            [],
        )
        .unwrap();
        (dir, path)
    }

    fn assert_backup_of_4(backup: &Path) {
        let copy = Connection::open_with_flags(backup, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
        assert_eq!(user_version(&copy).unwrap(), 4);
        let title: String = copy.query_row("SELECT title FROM sessions", [], |r| r.get(0)).unwrap();
        assert_eq!(title, "旧");
    }

    fn no_links(_: &Path, _: &Path) -> std::io::Result<()> {
        Err(std::io::Error::from(std::io::ErrorKind::Unsupported))
    }

    #[test]
    fn without_hard_links_the_backup_is_published_by_rename() {
        let (dir, path) = version_4_database("backup-nolink");
        let publish = Publish { link: no_links, ..REAL_PUBLISH };
        let target = backup_path(&path, 4);
        assert_eq!(take_backup_with(&path, 4, &publish).unwrap().as_deref(), Some(target.as_path()));
        assert_backup_of_4(&target);
        assert_eq!(names_in(&dir), ["history.db", "history.db-shm", "history.db-wal", "history.db.schema-v4.bak"]);
        // The next start finds it and takes no second copy.
        assert!(take_backup_with(&path, 4, &publish).unwrap().is_none());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_backup_another_process_published_first_counts_as_done() {
        // The other process publishes its copy just before this one, with a link …
        fn link_lost_race(from: &Path, to: &Path) -> std::io::Result<()> {
            fs::copy(from, to)?;
            fs::hard_link(from, to)
        }
        // … or, on a volume without links, just before the rename.
        fn no_links_lost_race(from: &Path, to: &Path) -> std::io::Result<()> {
            fs::copy(from, to)?;
            no_links(from, to)
        }
        fn never_rename(_: &Path, _: &Path) -> std::io::Result<()> {
            panic!("an existing backup must not be replaced")
        }
        for (name, link) in
            [("backup-race-link", link_lost_race as fn(&Path, &Path) -> std::io::Result<()>), ("backup-race-rename", no_links_lost_race)]
        {
            let (dir, path) = version_4_database(name);
            let publish = Publish { link, rename: never_rename, ..REAL_PUBLISH };
            assert!(take_backup_with(&path, 4, &publish).unwrap().is_none(), "{name}");
            assert_backup_of_4(&backup_path(&path, 4));
            assert_eq!(names_in(&dir), ["history.db", "history.db-shm", "history.db-wal", "history.db.schema-v4.bak"], "{name}");
            fs::remove_dir_all(&dir).unwrap();
        }
    }

    #[test]
    fn two_kernels_backing_up_at_once_both_start() {
        let (dir, path) = version_4_database("backup-both");
        let barrier = std::sync::Barrier::new(2);
        let results: Vec<Result<Option<PathBuf>, String>> = std::thread::scope(|scope| {
            let handles: Vec<_> = (0..2)
                .map(|_| {
                    scope.spawn(|| {
                        barrier.wait();
                        take_backup(&path, 4).map_err(|e| e.to_string())
                    })
                })
                .collect();
            handles.into_iter().map(|h| h.join().unwrap()).collect()
        });
        assert!(results.iter().all(Result::is_ok), "{results:?}");
        assert!(results.iter().any(|r| r.as_ref().unwrap().is_some()), "one of them took the backup: {results:?}");
        assert_backup_of_4(&backup_path(&path, 4));
        assert_eq!(names_in(&dir), ["history.db", "history.db-shm", "history.db-wal", "history.db.schema-v4.bak"]);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_failed_backup_stops_the_start_and_leaves_no_partial_file() {
        fn disk_full(_: &Path, _: &Path) -> std::io::Result<()> {
            Err(std::io::Error::other("磁盘已满"))
        }
        fn sync_fails(_: &Path) -> std::io::Result<()> {
            Err(std::io::Error::other("磁盘已满"))
        }
        // A rename that fails after it wrote part of the file under the final name is not
        // possible (a rename is one step), so the failure points are the flush and the rename.
        for (name, publish) in [
            ("backup-rename-fails", Publish { link: no_links, rename: disk_full, ..REAL_PUBLISH }),
            ("backup-sync-fails", Publish { sync: sync_fails, ..REAL_PUBLISH }),
            ("backup-link-fails", Publish { link: disk_full, rename: disk_full, ..REAL_PUBLISH }),
        ] {
            let (dir, path) = version_4_database(name);
            let error = take_backup_with(&path, 4, &publish).expect_err(name);
            assert!(matches!(&error, OpenError::Backup(text) if text.contains("磁盘已满")), "{name}: {error}");
            assert!(error.to_string().starts_with("升级前备份失败"), "{error}");
            assert_eq!(names_in(&dir), ["history.db", "history.db-shm", "history.db-wal"], "{name}");
            fs::remove_dir_all(&dir).unwrap();
        }
    }

    #[test]
    fn a_file_under_the_backup_name_that_is_no_backup_stops_the_start() {
        let (dir, path) = version_4_database("backup-bogus");
        let target = backup_path(&path, 4);
        for content in [&b""[..], b"half a file", b"SQLite format 3\0"] {
            fs::write(&target, content).unwrap();
            let error = take_backup(&path, 4).expect_err("must refuse");
            assert!(error.to_string().contains("不是有效的备份文件"), "{error}");
            assert_eq!(fs::read(&target).unwrap(), content, "left as it is");
        }
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn older_database_is_backed_up_once_before_migrating() {
        let dir = util::test_dir("backup");
        let path = dir.join("history.db");
        {
            let conn = Connection::open(&path).unwrap();
            run_migrations(&conn, &MIGRATIONS[..4]).unwrap();
            conn.execute(
                "INSERT INTO sessions (id, title, workspace_path, supervisor_agent_id, created_at, updated_at) VALUES ('s1', '旧', '/w', 'claude', 1, 1)",
                [],
            )
            .unwrap();
        }
        let opened = open_database(&dir).unwrap();
        assert_eq!(opened.previous_version, Some(4));
        assert_eq!(opened.applied, (5..=LATEST_SCHEMA_VERSION).collect::<Vec<_>>());
        let backup = backup_path(&path, 4);
        assert_eq!(opened.backup.as_deref(), Some(backup.as_path()));
        drop(opened);
        let copy = Connection::open_with_flags(&backup, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
        assert_eq!(user_version(&copy).unwrap(), 4);
        let title: String = copy.query_row("SELECT title FROM sessions", [], |r| r.get(0)).unwrap();
        assert_eq!(title, "旧");
        drop(copy);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(fs::metadata(&backup).unwrap().permissions().mode() & 0o777, 0o600);
            assert_eq!(fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        }
        let again = open_database(&dir).unwrap();
        assert_eq!(again.previous_version, Some(LATEST_SCHEMA_VERSION));
        assert!(again.backup.is_none() && again.applied.is_empty());
        let names: Vec<String> = fs::read_dir(&dir).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
        assert_eq!(names.iter().filter(|n| n.ends_with(".bak")).count(), 1, "{names:?}");
        drop(again);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_version_6_database_is_backed_up_and_upgraded_keeping_its_data() {
        let dir = util::test_dir("backup6");
        let path = dir.join("history.db");
        {
            let conn = Connection::open(&path).unwrap();
            run_migrations(&conn, &MIGRATIONS[..6]).unwrap();
            conn.execute(
                "INSERT INTO sessions (id, title, workspace_path, supervisor_agent_id, created_at, updated_at) VALUES ('s6', '六', '/w', 'claude', 1, 1)",
                [],
            )
            .unwrap();
        }
        let opened = open_database(&dir).unwrap();
        assert_eq!(opened.previous_version, Some(6));
        assert_eq!(opened.applied, (7..=LATEST_SCHEMA_VERSION).collect::<Vec<_>>());
        let backup = backup_path(&path, 6);
        assert_eq!(opened.backup.as_deref(), Some(backup.as_path()));
        let title: String = opened.conn.query_row("SELECT title FROM sessions WHERE id = 's6'", [], |r| r.get(0)).unwrap();
        assert_eq!(title, "六");
        drop(opened);
        let copy = Connection::open_with_flags(&backup, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
        assert_eq!(user_version(&copy).unwrap(), 6);
        assert!(!schema(&copy).iter().any(|(_, name, _)| name.starts_with("world_")), "the backup is the version 6 file");
        drop(copy);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn v7_is_reentrant() {
        let conn = migrated_to(7);
        let (started, updated): (i64, i64) =
            conn.query_row("SELECT economy_started_at, updated_at FROM world_profile", [], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
        let before = full_schema(&conn);
        std::thread::sleep(std::time::Duration::from_millis(5));
        v7(&conn).unwrap();
        assert_eq!(full_schema(&conn), before);
        let rows: Vec<(i64, i64)> = conn
            .prepare("SELECT economy_started_at, updated_at FROM world_profile")
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        assert_eq!(rows, [(started, updated)], "one row, and the economy start is kept");
    }

    #[test]
    fn v7_failure_leaves_version_6() {
        fn world_then_broken(conn: &Connection) -> rusqlite::Result<()> {
            v7(conn)?;
            conn.execute_batch("THIS IS NOT SQL;")
        }
        let conn = migrated_to(6);
        let before = full_schema(&conn);
        let steps = [Migration { version: 7, name: "world_profiles_and_ledger", up: world_then_broken }];
        let error = run_migrations(&conn, &steps).unwrap_err();
        assert!(matches!(error, MigrationError::Sql { version: 7, .. }));
        assert_eq!(user_version(&conn).unwrap(), 6);
        assert_eq!(full_schema(&conn), before, "no world table, index or trigger is left");
        let recorded: i64 = conn.query_row("SELECT count(*) FROM schema_migrations WHERE version = 7", [], |r| r.get(0)).unwrap();
        assert_eq!(recorded, 0);
        assert_eq!(
            run_migrations(&conn, MIGRATIONS).unwrap(),
            (7..=LATEST_SCHEMA_VERSION).collect::<Vec<_>>(),
            "the real step still applies afterwards"
        );
    }

    static ONCE_ONLY_RUNS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

    #[test]
    fn concurrent_upgrade_runs_step_once() {
        // A step that fails when run a second time, so a duplicate run cannot go unnoticed.
        fn once_only(conn: &Connection) -> rusqlite::Result<()> {
            ONCE_ONLY_RUNS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            conn.execute_batch("CREATE TABLE once_only (x);")
        }
        let dir = util::test_dir("concurrent");
        let path = dir.join("history.db");
        let open = || {
            let conn = Connection::open(&path).unwrap();
            configure(&conn).unwrap();
            conn
        };
        let (a, b) = (open(), open());
        run_migrations(&a, &MIGRATIONS[..6]).unwrap();
        let steps = [Migration { version: 7, name: "once_only", up: once_only }];
        // A has read version 6; before it starts the step, B (the other process) upgrades the file.
        let mut b_applied = Vec::new();
        let a_applied = migrate(&a, &steps, &mut |_| b_applied = run_migrations(&b, &steps).unwrap()).unwrap();
        assert_eq!(b_applied, [7]);
        assert!(a_applied.is_empty(), "A finds the step done and skips it");
        assert_eq!(ONCE_ONLY_RUNS.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert_eq!(user_version(&a).unwrap(), 7);
        let recorded: i64 = a.query_row("SELECT count(*) FROM schema_migrations WHERE version = 7", [], |r| r.get(0)).unwrap();
        assert_eq!(recorded, 1);
        // The same with the real version 7 step: its row in schema_migrations is written once.
        drop((a, b));
        fs::remove_dir_all(&dir).unwrap();
        let dir = util::test_dir("concurrent7");
        let path = dir.join("history.db");
        let open = || {
            let conn = Connection::open(&path).unwrap();
            configure(&conn).unwrap();
            conn
        };
        let (a, b) = (open(), open());
        run_migrations(&a, &MIGRATIONS[..6]).unwrap();
        let mut stamp = 0;
        let a_applied = migrate(&a, MIGRATIONS, &mut |version| {
            if version != 7 {
                return;
            }
            assert_eq!(run_migrations(&b, MIGRATIONS).unwrap(), (7..=LATEST_SCHEMA_VERSION).collect::<Vec<_>>());
            stamp = b.query_row("SELECT applied_at FROM schema_migrations WHERE version = 7", [], |r| r.get(0)).unwrap();
            std::thread::sleep(std::time::Duration::from_millis(5));
        })
        .unwrap();
        assert!(a_applied.is_empty());
        let after: i64 = a.query_row("SELECT applied_at FROM schema_migrations WHERE version = 7", [], |r| r.get(0)).unwrap();
        assert_eq!(after, stamp, "the step's record is not rewritten");
        drop((a, b));
        fs::remove_dir_all(&dir).unwrap();
    }

    fn salary_with(conn: &Connection, verb: &str, key: &str, agent: &str, gross: i64) -> rusqlite::Result<usize> {
        let treasury = gross * 10 / 100;
        conn.execute(
            &format!(
                "{verb} INTO world_ledger (entry_key, kind, agent_id, gross, member_delta, treasury_delta, run_id, task_id, base_tier, rework_count, final_tier, created_at, treasury_pct)
                 VALUES (?, 'salary', ?, ?, ?, ?, 'run_1', 't1', 1, 0, 1, 1, 10)"
            ),
            params![key, agent, gross, gross - treasury, treasury],
        )
    }

    fn salary(conn: &Connection, key: &str, agent: &str, gross: i64) -> rusqlite::Result<usize> {
        salary_with(conn, "INSERT", key, agent, gross)
    }

    /// A purchase paid by `agent`, or by the treasury when `agent` is `None`.
    fn purchase(conn: &Connection, verb: &str, key: &str, agent: Option<&str>, gross: i64) -> rusqlite::Result<usize> {
        let (member, treasury) = if agent.is_some() { (-gross, 0) } else { (0, -gross) };
        conn.execute(
            &format!(
                "{verb} INTO world_ledger (entry_key, kind, agent_id, gross, member_delta, treasury_delta, item_id, request_json, created_at)
                 VALUES (?, 'purchase', ?, ?, ?, ?, 'apparel.top.hoodie-blue', '{{}}', 1)"
            ),
            params![key, agent, gross, member, treasury],
        )
    }

    fn balances(conn: &Connection) -> Vec<(String, i64)> {
        conn.prepare("SELECT account, balance FROM world_balances ORDER BY account")
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .map(Result::unwrap)
            .collect()
    }

    fn rejected_with(result: rusqlite::Result<usize>, text: &str) {
        let error = result.expect_err("the statement must be rejected").to_string();
        assert!(error.contains(text), "{error}");
    }

    #[test]
    fn ledger_trigger_opens_and_adds_to_accounts() {
        let conn = migrated_to(LATEST_SCHEMA_VERSION);
        salary(&conn, "salary:run_1:t1", "codex", 300).unwrap();
        assert_eq!(balances(&conn), [("member:codex".to_string(), 270), ("treasury".to_string(), 30)]);
        salary(&conn, "salary:run_1:t2", "codex", 100).unwrap();
        salary(&conn, "salary:run_1:t3", "claude", 200).unwrap();
        // The first debit of an account that exists, and of the treasury.
        purchase(&conn, "INSERT", "purchase:req-treasury", None, 50).unwrap();
        purchase(&conn, "INSERT", "purchase:req-codex", Some("codex"), 60).unwrap();
        assert_eq!(balances(&conn), [("member:claude".to_string(), 180), ("member:codex".to_string(), 300), ("treasury".to_string(), 10)]);
        // The same entry again changes nothing, however it is inserted.
        for verb in ["INSERT", "INSERT OR IGNORE", "INSERT OR REPLACE"] {
            assert_eq!(salary_with(&conn, verb, "salary:run_1:t1", "codex", 300).unwrap(), 0, "{verb}");
            assert_eq!(purchase(&conn, verb, "purchase:req-codex", Some("codex"), 60).unwrap(), 0, "{verb}");
        }
        assert_eq!(balances(&conn), [("member:claude".to_string(), 180), ("member:codex".to_string(), 300), ("treasury".to_string(), 10)]);
    }

    /// Inference checked for the design's trigger: `INSERT … SELECT … WHERE … ON CONFLICT` parses
    /// and works inside a trigger on the bundled SQLite, but SQLite tests the CHECK on the candidate
    /// row before it looks for the conflict, so that form refuses every debit of an existing account.
    #[test]
    fn upsert_in_a_trigger_parses_but_checks_the_candidate_row() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE l (agent TEXT, delta INTEGER);
             CREATE TABLE b (account TEXT PRIMARY KEY, balance INTEGER NOT NULL CHECK (balance >= 0));
             CREATE TRIGGER p AFTER INSERT ON l BEGIN
               INSERT INTO b(account, balance) SELECT NEW.agent, NEW.delta WHERE NEW.agent IS NOT NULL
                 ON CONFLICT(account) DO UPDATE SET balance = balance + excluded.balance;
             END;",
        )
        .unwrap();
        conn.execute("INSERT INTO l VALUES ('a', 100)", []).unwrap();
        conn.execute("INSERT INTO l VALUES ('a', 20)", []).unwrap();
        let balance: i64 = conn.query_row("SELECT balance FROM b", [], |r| r.get(0)).unwrap();
        assert_eq!(balance, 120);
        rejected_with(conn.execute("INSERT INTO l VALUES ('a', -10)", []), "CHECK constraint failed: balance >= 0");
    }

    fn ledger_rows(conn: &Connection) -> Vec<String> {
        conn.prepare("SELECT json_array(id, entry_key, kind, agent_id, gross, member_delta, treasury_delta, task_title) FROM world_ledger ORDER BY id")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .map(Result::unwrap)
            .collect()
    }

    #[test]
    fn ledger_is_append_only() {
        let conn = migrated_to(LATEST_SCHEMA_VERSION);
        salary(&conn, "salary:run_1:t1", "codex", 100).unwrap();
        purchase(&conn, "INSERT", "purchase:req-1", Some("codex"), 50).unwrap();
        let rows = ledger_rows(&conn);
        let money = balances(&conn);
        rejected_with(
            conn.execute("UPDATE world_ledger SET gross = 1000, member_delta = 900, treasury_delta = 100", []),
            "world_ledger is append-only",
        );
        rejected_with(conn.execute("UPDATE world_ledger SET task_title = 'x' WHERE id = 1", []), "world_ledger is append-only");
        rejected_with(conn.execute("UPDATE OR REPLACE world_ledger SET task_title = 'x'", []), "world_ledger is append-only");
        rejected_with(conn.execute("DELETE FROM world_ledger", []), "world_ledger is append-only");
        rejected_with(conn.execute("DELETE FROM world_ledger WHERE kind = 'purchase'", []), "world_ledger is append-only");
        // REPLACE would delete the old row without the DELETE trigger; it is skipped instead.
        assert_eq!(conn.execute("INSERT OR REPLACE INTO world_ledger SELECT * FROM world_ledger", []).unwrap(), 0);
        assert_eq!(conn.execute("REPLACE INTO world_ledger SELECT * FROM world_ledger", []).unwrap(), 0);
        assert_eq!(
            conn.execute(
                "INSERT OR REPLACE INTO world_ledger (id, entry_key, kind, agent_id, gross, member_delta, treasury_delta, item_id, request_json, created_at)
                 VALUES (2, 'purchase:other', 'purchase', NULL, 1, 0, -1, 'i', '{}', 1)",
                [],
            )
            .unwrap(),
            0,
            "same id, new key"
        );
        assert_eq!(
            conn.execute(
                "INSERT INTO world_ledger (entry_key, kind, agent_id, gross, member_delta, treasury_delta, item_id, request_json, created_at)
                 VALUES ('purchase:req-1', 'purchase', 'codex', 1, -1, 0, 'i', '{}', 1)
                 ON CONFLICT(entry_key) DO UPDATE SET gross = 1",
                [],
            )
            .unwrap(),
            0,
            "an upsert is skipped before it can update"
        );
        assert_eq!(ledger_rows(&conn), rows);
        assert_eq!(balances(&conn), money);
        assert_eq!(money, [("member:codex".to_string(), 40), ("treasury".to_string(), 10)]);
    }

    #[test]
    fn balances_never_go_negative() {
        let conn = migrated_to(LATEST_SCHEMA_VERSION);
        salary(&conn, "salary:run_1:t1", "codex", 100).unwrap();
        // The conflict clause of the outer INSERT cannot turn the refusal into a skipped row.
        for verb in ["INSERT", "INSERT OR IGNORE", "INSERT OR REPLACE", "INSERT OR FAIL", "INSERT OR ROLLBACK"] {
            rejected_with(purchase(&conn, verb, "purchase:too-much", Some("codex"), 91), "world balance cannot go negative");
            rejected_with(purchase(&conn, verb, "purchase:treasury", None, 11), "world balance cannot go negative");
            rejected_with(purchase(&conn, verb, "purchase:stranger", Some("nobody"), 10), "world balance cannot go negative");
        }
        assert_eq!(ledger_rows(&conn).len(), 1, "a refused purchase leaves no ledger row");
        assert_eq!(balances(&conn), [("member:codex".to_string(), 90), ("treasury".to_string(), 10)]);
        purchase(&conn, "INSERT", "purchase:exact", Some("codex"), 90).unwrap();
        purchase(&conn, "INSERT", "purchase:treasury-exact", None, 10).unwrap();
        assert_eq!(balances(&conn), [("member:codex".to_string(), 0), ("treasury".to_string(), 0)]);
        rejected_with(purchase(&conn, "INSERT", "purchase:one-more", Some("codex"), 1), "world balance cannot go negative");
        // Inside a transaction the refusal fails only that statement; the caller rolls back.
        conn.execute_batch("BEGIN").unwrap();
        salary(&conn, "salary:run_2:t1", "claude", 100).unwrap();
        rejected_with(purchase(&conn, "INSERT", "purchase:claude", Some("claude"), 91), "world balance cannot go negative");
        conn.execute_batch("ROLLBACK").unwrap();
        assert_eq!(balances(&conn), [("member:codex".to_string(), 0), ("treasury".to_string(), 0)]);
        // Written directly, the balances table refuses a negative value too.
        rejected_with(
            conn.execute("UPDATE world_balances SET balance = -1 WHERE account = 'treasury'", []),
            "CHECK constraint failed: balance >= 0",
        );
        rejected_with(conn.execute("INSERT INTO world_balances VALUES ('member:x', -5)", []), "CHECK constraint failed: balance >= 0");
    }

    #[test]
    fn ledger_check_constraints() {
        let conn = migrated_to(LATEST_SCHEMA_VERSION);
        let insert = |sql: &str| {
            conn.execute(&format!("INSERT INTO world_ledger (entry_key, kind, agent_id, gross, member_delta, treasury_delta, run_id, task_id, base_tier, rework_count, final_tier, item_id, request_json, created_at, treasury_pct) VALUES {sql}"), [])
        };
        // A salary whose parts do not add up to the gross.
        rejected_with(insert("('a', 'salary', 'codex', 100, 90, 9, 'r', 't', 1, 0, 1, NULL, NULL, 1, 10)"), "CHECK constraint failed");
        // A salary that takes money away.
        rejected_with(insert("('b', 'salary', 'codex', 100, 110, -10, 'r', 't', 1, 0, 1, NULL, NULL, 1, 10)"), "CHECK constraint failed");
        // A salary without its basis or payee.
        rejected_with(insert("('c', 'salary', 'codex', 100, 90, 10, 'r', 't', NULL, 0, 1, NULL, NULL, 1, 10)"), "CHECK constraint failed");
        rejected_with(insert("('d', 'salary', NULL, 100, 90, 10, 'r', 't', 1, 0, 1, NULL, NULL, 1, 10)"), "CHECK constraint failed");
        // Tiers outside 1..3.
        rejected_with(insert("('e', 'salary', 'codex', 400, 360, 40, 'r', 't', 4, 0, 4, NULL, NULL, 1, 10)"), "CHECK constraint failed");
        // A purchase that charges both sides.
        rejected_with(
            insert("('f', 'purchase', 'codex', 100, -100, -100, NULL, NULL, NULL, NULL, NULL, 'i', '{}', 1, NULL)"),
            "CHECK constraint failed",
        );
        // A treasury purchase charged to a member, and one without its item.
        rejected_with(
            insert("('g', 'purchase', NULL, 100, -100, 0, NULL, NULL, NULL, NULL, NULL, 'i', '{}', 1, NULL)"),
            "CHECK constraint failed",
        );
        rejected_with(
            insert("('h', 'purchase', NULL, 100, 0, -100, NULL, NULL, NULL, NULL, NULL, NULL, '{}', 1, NULL)"),
            "CHECK constraint failed",
        );
        // Nothing for nothing, and unknown kinds (there is no 'grant').
        rejected_with(insert("('i', 'salary', 'codex', 0, 0, 0, 'r', 't', 1, 0, 1, NULL, NULL, 1, 10)"), "CHECK constraint failed");
        rejected_with(
            insert("('j', 'grant', NULL, 1000, 0, 1000, NULL, NULL, NULL, NULL, NULL, NULL, NULL, 1, NULL)"),
            "CHECK constraint failed",
        );
        let entries: i64 = conn.query_row("SELECT count(*) FROM world_ledger", [], |r| r.get(0)).unwrap();
        assert_eq!(entries, 0);
        assert!(balances(&conn).is_empty());
    }

    #[test]
    fn equipment_slots_and_owners_are_checked() {
        let conn = migrated_to(LATEST_SCHEMA_VERSION);
        salary(&conn, "salary:run_1:t1", "codex", 300).unwrap();
        purchase(&conn, "INSERT", "purchase:hoodie", Some("codex"), 200).unwrap();
        conn.execute("INSERT INTO world_owned_items (id, item_id, owner, ledger_id, acquired_at) VALUES ('own_0000000000000001', 'apparel.top.hoodie-blue', 'member:codex', 2, 1)", [])
            .unwrap();
        rejected_with(
            conn.execute("INSERT INTO world_owned_items (id, item_id, owner, ledger_id, acquired_at) VALUES ('own_0000000000000002', 'x', 'treasury', 99, 1)", []),
            "FOREIGN KEY constraint failed",
        );
        for slot in ["top", "bottom", "head", "face", "desk"] {
            conn.execute(
                "INSERT OR REPLACE INTO member_equipment (agent_id, slot, owned_id, equipped_at) VALUES ('codex', ?, 'own_0000000000000001', 1)",
                [slot],
            )
            .unwrap();
        }
        for slot in ["accessory", "character", ""] {
            rejected_with(
                conn.execute(
                    "INSERT INTO member_equipment (agent_id, slot, owned_id, equipped_at) VALUES ('codex', ?, 'own_0000000000000001', 1)",
                    [slot],
                ),
                "CHECK constraint failed",
            );
        }
        rejected_with(
            conn.execute(
                "INSERT INTO member_equipment (agent_id, slot, owned_id, equipped_at) VALUES ('codex', 'head', 'own_missing', 1)",
                [],
            ),
            "FOREIGN KEY constraint failed",
        );
    }

    #[test]
    fn noise_matches_the_shared_rule() {
        assert!(is_timeline_noise("任务未通过质检"));
        assert!(is_timeline_noise("已触发第 2 次返工"));
        assert!(is_timeline_noise("触发第12次返工"));
        assert!(!is_timeline_noise("触发第次返工"));
        assert!(!is_timeline_noise("普通消息"));
    }

    const TEST_LEGACY_KEY: &str = "sk-test-0123456789abcdefPLAINTEXTMARKER";

    fn legacy_database_with_key(name: &str, version: usize) -> (util::TestDir, PathBuf) {
        let dir = util::test_dir(name);
        let path = dir.join("history.db");
        {
            let conn = Connection::open(&path).unwrap();
            configure(&conn).unwrap();
            run_migrations(&conn, &MIGRATIONS[..version]).unwrap();
            conn.execute(
                "INSERT INTO sessions (id, title, workspace_path, supervisor_agent_id, created_at, updated_at) VALUES ('s1', '旧', '/w', 'claude', 1, 1)",
                [],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO providers (id, name, type, base_url, api_key, models_json, is_verified, updated_at) VALUES ('prov_legacy', 'legacy', 'openai-compatible', 'https://api.example.invalid/v1', ?, '[]', 1, 1)",
                [TEST_LEGACY_KEY],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO providers (id, name, type, base_url, api_key, models_json, is_verified, updated_at) VALUES ('prov_empty', 'empty', 'openai-compatible', 'https://api.example.invalid/v1', '', '[]', 1, 1)",
                [],
            )
            .unwrap();
        }
        (dir, path)
    }

    fn bytes_contain(path: &Path, needle: &[u8]) -> bool {
        fs::read(path).map(|bytes| bytes.windows(needle.len()).any(|w| w == needle)).unwrap_or(false)
    }

    fn collect_files_recursive(dir: &Path, out: &mut Vec<PathBuf>) {
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                collect_files_recursive(&path, out);
            } else {
                out.push(path);
            }
        }
    }

    fn assert_sealed_state(dir: &Path, db_path: &Path, backup: &Path, expected_backup_version: i64) {
        let key_file = dir.join("secret.key");
        let master_key = fs::read(&key_file).unwrap();
        let mut all_files = Vec::new();
        collect_files_recursive(dir, &mut all_files);
        for file in &all_files {
            if file == &key_file {
                continue;
            }
            assert!(!bytes_contain(file, TEST_LEGACY_KEY.as_bytes()), "plaintext key found in {}", file.display());
        }
        assert!(bytes_contain(backup, crate::secret::PREFIX_V1.as_bytes()), "sealed prefix missing in {}", backup.display());
        assert!(!bytes_contain(backup, &master_key), "master key bytes found in {}", backup.display());

        let secrets = crate::secret::SecretBox::new(key_file);
        for (label, target) in [("main", db_path), ("backup", backup)] {
            let conn = Connection::open_with_flags(target, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
            let raw_legacy: String = conn.query_row("SELECT api_key FROM providers WHERE id = 'prov_legacy'", [], |r| r.get(0)).unwrap();
            let raw_empty: String = conn.query_row("SELECT api_key FROM providers WHERE id = 'prov_empty'", [], |r| r.get(0)).unwrap();
            assert!(crate::secret::is_sealed(&raw_legacy), "{label} prov_legacy should be sealed");
            assert_eq!(secrets.open_or_empty("prov_legacy", &raw_legacy), TEST_LEGACY_KEY, "{label} prov_legacy");
            assert_eq!(raw_empty, "", "{label} prov_empty");
            if label == "backup" {
                assert_eq!(user_version(&conn).unwrap(), expected_backup_version);
                let title: String = conn.query_row("SELECT title FROM sessions WHERE id = 's1'", [], |r| r.get(0)).unwrap();
                assert_eq!(title, "旧");
            }
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(backup).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600, "backup permissions should be 0600, got {:o}", mode);
        }
    }

    // TS: secret-storage.test.ts — legacy plaintext rows are encrypted on start, idempotently, and leave no plaintext in the file or a later backup
    #[test]
    fn upgrade_from_v4_and_v5_leaves_no_plaintext_key_in_any_file() {
        for version in [4usize, 5usize] {
            let (dir, path) = legacy_database_with_key(&format!("seal-upgrade-v{version}"), version);
            let backup = backup_path(&path, version as i64);
            let secrets = crate::secret::SecretBox::new(dir.join("secret.key"));

            // Start sequence matching main.rs: open_database -> seal_legacy_keys -> close -> seal_backups.
            let opened = open_database(&dir).unwrap();
            assert_eq!(opened.previous_version, Some(version as i64));
            assert_eq!(opened.backup.as_deref(), Some(backup.as_path()));
            assert_eq!(crate::repo::seal_legacy_keys(&opened.conn, &secrets).unwrap(), 1);
            drop(opened);
            assert_eq!(crate::repo::seal_backups(&dir, &secrets), 1, "v{version}");

            assert_sealed_state(&dir, &path, &backup, version as i64);

            // Idempotent: a second start does not rewrite the backup.
            let backup_bytes = fs::read(&backup).unwrap();
            let opened2 = open_database(&dir).unwrap();
            assert_eq!(crate::repo::seal_legacy_keys(&opened2.conn, &secrets).unwrap(), 0);
            drop(opened2);
            assert_eq!(crate::repo::seal_backups(&dir, &secrets), 0, "v{version} second start");
            assert_eq!(fs::read(&backup).unwrap(), backup_bytes, "v{version} backup bytes changed on second start");
            fs::remove_dir_all(&dir).unwrap();
        }
    }

    // PF1: 以前 Rust 升级留下的明文备份
    #[test]
    fn an_existing_plaintext_backup_is_sealed_on_the_next_start() {
        let (dir, path) = legacy_database_with_key("seal-existing-bak", 4);
        let backup = backup_path(&path, 4);
        let secrets = crate::secret::SecretBox::new(dir.join("secret.key"));

        // Simulate older Rust start: open_database + seal_legacy_keys, without seal_backups.
        let opened = open_database(&dir).unwrap();
        assert_eq!(crate::repo::seal_legacy_keys(&opened.conn, &secrets).unwrap(), 1);
        drop(opened);
        assert!(bytes_contain(&backup, TEST_LEGACY_KEY.as_bytes()), "older behavior leaves plaintext in backup");

        // Empirical check: read-only open of VACUUM INTO backup creates no side files and is not WAL.
        let before_names = names_in(&dir);
        {
            let ro = Connection::open_with_flags(&backup, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX).unwrap();
            let mode: String = ro.query_row("PRAGMA journal_mode", [], |r| r.get(0)).unwrap();
            assert_eq!(mode.to_ascii_lowercase(), "delete", "VACUUM INTO backup should use delete journal mode, got {mode}");
        }
        assert_eq!(names_in(&dir), before_names, "read-only open of backup must not create side files");

        // Empirical check: truncate_wal on a MEMORY journal-mode temp copy returns true without error.
        {
            let probe = dir.join("probe-memory.db");
            let probe_conn = Connection::open(&probe).unwrap();
            probe_conn.execute_batch("PRAGMA journal_mode = MEMORY; CREATE TABLE t (x);").unwrap();
            assert!(crate::repo::truncate_wal(&probe_conn), "truncate_wal on MEMORY journal mode should be a harmless no-op");
            drop(probe_conn);
            fs::remove_file(&probe).unwrap();
        }

        // Next start seals the existing backup.
        let opened2 = open_database(&dir).unwrap();
        assert_eq!(crate::repo::seal_legacy_keys(&opened2.conn, &secrets).unwrap(), 0);
        drop(opened2);
        assert_eq!(crate::repo::seal_backups(&dir, &secrets), 1);

        assert_sealed_state(&dir, &path, &backup, 4);
        fs::remove_dir_all(&dir).unwrap();
    }

    // PF1: 封存失败不丢数据
    #[test]
    fn a_seal_failure_leaves_database_and_backup_untouched() {
        let (dir, path) = legacy_database_with_key("seal-failure", 4);
        let backup = backup_path(&path, 4);
        let key_path = dir.join("secret.key");
        // Make secret.key unusable by placing a directory at its path.
        fs::create_dir(&key_path).unwrap();

        let opened = open_database(&dir).unwrap();
        assert!(backup.exists());
        let backup_before = fs::read(&backup).unwrap();
        let bad_secrets = crate::secret::SecretBox::new(key_path.clone());
        assert!(crate::repo::seal_legacy_keys(&opened.conn, &bad_secrets).is_err());
        let stored_main: String =
            opened.conn.query_row("SELECT api_key FROM providers WHERE id = 'prov_legacy'", [], |r| r.get(0)).unwrap();
        assert_eq!(stored_main, TEST_LEGACY_KEY);
        drop(opened);

        // Even if seal_backups is called with an unusable key, it leaves backup untouched and no temp/journal files.
        assert_eq!(crate::repo::seal_backups(&dir, &bad_secrets), 0);
        assert_eq!(fs::read(&backup).unwrap(), backup_before);
        for name in names_in(&dir) {
            assert!(!name.ends_with(".tmp") && !name.ends_with("-journal"), "unexpected leftover file: {name}");
        }

        // Restore normal key path and run the start sequence again.
        fs::remove_dir(&key_path).unwrap();
        let good_secrets = crate::secret::SecretBox::new(key_path);
        let opened2 = open_database(&dir).unwrap();
        assert_eq!(crate::repo::seal_legacy_keys(&opened2.conn, &good_secrets).unwrap(), 1);
        drop(opened2);
        assert_eq!(crate::repo::seal_backups(&dir, &good_secrets), 1);

        assert_sealed_state(&dir, &path, &backup, 4);
        fs::remove_dir_all(&dir).unwrap();
    }

    // PF1: TS 的回退备份不动
    #[test]
    fn the_typescript_pre_1_7_0_backup_is_never_touched() {
        let (dir, path) = legacy_database_with_key("seal-pre-170", 4);
        let pre_backup = dir.join("history.db.pre-1.7.0.bak");
        {
            let source = Connection::open_with_flags(&path, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
            source.execute("VACUUM INTO ?", [pre_backup.to_string_lossy().as_ref()]).unwrap();
        }
        assert!(bytes_contain(&pre_backup, TEST_LEGACY_KEY.as_bytes()));
        let pre_bytes = fs::read(&pre_backup).unwrap();

        let secrets = crate::secret::SecretBox::new(dir.join("secret.key"));
        let opened = open_database(&dir).unwrap();
        assert_eq!(crate::repo::seal_legacy_keys(&opened.conn, &secrets).unwrap(), 1);
        drop(opened);
        assert_eq!(crate::repo::seal_backups(&dir, &secrets), 1);

        assert_eq!(fs::read(&pre_backup).unwrap(), pre_bytes, "history.db.pre-1.7.0.bak must never be modified");
        fs::remove_dir_all(&dir).unwrap();
    }

    // TS: secret-storage.test.ts — data directory, database, WAL, backup, key and log files are owner-only on POSIX
    #[cfg(unix)]
    #[test]
    fn database_wal_and_shm_files_are_owner_only_on_posix() {
        use std::os::unix::fs::PermissionsExt;
        let dir = crate::util::test_dir("db-wal-mode");
        let opened = open_database(&dir).unwrap();
        // Perform a write so SQLite materializes -wal and -shm files, then reopen to verify tightening.
        opened.conn.execute("INSERT OR REPLACE INTO app_settings (key, value_json, updated_at) VALUES ('k', '1', 1)", []).unwrap();
        let db_path = dir.join("history.db");
        let wal_path = sibling(&db_path, "-wal");
        let shm_path = sibling(&db_path, "-shm");
        assert!(wal_path.exists(), "-wal file must exist while connection is open");
        assert!(shm_path.exists(), "-shm file must exist while connection is open");
        for path in [&db_path, &wal_path, &shm_path] {
            let mode = std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600, "expected 0600 for {}", path.display());
        }
        drop(opened);
    }
}
