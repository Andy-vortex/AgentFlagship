//! `history.db`: opened with the pragmas of process.md, migrated to the same schema as the
//! TypeScript kernel (`SCHEMA_MIGRATIONS` in packages/kernel/src/db/database.ts), and used only
//! from one dedicated thread so a slow query never blocks the async server.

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

/// Highest schema version this kernel knows (`LATEST_SCHEMA_VERSION` in the TypeScript kernel).
pub const LATEST_SCHEMA_VERSION: i64 = 6;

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

pub const MIGRATIONS: &[Migration] = &[
    Migration { version: 1, name: "baseline_v1_core_and_fts", up: v1 },
    Migration { version: 2, name: "v2_repo_code_index", up: v2 },
    Migration { version: 3, name: "v3_blueprints_and_context_packs", up: v3 },
    Migration { version: 4, name: "v4_token_efficiency_telemetry", up: v4 },
    Migration { version: 5, name: "delivery_ledger_and_stage_claims", up: v5 },
    Migration { version: 6, name: "consent_gates", up: v6 },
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
    let wrap = |version| move |error| MigrationError::Sql { version, error };
    conn.execute_batch(SCHEMA_MIGRATIONS_TABLE).map_err(wrap(0))?;
    let current = user_version(conn).map_err(wrap(0))?;
    let mut applied = Vec::new();
    for step in steps.iter().filter(|s| s.version > current) {
        conn.execute_batch("BEGIN IMMEDIATE;").map_err(wrap(step.version))?;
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
    Newer { found: i64 },
    Backup(String),
    Migration(MigrationError),
    Io(String),
    Sql(rusqlite::Error),
}

impl std::fmt::Display for OpenError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            OpenError::Newer { found } => write!(
                f,
                "数据库版本 {found} 高于本内核支持的版本 {LATEST_SCHEMA_VERSION}，请使用更新的内核；数据库未被改动"
            ),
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

/// Reads `user_version` without changing the file. `None` when the file is missing or empty.
fn existing_version(db_path: &Path) -> Result<Option<i64>, OpenError> {
    match fs::metadata(db_path) {
        Ok(meta) if meta.len() > 0 => {}
        _ => return Ok(None),
    }
    let conn = Connection::open_with_flags(db_path, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX)?;
    conn.busy_timeout(std::time::Duration::from_secs(5))?;
    let version = user_version(&conn)?;
    Ok(Some(version))
}

/// One complete, checked copy (`VACUUM INTO`, which includes what is still in the WAL), published
/// with a hard link so an existing backup is never replaced.
fn take_backup(db_path: &Path, version: i64) -> Result<Option<PathBuf>, OpenError> {
    let target = backup_path(db_path, version);
    if let Ok(meta) = fs::symlink_metadata(&target) {
        if !meta.is_file() || meta.len() == 0 {
            return Err(OpenError::Backup(format!("{} 不是有效的备份文件", target.display())));
        }
        return Ok(None);
    }
    let mut temp_name = target.file_name().unwrap_or_default().to_os_string();
    temp_name.push(format!(".{}.tmp", util::uuid_prefix(8)));
    let temp = target.with_file_name(temp_name);
    let result = (|| -> Result<(), OpenError> {
        let source = Connection::open_with_flags(db_path, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX)?;
        source.busy_timeout(std::time::Duration::from_secs(5))?;
        source.execute("VACUUM INTO ?", [temp.to_string_lossy().as_ref()])?;
        drop(source);
        fsutil::make_file_private(&temp, &mut |m| logging::warn("DB", &m, json!({})));
        let copy = Connection::open_with_flags(&temp, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        let check: String = copy.query_row("PRAGMA quick_check", [], |row| row.get(0))?;
        drop(copy);
        if check != "ok" {
            return Err(OpenError::Backup("备份校验未通过".into()));
        }
        fs::hard_link(&temp, &target).map_err(|e| OpenError::Backup(e.to_string()))
    })();
    let _ = fs::remove_file(&temp);
    result.map(|_| Some(target)).map_err(|error| match error {
        OpenError::Sql(e) => OpenError::Backup(e.to_string()),
        other => other,
    })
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
    conn.create_scalar_function(
        "af_timeline_noise",
        1,
        FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_DETERMINISTIC,
        |ctx| {
            let text: Option<String> = ctx.get(0).ok();
            Ok(i64::from(is_timeline_noise(text.as_deref().unwrap_or(""))))
        },
    )
}

pub struct Opened {
    pub conn: Connection,
    pub path: PathBuf,
    pub previous_version: Option<i64>,
    pub applied: Vec<i64>,
    pub backup: Option<PathBuf>,
}

/// Opens `<data>/history.db` the way the kernel does on start-up. The data folder must exist.
pub fn open_database(data_dir: &Path) -> Result<Opened, OpenError> {
    let path = data_dir.join("history.db");
    let previous_version = existing_version(&path)?;
    if let Some(found) = previous_version {
        if found > LATEST_SCHEMA_VERSION {
            return Err(OpenError::Newer { found });
        }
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
    let applied = run_migrations(&conn, MIGRATIONS).map_err(OpenError::Migration)?;
    // Housekeeping as in the TypeScript kernel; failures never block start-up.
    if let Err(error) = conn.execute_batch(
        "UPDATE thread_nodes SET log_snapshot = substr(log_snapshot, -16000) WHERE length(log_snapshot) > 16000;
         PRAGMA optimize;",
    ) {
        logging::warn("DB", "启动维护语句失败", json!({ "error": error.to_string() }));
    }
    for suffix in ["", "-wal", "-shm"] {
        let mut name = path.file_name().unwrap_or_default().to_os_string();
        name.push(suffix);
        fsutil::make_file_private(&path.with_file_name(name), &mut |m| logging::warn("DB", &m, json!({})));
    }
    Ok(Opened { conn, path, previous_version, applied, backup })
}

type Job = Box<dyn FnOnce(&mut Connection) + Send>;

/// Handle to the connection thread. Every query runs there, one at a time.
pub struct Db {
    sender: Mutex<Option<mpsc::Sender<Job>>>,
    thread: Mutex<Option<JoinHandle<()>>>,
}

impl Db {
    pub fn start(mut conn: Connection) -> Db {
        let (sender, receiver) = mpsc::channel::<Job>();
        let thread = std::thread::Builder::new()
            .name("af-db".into())
            .spawn(move || {
                while let Ok(job) = receiver.recv() {
                    job(&mut conn);
                }
                if let Err((_, error)) = conn.close() {
                    logging::warn("DB", "关闭数据库失败", json!({ "error": error.to_string() }));
                }
            })
            .expect("cannot start the database thread");
        Db { sender: Mutex::new(Some(sender)), thread: Mutex::new(Some(thread)) }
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
            return Err(ApiError::unavailable());
        };
        sender
            .send(Box::new(move |conn| {
                let _ = reply.send(job(conn));
            }))
            .map_err(|_| ApiError::unavailable())?;
        answer.await.map_err(|_| ApiError::unavailable())?
    }

    /// Stops accepting jobs, lets queued ones finish and closes the connection.
    pub fn close(&self) {
        self.sender.lock().unwrap_or_else(|p| p.into_inner()).take();
        if let Some(thread) = self.thread.lock().unwrap_or_else(|p| p.into_inner()).take() {
            let _ = thread.join();
        }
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

    #[test]
    fn fresh_database_reaches_version_6_with_every_step_recorded() {
        let conn = migrated_to(0);
        let applied = run_migrations(&conn, MIGRATIONS).unwrap();
        assert_eq!(applied, [1, 2, 3, 4, 5, 6]);
        assert_eq!(user_version(&conn).unwrap(), 6);
        let rows: Vec<(i64, String)> = conn
            .prepare("SELECT version, name FROM schema_migrations ORDER BY version")
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        let expected: Vec<(i64, String)> = MIGRATIONS.iter().map(|m| (m.version, m.name.to_string())).collect();
        assert_eq!(rows, expected);
        for table in ["sessions", "messages_fts", "repo_symbols_fts", "external_source_consents", "workspace_command_approvals"] {
            assert!(schema(&conn).iter().any(|(_, name, _)| name == table), "{table}");
        }
        let columns: Vec<String> =
            conn.prepare("PRAGMA table_info(sessions)").unwrap().query_map([], |r| r.get(1)).unwrap().map(Result::unwrap).collect();
        assert!(columns.contains(&"rolling_summary".to_string()) && columns.contains(&"summarized_count".to_string()));
    }

    #[test]
    fn every_intermediate_version_migrates_to_the_same_schema_and_keeps_data() {
        let fresh = migrated_to(6);
        let reference = schema(&fresh);
        for start in 1..=5 {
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
            assert_eq!(applied, ((start + 1)..=6).collect::<Vec<_>>(), "from {start}");
            assert_eq!(user_version(&conn).unwrap(), 6);
            assert_eq!(schema(&conn), reference, "schema after migrating from {start}");
            let hits: i64 = conn.query_row("SELECT count(*) FROM messages_fts WHERE messages_fts MATCH '迁移前'", [], |r| r.get(0)).unwrap();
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
            conn.execute_batch("CREATE TABLE future (x); PRAGMA user_version = 7;").unwrap();
        }
        let before = fs::read(&path).unwrap();
        let error = open_database(&dir).err().expect("must refuse");
        assert!(matches!(error, OpenError::Newer { found: 7 }));
        assert_eq!(fs::read(&path).unwrap(), before);
        assert!(!backup_path(&path, 7).exists());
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
        assert_eq!(opened.applied, [5, 6]);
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
        assert_eq!(again.previous_version, Some(6));
        assert!(again.backup.is_none() && again.applied.is_empty());
        let names: Vec<String> = fs::read_dir(&dir).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
        assert_eq!(names.iter().filter(|n| n.ends_with(".bak")).count(), 1, "{names:?}");
        drop(again);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn noise_matches_the_shared_rule() {
        assert!(is_timeline_noise("任务未通过质检"));
        assert!(is_timeline_noise("已触发第 2 次返工"));
        assert!(is_timeline_noise("触发第12次返工"));
        assert!(!is_timeline_noise("触发第次返工"));
        assert!(!is_timeline_noise("普通消息"));
    }
}
