//! Registry (`local_projects`, schema version 8) for folders that are not Git repositories, with the
//! size the user agreed to and the sync commits of each (`local_size_consents`,
//! `local_sync_commits`, version 11).

use std::fmt;
use std::path::{Path, PathBuf};

use rusqlite::types::Type;
use rusqlite::{Connection, OptionalExtension, Row, params};
use serde_json::Value;

use super::scan::UserApproval;
use crate::orchestrator::git_run;
use crate::util;

const SELECT_COLUMNS: &str = "id, root_path, root_identity, mirror_path, consent_at, consent_text_hash, \
    ignore_user, limits, last_sync_sha, last_sync_at, status, status_detail, created_at, updated_at";

/// Import states of a local folder project (design 4.2 / 6.1). Short-lived operations (sync,
/// write-back, undo) are not stored here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Scanning,
    Copying,
    Recording,
    Ready,
    TooLarge,
    Failed,
}

impl Status {
    pub const ALL: [Status; 6] = [Status::Scanning, Status::Copying, Status::Recording, Status::Ready, Status::TooLarge, Status::Failed];

    /// "SCANNING" | "COPYING" | "RECORDING" | "READY" | "TOO_LARGE" | "FAILED"
    pub fn as_str(self) -> &'static str {
        match self {
            Status::Scanning => "SCANNING",
            Status::Copying => "COPYING",
            Status::Recording => "RECORDING",
            Status::Ready => "READY",
            Status::TooLarge => "TOO_LARGE",
            Status::Failed => "FAILED",
        }
    }

    pub fn parse(text: &str) -> Option<Status> {
        match text {
            "SCANNING" => Some(Status::Scanning),
            "COPYING" => Some(Status::Copying),
            "RECORDING" => Some(Status::Recording),
            "READY" => Some(Status::Ready),
            "TOO_LARGE" => Some(Status::TooLarge),
            "FAILED" => Some(Status::Failed),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct LocalProject {
    pub id: String,
    pub root_path: PathBuf,
    pub root_identity: Option<String>,
    pub mirror_path: PathBuf,
    pub consent_at: i64,
    pub consent_text_hash: String,
    pub ignore_user: Vec<String>,
    pub limits: Value,
    pub last_sync_sha: Option<String>,
    pub last_sync_at: Option<i64>,
    pub status: Status,
    pub status_detail: String,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Debug, Clone, Copy)]
pub struct Consent<'a> {
    pub at: i64,
    pub text_hash: &'a str,
}

#[derive(Debug)]
pub enum RegistryError {
    NotAbsolute,
    NotUtf8,
    NotADirectory,
    InsideGitWorkTree { marker: PathBuf },
    DataDir,
    AlreadyRegistered { id: String },
    EmptyConsent,
    InvalidSha,
    Sql(rusqlite::Error),
}

impl fmt::Display for RegistryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            RegistryError::NotAbsolute => write!(f, "文件夹路径必须是完整路径"),
            RegistryError::NotUtf8 => write!(f, "文件夹路径含有无法识别的字符"),
            RegistryError::NotADirectory => write!(f, "找不到这个文件夹"),
            RegistryError::InsideGitWorkTree { .. } => write!(f, "这个文件夹在一个 Git 仓库里，请按 Git 项目打开"),
            RegistryError::DataDir => write!(f, "不能把本程序的数据目录（或包含它的文件夹）当作项目"),
            RegistryError::AlreadyRegistered { .. } => write!(f, "这个文件夹已经登记过了"),
            RegistryError::EmptyConsent => write!(f, "缺少同意记录"),
            RegistryError::InvalidSha => write!(f, "同步记录不是完整的提交号"),
            RegistryError::Sql(e) => write!(f, "数据库错误: {e}"),
        }
    }
}

impl std::error::Error for RegistryError {}

impl From<rusqlite::Error> for RegistryError {
    fn from(error: rusqlite::Error) -> Self {
        RegistryError::Sql(error)
    }
}

fn row_to_project(row: &Row<'_>) -> rusqlite::Result<LocalProject> {
    let ignore_text: String = row.get(6)?;
    let ignore_user = serde_json::from_str::<Vec<String>>(&ignore_text)
        .map_err(|e| rusqlite::Error::FromSqlConversionFailure(6, Type::Text, Box::new(e)))?;
    let limits_text: String = row.get(7)?;
    let limits =
        serde_json::from_str::<Value>(&limits_text).map_err(|e| rusqlite::Error::FromSqlConversionFailure(7, Type::Text, Box::new(e)))?;
    let status_text: String = row.get(10)?;
    let status = Status::parse(&status_text).ok_or_else(|| {
        rusqlite::Error::FromSqlConversionFailure(10, Type::Text, Box::new(std::io::Error::other(format!("unknown status {status_text}"))))
    })?;
    Ok(LocalProject {
        id: row.get(0)?,
        root_path: PathBuf::from(row.get::<_, String>(1)?),
        root_identity: row.get(2)?,
        mirror_path: PathBuf::from(row.get::<_, String>(3)?),
        consent_at: row.get(4)?,
        consent_text_hash: row.get(5)?,
        ignore_user,
        limits,
        last_sync_sha: row.get(8)?,
        last_sync_at: row.get(9)?,
        status,
        status_detail: row.get(11)?,
        created_at: row.get(12)?,
        updated_at: row.get(13)?,
    })
}

/// The folder's real path (`git_run::realpath`), or the path as given when that fails (a folder
/// that is gone keeps its registered spelling). Same rule as dispatch (`dispatch.rs:71-74`).
pub fn normalize(path: &Path) -> PathBuf {
    git_run::realpath(path).unwrap_or_else(|_| path.to_path_buf())
}

/// Whether `real`, a real path (`git_run::realpath`), is the folder registered as `root`. Names that
/// differ only in case are the same folder on Windows and macOS.
pub fn is_root(real: &Path, root: &Path) -> bool {
    real == root
        || (cfg!(any(windows, target_os = "macos")) && real.to_string_lossy().to_lowercase() == root.to_string_lossy().to_lowercase())
}

/// The registered path still leads to itself: a folder that is gone, or whose place now leads to
/// another one through a link anywhere on the way, is not the folder the user agreed to.
pub fn in_place(root: &Path) -> bool {
    git_run::realpath(root).is_ok_and(|real| is_root(&real, root))
}

/// The `.git` (folder or file) of the closest folder at or above `path` (after `normalize`), if
/// any. Uses `std::fs::symlink_metadata`, so a `.git` symlink counts too. Runs no process.
pub fn git_marker(path: &Path) -> Option<PathBuf> {
    let norm = normalize(path);
    for dir in norm.ancestors() {
        let candidate = dir.join(".git");
        if std::fs::symlink_metadata(&candidate).is_ok() {
            return Some(candidate);
        }
    }
    None
}

/// What tells the folder `path` leads to from others, as the registry keeps it; compare it with
/// [`compare_identity`] only. It stays the same when the folder is renamed on its disk.
///
/// - Linux and macOS: `posix:<dev>:<ino>:<creation time>`, the time in nanoseconds; `posix:<dev>:<ino>` where the
///   system or the disk does not tell the time, and in every row made before it was kept. The time goes with
///   the inode number because ext4 and others give that number again, at once even. Linux has no ordinary
///   call that sets it; on macOS a program can, which makes the folder another one here: the safe side.
///   Its clock goes in steps (some milliseconds on Linux): two folders with one number made within a step are
///   not told apart.
/// - Windows: `windows:<file number>-<creation time>`, from `contain::volume::folder_identity`. NTFS and
///   ReFS do not give a number twice. The time goes with it because the numbers of two disks can be equal:
///   the top folder of every NTFS disk has the same one.
///
/// `None` means "not known", never "no folder": it cannot be read, or what the disk says is not
/// reliable. On Windows that is FAT and exFAT (the number is a place on the disk), everything reached over the
/// network (a server calls its disk NTFS whatever it is) and disks without a real path. The creation
/// time alone is never used: any program can set it.
///
/// A copy of a whole disk, and a disk put back to a snapshot, has the same numbers and times: the folder there
/// is the same one here. Whether that is right depends on what the caller is about to do with it.
pub fn root_identity(path: &Path) -> Option<String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let meta = std::fs::metadata(path).ok()?;
        let made = meta.created().ok().and_then(|at| at.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |at| at.as_nanos());
        let time = if made == 0 { String::new() } else { format!(":{made}") };
        Some(format!("posix:{}:{}{time}", meta.dev(), meta.ino()))
    }
    #[cfg(windows)]
    {
        let real = std::fs::canonicalize(path).ok()?;
        if !on_a_drive(&real) {
            return None;
        }
        contain::volume::folder_identity(&real).ok().map(|identity| format!("windows:{identity}"))
    }
}

/// Whether `real`, as `std::fs::canonicalize` gives it, is on a drive of this computer. A drive letter that
/// stands for a network share has become the `\\?\UNC\` path of the share there.
#[cfg(windows)]
fn on_a_drive(real: &Path) -> bool {
    use std::path::{Component, Prefix};
    matches!(real.components().next(), Some(Component::Prefix(p)) if matches!(p.kind(), Prefix::VerbatimDisk(_) | Prefix::Disk(_)))
}

/// What two identities say about the folder at the registered path. Three answers and no `bool`, so
/// that a caller has to say what it does with each.
#[must_use]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SameFolder {
    /// It is the folder that was registered.
    Same,
    /// It is another folder.
    Different,
    /// Nothing can be said. NEVER treat this as `Same`: it is no evidence that the folder is the one the
    /// user agreed to.
    Unknown,
}

/// Compares the identity kept at registration with the one [`root_identity`] gives now.
///
/// - `posix:`: the inode number and the creation time both have to be equal. The device number changes when
///   a disk is mounted again, so it is not compared. A row made before the time was kept is compared by the
///   inode number alone, as it always was: a number that was given again to a new folder then reads as
///   `Same`. With a time in the row and none now, nothing can be said.
/// - `windows:`: the number and the creation time both have to be equal. A program that sets the creation
///   time of the folder makes it another one here.
/// - [`SameFolder::Unknown`] when either is missing (every row made on Windows before there was an
///   identity), cannot be read, or the two are of different kinds.
pub fn compare_identity(registered: Option<&str>, now: Option<&str>) -> SameFolder {
    match (registered.and_then(Identity::parse), now.and_then(Identity::parse)) {
        (Some(Identity::Posix { ino: a, made: was }), Some(Identity::Posix { ino: b, made: is })) => match (was, is) {
            (Some(_), None) => SameFolder::Unknown,
            (Some(was), Some(is)) if was != is => SameFolder::Different,
            _ if a == b => SameFolder::Same,
            _ => SameFolder::Different,
        },
        (Some(a @ Identity::Windows { .. }), Some(b @ Identity::Windows { .. })) if a == b => SameFolder::Same,
        (Some(Identity::Windows { .. }), Some(Identity::Windows { .. })) => SameFolder::Different,
        _ => SameFolder::Unknown,
    }
}

/// The part of an identity that is compared.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Identity {
    /// `made` is `None` in the form without the creation time.
    Posix {
        ino: u64,
        made: Option<u128>,
    },
    Windows {
        number: u128,
        made: u128,
    },
}

impl Identity {
    /// `None` for everything [`root_identity`] does not write, and for the number 0, with which a file system
    /// says that it has none.
    fn parse(text: &str) -> Option<Identity> {
        /// Digits as `format!` writes them: no sign, no space, no leading zero.
        fn number<T: std::str::FromStr + ToString>(text: &str) -> Option<T> {
            text.parse::<T>().ok().filter(|n| n.to_string() == text)
        }
        if let Some(rest) = text.strip_prefix("posix:") {
            let (dev, ino) = rest.split_once(':')?;
            number::<u64>(dev)?;
            let (ino, made) = match ino.split_once(':') {
                Some((ino, made)) => (ino, Some(number::<u128>(made).filter(|made| *made != 0)?)),
                None => (ino, None),
            };
            return number(ino).filter(|ino| *ino != 0).map(|ino| Identity::Posix { ino, made });
        }
        let (folder, made) = text.strip_prefix("windows:")?.split_once('-')?;
        let (folder, made) = (number(folder)?, number(made)?);
        (folder != 0 && made != 0).then_some(Identity::Windows { number: folder, made })
    }
}

/// `<data_dir>/local/<id>/mirror`. Pure: creates nothing.
pub fn mirror_path(data_dir: &Path, id: &str) -> PathBuf {
    data_dir.join("local").join(id).join("mirror")
}

/// Records a new local folder project in state SCANNING. Creates no file and no folder.
pub fn register(conn: &Connection, data_dir: &Path, root: &Path, consent: Consent<'_>) -> Result<LocalProject, RegistryError> {
    if !root.is_absolute() {
        return Err(RegistryError::NotAbsolute);
    }
    let root = normalize(root);
    if !std::fs::metadata(&root).is_ok_and(|m| m.is_dir()) {
        return Err(RegistryError::NotADirectory);
    }
    let Some(root_str) = root.to_str() else {
        return Err(RegistryError::NotUtf8);
    };
    if let Some(marker) = git_marker(&root) {
        return Err(RegistryError::InsideGitWorkTree { marker });
    }
    let data = normalize(data_dir);
    if root.starts_with(&data) || data.starts_with(&root) {
        return Err(RegistryError::DataDir);
    }
    if consent.text_hash.trim().is_empty() {
        return Err(RegistryError::EmptyConsent);
    }
    if let Some(existing) = find(conn, &root)? {
        return Err(RegistryError::AlreadyRegistered { id: existing.id });
    }

    let id = util::hex(&util::random_bytes::<6>());
    let mirror = mirror_path(&data, &id);
    let Some(mirror_str) = mirror.to_str() else {
        return Err(RegistryError::NotUtf8);
    };
    let identity = root_identity(&root);
    let now = util::now_ms();
    let inserted = conn.execute(
        "INSERT INTO local_projects \
         (id, root_path, root_identity, mirror_path, consent_at, consent_text_hash, status, created_at, updated_at) \
         VALUES (?, ?, ?, ?, ?, ?, 'SCANNING', ?, ?)",
        params![id, root_str, identity, mirror_str, consent.at, consent.text_hash, now, now],
    );
    if let Err(err) = inserted {
        if let rusqlite::Error::SqliteFailure(sqlite_err, _) = &err
            && sqlite_err.extended_code == rusqlite::ffi::SQLITE_CONSTRAINT_UNIQUE
            && let Some(existing) = find(conn, &root)?
        {
            return Err(RegistryError::AlreadyRegistered { id: existing.id });
        }
        return Err(RegistryError::Sql(err));
    }
    let project = get(conn, &id)?.ok_or(RegistryError::Sql(rusqlite::Error::QueryReturnedNoRows))?;
    super::killed_locks::note_registered_project(&data, &project.id);
    Ok(project)
}

pub fn get(conn: &Connection, id: &str) -> rusqlite::Result<Option<LocalProject>> {
    conn.query_row(&format!("SELECT {SELECT_COLUMNS} FROM local_projects WHERE id = ?"), params![id], row_to_project).optional()
}

/// The project registered for exactly this folder (compared after `normalize`).
pub fn find(conn: &Connection, path: &Path) -> rusqlite::Result<Option<LocalProject>> {
    let norm = normalize(path);
    let Some(text) = norm.to_str() else {
        return Ok(None);
    };
    conn.query_row(&format!("SELECT {SELECT_COLUMNS} FROM local_projects WHERE root_path = ?"), params![text], row_to_project).optional()
}

/// Every project, oldest first (`ORDER BY created_at, id`).
pub fn list(conn: &Connection) -> rusqlite::Result<Vec<LocalProject>> {
    let mut stmt = conn.prepare(&format!("SELECT {SELECT_COLUMNS} FROM local_projects ORDER BY created_at, id"))?;
    stmt.query_map([], row_to_project)?.collect()
}

/// `false` when the id is unknown. Sets `updated_at` to now.
pub fn set_status(conn: &Connection, id: &str, status: Status, detail: &str) -> rusqlite::Result<bool> {
    let changed = conn.execute(
        "UPDATE local_projects SET status = ?, status_detail = ?, updated_at = ? WHERE id = ?",
        params![status.as_str(), detail, util::now_ms(), id],
    )?;
    Ok(changed > 0)
}

/// Keeps what tells the folder of a project from others, for one that has nothing of that yet. `false` when it has, or the
/// id is unknown. `untold` counts as nothing. Only for `recognize.rs`.
pub(super) fn keep_identity(conn: &Connection, id: &str, identity: &str, untold: &str) -> rusqlite::Result<bool> {
    let changed = conn.execute(
        "UPDATE local_projects SET root_identity = ?, updated_at = ? WHERE id = ? AND (root_identity IS NULL OR root_identity = ?)",
        params![identity, util::now_ms(), id, untold],
    )?;
    Ok(changed > 0)
}

/// The user says that the folder at the place of this project is theirs: what tells it from others takes the place of
/// what was kept. Only for `recognize.rs`.
pub(super) fn replace_identity(conn: &Connection, id: &str, identity: &str) -> rusqlite::Result<bool> {
    let changed =
        conn.execute("UPDATE local_projects SET root_identity = ?, updated_at = ? WHERE id = ?", params![identity, util::now_ms(), id])?;
    Ok(changed > 0)
}

/// Replaces the user's ignore rules and the `limits` object. `false` when the id is unknown.
pub fn set_rules(conn: &Connection, id: &str, ignore_user: &[String], limits: &Value) -> rusqlite::Result<bool> {
    let changed = conn.execute(
        "UPDATE local_projects SET ignore_user = ?, limits = ?, updated_at = ? WHERE id = ?",
        params![Value::from(ignore_user.to_vec()).to_string(), limits.to_string(), util::now_ms(), id],
    )?;
    Ok(changed > 0)
}

/// Records the mirror commit of the last sync. `InvalidSha` unless `git_run::is_full_sha(sha)`.
pub fn record_sync(conn: &Connection, id: &str, sha: &str, at: i64) -> Result<bool, RegistryError> {
    if !git_run::is_full_sha(sha) {
        return Err(RegistryError::InvalidSha);
    }
    let changed = conn.execute(
        "UPDATE local_projects SET last_sync_sha = ?, last_sync_at = ?, updated_at = ? WHERE id = ?",
        params![sha, at, util::now_ms(), id],
    )?;
    Ok(changed > 0)
}

/// Records a finished import or sync: `record_sync`, and `sha` as a commit of this program's own
/// when the operation made one (`committed`). A sync that found nothing to do ends at a commit that
/// may be a member's. Two statements: the caller holds a transaction.
pub fn record_outcome(tx: &rusqlite::Transaction<'_>, id: &str, sha: &str, committed: bool, at: i64) -> Result<(), RegistryError> {
    if record_sync(tx, id, sha, at)? && committed {
        tx.execute("INSERT OR IGNORE INTO local_sync_commits (project_id, sha, made_at) VALUES (?, ?, ?)", params![id, sha, at])?;
    }
    Ok(())
}

/// Whether every one of `shas` is a commit this program made to follow the user's folder.
pub fn all_syncs(conn: &Connection, id: &str, shas: &[String]) -> rusqlite::Result<bool> {
    let mut known = conn.prepare("SELECT 1 FROM local_sync_commits WHERE project_id = ? AND sha = ?")?;
    for sha in shas {
        if !known.exists(params![id, sha])? {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Keeps the size the user just agreed to, for this project and the folder it has now; the newest
/// answer counts. Only the route of the user's click calls this.
pub fn record_size_consent(conn: &Connection, project: &LocalProject, approval: &UserApproval, at: i64) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO local_size_consents (project_id, root_path, files, bytes, text_hash, agreed_at) VALUES (?, ?, ?, ?, ?, ?)
         ON CONFLICT (project_id) DO UPDATE SET root_path = excluded.root_path, files = excluded.files, bytes = excluded.bytes,
             text_hash = excluded.text_hash, agreed_at = excluded.agreed_at",
        params![
            project.id,
            project.root_path.to_string_lossy(),
            i64::try_from(approval.files()).unwrap_or(i64::MAX),
            i64::try_from(approval.bytes()).unwrap_or(i64::MAX),
            approval.consent_text_hash(),
            at
        ],
    )?;
    Ok(())
}

/// The size the user agreed to earlier for this project at exactly this folder.
pub fn size_consent(conn: &Connection, project: &LocalProject) -> rusqlite::Result<Option<UserApproval>> {
    conn.query_row(
        "SELECT files, bytes, text_hash FROM local_size_consents WHERE project_id = ? AND root_path = ?",
        params![project.id, project.root_path.to_string_lossy()],
        |row| {
            let count = |at: usize| row.get::<_, i64>(at).map(|n| u64::try_from(n).unwrap_or(0));
            Ok(UserApproval::recorded(count(0)?, count(1)?, row.get(2)?))
        },
    )
    .optional()
}

/// Step 9 of purge (plan 5.2): in a single transaction, replace `last_sync_sha` and
/// `local_sync_commits` with `new_sha`, clear code index / blueprints / context packs for this
/// project, and mark managed runs whose write-back undo backup was scheduled for deletion.
/// Idempotent: safe to re-run on recovery.
pub(crate) fn commit_purge_tx(
    conn: &mut Connection,
    project: &LocalProject,
    new_sha: &str,
    delete_writebacks: &[String],
    now_ms: i64,
) -> Result<(), RegistryError> {
    if !git_run::is_full_sha(new_sha) {
        return Err(RegistryError::InvalidSha);
    }
    let tx = conn.transaction()?;
    record_sync(&tx, &project.id, new_sha, now_ms)?;
    set_status(&tx, &project.id, Status::Ready, "")?;
    tx.execute("DELETE FROM local_sync_commits WHERE project_id = ?", params![project.id])?;
    tx.execute(
        "INSERT OR IGNORE INTO local_sync_commits (project_id, sha, made_at) VALUES (?, ?, ?)",
        params![project.id, new_sha, now_ms],
    )?;

    // Clear code index (`repo_files` cascades to `repo_symbols`/`repo_edges` + FTS trigger),
    // `project_blueprints`, `context_packs`, and `code_index_head:*` settings for both `mirror_path`
    // and `root_path` (including versioned `\u{1f}` build keys).
    let mirror_str = project.mirror_path.to_string_lossy().into_owned();
    let root_str = project.root_path.to_string_lossy().into_owned();
    let key_mark = '\u{1f}';
    let key_next = char::from(key_mark as u8 + 1);
    for ws in [&mirror_str, &root_str] {
        let from = format!("{ws}{key_mark}");
        let to = format!("{ws}{key_next}");
        tx.execute(
            "DELETE FROM repo_files WHERE workspace_path = ?1 OR (workspace_path >= ?2 AND workspace_path < ?3)",
            params![ws, from, to],
        )?;
        tx.execute(
            "DELETE FROM repo_symbols WHERE workspace_path = ?1 OR (workspace_path >= ?2 AND workspace_path < ?3)",
            params![ws, from, to],
        )?;
        tx.execute(
            "DELETE FROM repo_edges WHERE workspace_path = ?1 OR (workspace_path >= ?2 AND workspace_path < ?3)",
            params![ws, from, to],
        )?;
        tx.execute("DELETE FROM project_blueprints WHERE workspace_path = ?", params![ws])?;
        tx.execute("DELETE FROM context_packs WHERE workspace_path = ?", params![ws])?;
        tx.execute("DELETE FROM app_settings WHERE key = ?", params![format!("code_index_head:{ws}")])?;
    }

    // Mark managed runs whose write-back undo backup is in `delete_writebacks`.
    if !delete_writebacks.is_empty() {
        let mirror_norm = normalize(&project.mirror_path);
        let del_set: std::collections::BTreeSet<&str> = delete_writebacks.iter().map(String::as_str).collect();
        let all_runs = crate::repo::list_managed_runs(&tx, None)
            .map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(std::io::Error::other(e.message))))?;
        for mut val in all_runs {
            let is_this_project = val["targetKind"] == super::work::LOCAL_FOLDER
                && val["workspace"].as_str().is_some_and(|w| normalize(Path::new(w)) == mirror_norm);
            if !is_this_project {
                continue;
            }
            let wb_id = val["writeBack"]["id"].as_str().unwrap_or_default();
            let run_id = val["runId"].as_str().unwrap_or_default().to_string();
            if !run_id.is_empty() && del_set.contains(wb_id) && val["writeBack"].get("undoPurgedAt").is_none() {
                val["writeBack"]["undoPurgedAt"] = serde_json::json!(now_ms);
                crate::orchestrator::runs::save_run(&tx, &run_id, &val)
                    .map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(std::io::Error::other(e.message))))?;
            }
        }
    }

    tx.commit()?;
    Ok(())
}

/// Deletes the project's rows only; never touches a file or folder. `false` when the id is unknown.
pub fn remove(conn: &Connection, id: &str) -> rusqlite::Result<bool> {
    let mirror_path = get(conn, id)?.map(|p| p.mirror_path);
    let tx = conn.unchecked_transaction()?;
    for table in ["local_size_consents", "local_sync_commits"] {
        tx.execute(&format!("DELETE FROM {table} WHERE project_id = ?"), params![id])?;
    }
    let changed = tx.execute("DELETE FROM local_projects WHERE id = ?", params![id])?;
    tx.commit()?;
    if changed > 0 {
        super::killed_locks::forget_registered_project(id, mirror_path.as_deref());
    }
    Ok(changed > 0)
}

#[cfg(test)]
#[path = "registry_identity_tests.rs"]
mod identity_tests;
