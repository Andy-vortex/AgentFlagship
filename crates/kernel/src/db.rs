//! `history.db`: opened with the pragmas of process.md, migrated to the same schema as the
//! TypeScript kernel (`SCHEMA_MIGRATIONS` in packages/kernel/src/db/database.ts) up to version 6
//! and then to this kernel's own versions 7 to 12, and used only from one dedicated thread so a slow
//! query never blocks the async server.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::mpsc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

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

/// `migrate` without anything before the steps.
#[cfg(test)]
pub fn run_migrations(conn: &Connection, steps: &[Migration]) -> Result<Vec<i64>, MigrationError> {
    migrate(conn, steps, &mut |_| {})
}

/// Applies every step above the current `user_version`. Each step also records itself in
/// `schema_migrations` and sets `user_version`, all of it or nothing: in a transaction of its own, or,
/// when the caller has one open (`upgrade` does), in a savepoint of that one. A failing step is taken
/// back and stops the run; what becomes of the steps before it is up to the caller's transaction.
/// `before_step` is called before each step (tests let a second connection upgrade the file there).
fn migrate(conn: &Connection, steps: &[Migration], before_step: &mut dyn FnMut(i64)) -> Result<Vec<i64>, MigrationError> {
    let wrap = |version| move |error| MigrationError::Sql { version, error };
    conn.execute_batch(SCHEMA_MIGRATIONS_TABLE).map_err(wrap(0))?;
    let current = user_version(conn).map_err(wrap(0))?;
    let (begin, commit, rollback) = if conn.is_autocommit() {
        ("BEGIN IMMEDIATE;", "COMMIT;", "ROLLBACK;")
    } else {
        ("SAVEPOINT step;", "RELEASE step;", "ROLLBACK TO step; RELEASE step;")
    };
    let mut applied = Vec::new();
    for step in steps.iter().filter(|s| s.version > current) {
        before_step(step.version);
        conn.execute_batch(begin).map_err(wrap(step.version))?;
        // Another process (the kernel and `--mcp-stdio` open the same file) may have applied this
        // step since `current` was read; under the write lock the version is final.
        match user_version(conn) {
            Ok(now) if now >= step.version => {
                conn.execute_batch(commit).map_err(wrap(step.version))?;
                continue;
            }
            Ok(_) => {}
            Err(error) => {
                let _ = conn.execute_batch(rollback);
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
            .and_then(|_| conn.execute_batch(commit));
        if let Err(error) = result {
            let _ = conn.execute_batch(rollback);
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
    /// The copy before the upgrade could not be written.
    Backup(String),
    /// A file that is no backup has the backup's name.
    NoBackup(PathBuf),
    /// Another program has the file open and lets nobody else at it (Windows).
    Held,
    Migration(MigrationError),
    Io(String),
    Sql(rusqlite::Error),
}

/// What an error of SQLite means for somebody who wants to start the kernel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Cause {
    /// Another process has the lock.
    Taken,
    /// The disk is full, or the system does not let the file be read or written.
    Disk,
    /// What is in the file is not a sound database.
    Damaged,
    Other,
}

fn cause(error: &rusqlite::Error) -> Cause {
    use rusqlite::ErrorCode as Code;
    let rusqlite::Error::SqliteFailure(error, _) = error else { return Cause::Other };
    match error.code {
        Code::DatabaseBusy | Code::DatabaseLocked | Code::FileLockingProtocolFailed => Cause::Taken,
        Code::DiskFull | Code::SystemIoFailure | Code::CannotOpen | Code::ReadOnly | Code::PermissionDenied => Cause::Disk,
        Code::DatabaseCorrupt | Code::NotADatabase => Cause::Damaged,
        _ => Cause::Other,
    }
}

impl OpenError {
    fn cause(&self) -> Cause {
        match self {
            OpenError::Sql(error) | OpenError::Migration(MigrationError::Sql { error, .. }) => cause(error),
            _ => Cause::Other,
        }
    }
}

impl std::fmt::Display for OpenError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let detail = match self {
            OpenError::Sql(error) => error.to_string(),
            OpenError::Migration(error) => error.to_string(),
            _ => String::new(),
        };
        match self.cause() {
            Cause::Taken => {
                let seconds = busy::DEFAULT_BUSY_TIMEOUT.as_secs();
                return write!(
                    f,
                    "历史数据库正被另一个程序占用（通常是另一个 AgentFlagship 内核正在准备数据），等了 {seconds} 秒还没有轮到，\
                     已停止启动；本次启动没有改动数据，请稍后再试"
                );
            }
            Cause::Disk => return write!(f, "无法读写历史数据库，已停止启动，请检查磁盘和权限: {detail}"),
            Cause::Damaged => {
                return write!(
                    f,
                    "历史数据库已损坏，或者不是数据库文件，已停止启动。请不要删除它：先把整个数据目录复制一份留存，\
                     再从备份恢复: {detail}"
                );
            }
            Cause::Other => {}
        }
        match self {
            OpenError::Newer { found } => {
                write!(f, "数据库版本 {found} 高于本内核支持的版本 {LATEST_SCHEMA_VERSION}，请使用更新的内核；数据库未被改动")
            }
            OpenError::Backup(text) => write!(f, "升级前备份失败，已停止启动，请检查磁盘和权限: {text}"),
            OpenError::NoBackup(path) => write!(
                f,
                "升级没有开始，已停止启动：{} 不是有效的备份文件，却占着升级前备份的名字。数据没有被改动；请把这个文件移到别处再启动",
                path.display()
            ),
            OpenError::Held => write!(
                f,
                "历史数据库的文件正被别的程序打开着，不让本程序读写（常见的是杀毒、备份或同步软件，或刚结束、还没退干净的内核），已停止启动；\
                 本次启动没有改动数据，请稍后再试"
            ),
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

/// Name of the first copy taken before an existing database at `version` is migrated (`take_backup`).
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
/// (the header may then be older than the committed state) or the header cannot be read or is not
/// SQLite's does it ask SQLite, read-only and without waiting for anybody.
fn existing_version(db_path: &Path) -> Result<Option<i64>, OpenError> {
    match fs::metadata(db_path) {
        Ok(meta) if meta.len() > 0 => {}
        _ => return Ok(None),
    }
    let pending = ["-wal", "-journal"].iter().any(|suffix| fs::symlink_metadata(sibling(db_path, suffix)).is_ok());
    if !pending && let Ok(Some(version)) = header_version(db_path) {
        return Ok(Some(version));
    }
    let conn = Connection::open_with_flags(db_path, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX)?;
    conn.busy_timeout(Duration::ZERO)?;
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

fn backup_error(error: std::io::Error) -> OpenError {
    if kept_by_another(&error) { OpenError::Held } else { OpenError::Backup(error.to_string()) }
}

/// Version and number of a pre-upgrade backup of `db_name`: `.schema-v<N>.bak` is number 1, those after
/// it are `.schema-v<N>.2.bak` and so on.
pub(crate) fn backup_number(db_name: &str, name: &str) -> Option<(i64, u64)> {
    let number = |digits: &str| digits.bytes().all(|b| b.is_ascii_digit()).then(|| digits.parse().ok()).flatten();
    let rest = name.strip_prefix(db_name)?.strip_prefix(".schema-v")?.strip_suffix(".bak")?;
    let (version, nth) = match rest.split_once('.') {
        Some((version, nth)) => (version, number(nth).filter(|n| *n >= 2 && !nth.starts_with('0'))?),
        None => (rest, 1),
    };
    Some((i64::try_from(number(version)?).ok()?, nth))
}

/// The last backup of `version`: the one with the highest number. It has to be a SQLite file of that
/// version (only finished, checked copies ever get such a name).
fn last_backup(db_path: &Path, version: i64) -> Result<Option<(u64, PathBuf)>, OpenError> {
    let db_name = db_path.file_name().unwrap_or_default().to_string_lossy();
    let mut last: Option<(u64, PathBuf)> = None;
    for entry in fs::read_dir(db_path.parent().unwrap_or(Path::new("."))).map_err(backup_error)? {
        let entry = entry.map_err(backup_error)?;
        if let Some((of, nth)) = entry.file_name().to_str().and_then(|name| backup_number(&db_name, name))
            && of == version
            && last.as_ref().is_none_or(|(highest, _)| nth > *highest)
        {
            last = Some((nth, entry.path()));
        }
    }
    let Some((nth, path)) = last else { return Ok(None) };
    let meta = fs::symlink_metadata(&path).map_err(backup_error)?;
    let found = if meta.is_file() { header_version(&path).map_err(backup_error)? } else { None };
    if found == Some(version) { Ok(Some((nth, path))) } else { Err(OpenError::NoBackup(path)) }
}

fn same_content(one: &Path, other: &Path) -> std::io::Result<bool> {
    use std::io::Read;
    let (mut one, mut other) = (fs::File::open(one)?, fs::File::open(other)?);
    if one.metadata()?.len() != other.metadata()?.len() {
        return Ok(false);
    }
    let (mut a, mut b) = (vec![0; 1 << 16], vec![0; 1 << 16]);
    loop {
        let read = one.read(&mut a)?;
        if read == 0 {
            return Ok(true);
        }
        other.read_exact(&mut b[..read])?;
        if a[..read] != b[..read] {
            return Ok(false);
        }
    }
}

/// One complete, checked copy (`VACUUM INTO`, which includes what is still in the WAL), flushed to
/// disk under a temporary name and then published under its final name in one step: with a hard
/// link, so an existing backup is never replaced, or, where the volume has no hard links (FAT32,
/// exFAT, some network shares), with a rename. `upgrade` calls this with the write lock held, so the
/// database stays what it is meanwhile and only one process copies.
///
/// Afterwards the backup of `version` with the highest number is the database as it is now. An upgrade
/// that did not come to its end left one too, and somebody may have gone on with the older program since:
/// the last backup counts only when it is byte for byte the new copy (`None`), otherwise the copy gets
/// the next number. It is compared with the last one alone: were an older one taken, the highest
/// number would no longer be the right one to go back to. Any failure stops the start with its reason,
/// and no partial file is ever left under a final name.
fn take_backup(db_path: &Path, version: i64) -> Result<Option<PathBuf>, OpenError> {
    take_backup_with(db_path, version, &REAL_PUBLISH)
}

fn take_backup_with(db_path: &Path, version: i64, publish: &Publish) -> Result<Option<PathBuf>, OpenError> {
    last_backup(db_path, version)?;
    let temp = sibling(&backup_path(db_path, version), &format!(".{}.tmp", util::uuid_prefix(8)));
    let result = (|| -> Result<Option<PathBuf>, OpenError> {
        let source = Connection::open_with_flags(db_path, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX)?;
        source.busy_timeout(std::time::Duration::from_secs(5))?;
        fault("copy", &source)?;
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
            // Only without the write lock: another process upgraded the file before the copy.
            return Err(OpenError::Sql(rusqlite::Error::SqliteFailure(rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_BUSY), None)));
        }
        reached("copied");
        (publish.sync)(&temp).map_err(backup_error)?;
        let mut taken = 0;
        loop {
            let last = last_backup(db_path, version)?;
            if let Some((_, path)) = &last
                && same_content(&temp, path).map_err(backup_error)?
            {
                logging::info("DB", "已有的升级前备份与现在的数据逐字节相同，沿用这一份", json!({ "backup": path.to_string_lossy() }));
                return Ok(None);
            }
            // Never the same number twice, whatever stands in the way.
            taken = last.map_or(0, |(nth, _)| nth).max(taken) + 1;
            let target =
                if taken == 1 { backup_path(db_path, version) } else { sibling(db_path, &format!(".schema-v{version}.{taken}.bak")) };
            match (publish.link)(&temp, &target) {
                Ok(()) => return Ok(Some(target)),
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(error) => {
                    logging::warn("DB", "无法用硬链接发布升级前备份，改为改名", json!({ "error": error.to_string() }));
                }
            }
            // Without hard links: a rename replaces an existing file, so look first.
            if fs::symlink_metadata(&target).is_ok() {
                continue;
            }
            (publish.rename)(&temp, &target).map_err(backup_error)?;
            #[cfg(unix)]
            if let Some(dir) = target.parent() {
                fs::File::open(dir).and_then(|d| d.sync_all()).map_err(backup_error)?;
            }
            return Ok(Some(target));
        }
    })();
    let _ = fs::remove_file(&temp);
    match result {
        Err(OpenError::Sql(e)) if cause(&e) == Cause::Disk => Err(OpenError::Backup(e.to_string())),
        other => other,
    }
}

/// `SQLITE_IOERR_TRUNCATE` from the first look into a WAL database on Windows. Whoever has a database open
/// has a lock on `-shm` and the file mapped into its memory. When that process is ended, Windows
/// lets go of the lock first and of the memory a moment later. Who comes in between gets the lock, takes
/// itself for the first (`winLockSharedMemory` in sqlite3.c) and cuts `-shm` to nothing, which Windows
/// refuses as long as the file is mapped. The code alone does not say so: see `mapped_by_another`.
fn may_be_mapped(error: &rusqlite::Error) -> bool {
    cfg!(windows)
        && matches!(error, rusqlite::Error::SqliteFailure(error, _) if error.extended_code == rusqlite::ffi::SQLITE_IOERR_TRUNCATE)
}

/// Runs `attempt` until it does not find the file locked by another process, or until `until` has come.
/// SQLite waits by itself (`busy_timeout`) for most locks; for some it fails at once, among them the
/// change to WAL mode, for which nobody else may be reading, two that wait for each other, and
/// what a process that was just ended still has (`may_be_mapped`).
fn patiently<T>(conn: &Connection, until: Instant, mut attempt: impl FnMut() -> rusqlite::Result<T>) -> rusqlite::Result<T> {
    loop {
        conn.busy_timeout(until.saturating_duration_since(Instant::now()))?;
        match fault("wait", conn).and_then(|()| attempt()) {
            // Not all after the same pause: they would only meet again.
            Err(error) if (cause(&error) == Cause::Taken || may_be_mapped(&error)) && Instant::now() < until => {
                std::thread::sleep(Duration::from_millis(1 + u64::from(util::random_bytes::<1>()[0] % 16)));
            }
            done => return done,
        }
    }
}

/// Pragmas of process.md "SQLite database".
#[cfg(test)]
fn configure(conn: &Connection) -> rusqlite::Result<()> {
    configure_until(conn, Instant::now() + busy::DEFAULT_BUSY_TIMEOUT)
}

fn configure_until(conn: &Connection, until: Instant) -> rusqlite::Result<()> {
    patiently(conn, until, || conn.execute_batch("PRAGMA journal_mode = WAL;"))?;
    conn.busy_timeout(busy::DEFAULT_BUSY_TIMEOUT)?;
    conn.execute_batch(
        "PRAGMA foreign_keys = ON;
         PRAGMA wal_autocheckpoint = 200;
         PRAGMA journal_size_limit = 2097152;
         PRAGMA temp_store = MEMORY;",
    )?;
    conn.create_scalar_function("af_timeline_noise", 1, FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_DETERMINISTIC, |ctx| {
        let text: Option<String> = ctx.get(0).ok();
        Ok(i64::from(is_timeline_noise(text.as_deref().unwrap_or(""))))
    })
}

/// A place in `open_database` where a test can stop the process.
#[cfg(not(test))]
fn reached(_place: &str) {}
/// A place in `open_database` where a test can let SQLite fail.
#[cfg(not(test))]
fn fault(_place: &str, _conn: &Connection) -> rusqlite::Result<()> {
    Ok(())
}
#[cfg(test)]
use start_tests::{fault, reached};

pub struct Opened {
    pub conn: Connection,
    pub previous_version: Option<i64>,
    pub applied: Vec<i64>,
    pub backup: Option<PathBuf>,
}

/// The version found (`None`: a new database), the steps applied and the backup taken.
type Upgrade = (Option<i64>, Vec<i64>, Option<PathBuf>);

/// Brings the file to the latest version: the backup and every step under one write lock, in one
/// transaction. So of any number of processes that start at once one does it all, and the others find it
/// done; nobody ever sees a version in between, also not after a process was killed on the way.
fn upgrade(conn: &Connection, path: &Path, until: Instant) -> Result<Upgrade, OpenError> {
    // The version only ever grows, and only by whole upgrades: at the latest one there is nothing to lock for.
    let done = |version| version == LATEST_SCHEMA_VERSION;
    if done(user_version(conn)?) {
        return Ok((Some(LATEST_SCHEMA_VERSION), Vec::new(), None));
    }
    reached("begin");
    if let Err(error) = patiently(conn, until, || conn.execute_batch("BEGIN IMMEDIATE;")) {
        // Whoever has the lock may be past the upgrade.
        return if done(user_version(conn)?) { Ok((Some(LATEST_SCHEMA_VERSION), Vec::new(), None)) } else { Err(error.into()) };
    }
    conn.busy_timeout(busy::DEFAULT_BUSY_TIMEOUT)?;
    reached("locked");
    let result = upgrade_locked(conn, path).and_then(|upgrade| {
        reached("migrated");
        conn.execute_batch("COMMIT;")?;
        Ok(upgrade)
    });
    if result.is_err() {
        let _ = conn.execute_batch("ROLLBACK;");
    }
    result
}

fn upgrade_locked(conn: &Connection, path: &Path) -> Result<Upgrade, OpenError> {
    // Read again: only now nobody else can change it.
    let found = user_version(conn)?;
    if found > LATEST_SCHEMA_VERSION {
        return Err(OpenError::Newer { found });
    }
    // A new file, or one whose first start was cut off before its commit: nothing was ever made in it
    // (`schema_version` counts that), so there is nothing to save. Any other database gets its backup.
    let number = |sql| conn.query_row(sql, [], |row| row.get::<_, i64>(0));
    let new = found == 0 && number("PRAGMA schema_version")? == 0 && number("SELECT count(*) FROM sqlite_master")? == 0;
    let backup = if new || found == LATEST_SCHEMA_VERSION { None } else { take_backup(path, found)? };
    reached("backed-up");
    let applied = migrate(conn, MIGRATIONS, &mut |version| reached(&format!("step-{version}"))).map_err(OpenError::Migration)?;
    Ok(((!new).then_some(found), applied, backup))
}

/// Whether a file could not be used because another program keeps it to itself. Windows only
/// (`ERROR_SHARING_VIOLATION`, `ERROR_LOCK_VIOLATION`): elsewhere no program can.
fn kept_by_another(error: &std::io::Error) -> bool {
    cfg!(windows) && matches!(error.raw_os_error(), Some(32 | 33))
}

/// SQLite only says that it could not open or read the file.
fn held_by_another(path: &Path) -> bool {
    // Elsewhere closing the file would also end the locks this process has on it.
    cfg!(windows)
        && ["", "-wal", "-shm"].iter().any(|suffix| {
            let opened = fs::OpenOptions::new().read(true).write(true).open(sibling(path, suffix));
            opened.is_err_and(|error| kept_by_another(&error))
        })
}

/// Whether `-shm` could not be cut because some program has it mapped (`ERROR_USER_MAPPED_FILE`), and not
/// because of the disk. It tries what SQLite tried. That does no harm: Windows refuses while anybody uses
/// the file, and SQLite makes its content anew from the database and `-wal`.
fn mapped_by_another(path: &Path, error: &OpenError) -> bool {
    matches!(error, OpenError::Sql(error) if may_be_mapped(error))
        && fs::OpenOptions::new()
            .write(true)
            .open(sibling(path, "-shm"))
            .and_then(|file| file.set_len(0))
            .is_err_and(|error| error.raw_os_error() == Some(1224))
}

/// Opens `<data>/history.db` the way the kernel does on start-up. The data folder must exist.
///
/// Any number of processes may do this at once, at any distance: all wait their turn, for
/// `DEFAULT_BUSY_TIMEOUT` in all, and find the same database. See `upgrade`.
pub fn open_database(data_dir: &Path) -> Result<Opened, OpenError> {
    let path = data_dir.join("history.db");
    let opened = open(&path).map_err(|error| {
        let held = error.cause() == Cause::Disk && (held_by_another(&path) || mapped_by_another(&path, &error));
        if held { OpenError::Held } else { error }
    })?;
    crate::local::killed_locks::register_data_dir(data_dir, &opened.conn);
    Ok(opened)
}

fn open(path: &Path) -> Result<Opened, OpenError> {
    let until = Instant::now() + busy::DEFAULT_BUSY_TIMEOUT;
    let refuse_newer = |found| if found > LATEST_SCHEMA_VERSION { Err(OpenError::Newer { found }) } else { Ok(()) };
    // Only to refuse a newer database without a trace. What this look cannot tell (another process is
    // writing, or a cut-off transaction has to be taken back first) the next one can.
    if let Ok(Some(found)) = existing_version(path) {
        refuse_newer(found)?;
    }
    // Owner-only before SQLite opens it; -wal and -shm inherit its mode. Mostly it is there already, or
    // another process makes it at this moment.
    match fsutil::write_new_private_file(path, b"") {
        // Not every Windows says "already exists" of a folder of that name. SQLite tells what it is.
        Err(error) if error.kind() != std::io::ErrorKind::AlreadyExists && !path.exists() => return Err(OpenError::Io(error.to_string())),
        _ => {}
    }
    reached("file");
    let mut conn = Connection::open(path)?;
    refuse_newer(patiently(&conn, until, || user_version(&conn))?)?;
    configure_until(&conn, until)?;
    reached("wal");
    // `transaction()` takes the write lock at its start, where SQLite waits (`busy_timeout`) while
    // another process writes. A deferred one that reads first asks for that lock in the middle, and
    // there SQLite does not wait: it fails at once with "database is locked". Transactions that only
    // read ask for `Deferred` themselves.
    conn.set_transaction_behavior(TransactionBehavior::Immediate);
    let (previous_version, applied, backup) = upgrade(&conn, path, until)?;
    reached("committed");
    // Housekeeping as in the TypeScript kernel; failures never block start-up.
    if let Err(error) = conn.execute_batch(
        "UPDATE thread_nodes SET log_snapshot = substr(log_snapshot, -16000) WHERE length(log_snapshot) > 16000;
         PRAGMA optimize;",
    ) {
        logging::warn("DB", "启动维护语句失败", json!({ "error": error.to_string() }));
    }
    for suffix in ["", "-wal", "-shm"] {
        fsutil::make_file_private(&sibling(path, suffix), &mut |m| logging::warn("DB", &m, json!({})));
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
#[path = "db_start_tests.rs"]
mod start_tests;
#[cfg(test)]
#[path = "db_tests.rs"]
mod tests;
