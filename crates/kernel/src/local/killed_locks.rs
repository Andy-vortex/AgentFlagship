//! Orphan git lock recognition and cleanup for internal copies of local folder projects.
//!
//! Invariant ("once proven orphan, always orphan"):
//! Git acquires lock files exclusively (`O_CREAT | O_EXCL`). Therefore, if a lock file is held by
//! NO live process at a given instant, no future process can ever acquire that same file — any
//! future git must wait for it to disappear and create a new file.
//!
//! Safety rests on two strict points:
//!
//! A. **Recognition** (only at the instant our git process tree is confirmed completely gone):
//!    All 7 conditions must have affirmative evidence; missing any one means "do not record":
//!    1. Scope: only lock names in [`ALLOWED_ORPHAN_LOCKS`] (locks only the main work tree's git
//!       can ever take — today solely `index.lock`). Shared locks (`HEAD.lock`, `config.lock`,
//!       `packed-refs.lock`, `refs/**.lock`, etc.) can be taken by member worktrees and are NEVER
//!       recognized or cleared.
//!    2. Internal copy only: `repo` must be a **registered** local folder project's internal copy
//!       under **this kernel's own `data_dir`** (`<data_dir>/local/<12-hex-id>/mirror`, verified
//!       against the in-memory table populated from `local_projects` on DB open / register / remove,
//!       with path shape used only for fast rejection — zero disk I/O for everything else) AND stand
//!       in place with no links. User Git repositories (even one that happens to be named
//!       `.../local/0123456789ab/mirror`) and unregistered folders under `data_dir` are never touched.
//!    3. Tree confirmed empty (for this command AND every earlier git on this copy in this run):
//!       git ended by timeout or stop (`timed_out || stopped`), the process layer affirmatively
//!       reported `tree_confirmed_empty == true` (Windows non-degraded Job Object with zero active
//!       processes; Unix without pipe shim is ALWAYS `false`, so Unix never auto-recognizes orphan
//!       locks), AND no earlier git on this copy in this kernel run ever finished with
//!       `tree_confirmed_empty == false` (monotonic taint, never resets during the run).
//!       Cross-restart note: on Windows, `contain::windows::tie_children()` and per-child Jobs both
//!       set `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE` (no breakaway), so a crashed/hard-killed kernel's
//!       git processes are terminated by the OS (residual: only if both Jobs failed to create, or
//!       the brief async OS teardown window where A7 `share_mode(0)` still blocks open handles).
//!       On Unix, git runs without the pipe-mode shim (`contain_subtree == false`) in its own
//!       process group, so a `SIGKILL`ed kernel's git can outlive it; because Unix git always has
//!       `tree_confirmed_empty == false`, Unix never auto-recognizes orphan locks anyway and shows
//!       the truthful lock-file message instead.
//!    4. Absent before start: the directory entry did NOT exist at all before our git started.
//!    5. No other kernel git running on this copy at the moment of recognition (excluding the
//!       just-finished command itself).
//!    6. Identifiable on volume: stable `file_id` (plus `created_ns`, `len`, `modified_ns`,
//!       `sha256`) can be read from the opened handle; volumes without stable `file_id`
//!       (FAT32 / exFAT / network shares) are not recognized.
//!    7. Windows: the file can be opened with `share_mode(0)` (no process holds any handle to it).
//!
//! B. **Cleanup** (safe anywhere without holding the project work lock):
//!    1. Target path is constructed strictly from [`ALLOWED_ORPHAN_LOCKS`] (`<mirror>/.git/<name>`);
//!       strings from the record file are NEVER turned into paths, only compared for exact equality
//!       against the constant table. `.git` and `<mirror>` must stand in place (no links), and the
//!       directory entry must match byte-for-byte via `read_dir` (blocking Windows case aliases
//!       like `INDEX.lock` and NTFS ADS like `index.lock:x.lock`).
//!    2. Open first, read full identity directly from the opened handle, verify every field matches,
//!       and remove through that same handle on Windows (`contain::volume::hold` + `held.remove()`).
//!       On Unix, POSIX has no unlink-by-fd syscall, so we open with `O_NOFOLLOW | O_NONBLOCK`,
//!       verify full identity on the opened fd, and then call `fs::remove_file` on the directory
//!       entry (leaving only the minimal POSIX open-verify-to-unlink window).
//!    3. Identity mismatch, already absent, non-regular file, link, or invalid record file -> leave
//!       the lock untouched (if present) and drop the record. Open failure, sharing violation (e.g.
//!       antivirus/indexer scanning the file), or I/O error while reading identity / removing ->
//!       leave the lock untouched AND keep the record so the next git can retry.

use std::collections::{HashMap, HashSet};
use std::ffi::OsStr;
use std::fs;
use std::io::{self, Read, Seek};
use std::path::{Component, Path, PathBuf};
use std::sync::{LazyLock, Mutex};
use std::time::UNIX_EPOCH;

use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};

use super::mirror::MIRROR_DIR;
use super::{files, lock, registry, said, work};
use crate::{fsutil, logging, util, worktree};

/// Persistent record of proven-orphan locks left by git processes this kernel killed, kept in `<base>/`.
pub(super) const FILE: &str = "killed-git-locks.json";

/// Hard upper bound on the record file size read from disk; anything larger is invalidated unread.
pub(crate) const MAX_RECORD_BYTES: u64 = 16 * 1024;

/// Maximum lock file size hashed for content identity.
const MAX_HASH_BYTES: u64 = 1024 * 1024;

/// A lock file that can ONLY be acquired by a git process running in the internal copy's main work tree.
pub(crate) struct OrphanLockSpec {
    pub name: &'static str,
    #[allow(dead_code)]
    pub why_main_worktree_only: &'static str,
}

/// Constant allow-list of locks eligible for orphan recognition and auto-cleanup.
/// Shared locks (`HEAD.lock`, `config.lock`, `packed-refs.lock`, `refs/**.lock`, etc.) can be
/// taken by member worktree git processes and must NEVER be added here.
pub(crate) const ALLOWED_ORPHAN_LOCKS: &[OrphanLockSpec] = &[OrphanLockSpec {
    name: "index.lock",
    why_main_worktree_only: "主工作树的暂存区锁；成员工作树各自使用 .git/worktrees/<id>/index，绝不会拿主工作树的 .git/index.lock",
}];

static RECORD_TURN: Mutex<()> = Mutex::new(());

/// Registered local folder project IDs owned by this kernel, keyed by normalized `data_dir` key.
/// Populated when `db::open_database` opens `<data_dir>/history.db` and kept in sync by
/// `registry::register` and `registry::remove`.
/// Used ONLY by the narrow recognition path ([`mirror_base`]) for orphan lock recognition/cleanup.
static REGISTERED_COPIES: LazyLock<Mutex<HashMap<String, HashSet<String>>>> = LazyLock::new(Mutex::default);

/// Data directories owned by this kernel process (kept independently of whether `registry::list`
/// succeeded or whether an individual project id is in [`REGISTERED_COPIES`]).
/// Used by [`hold_direct_cli`] (the wide protection path) when a caller does not pass `data_dir`
/// explicitly; production [`crate::orchestrator::direct::run_cli`] passes `&state.data_dir`
/// directly via [`hold_direct_cli_in`].
static KNOWN_DATA_DIRS: LazyLock<Mutex<HashSet<PathBuf>>> = LazyLock::new(Mutex::default);

/// Internal copies (`path_key(&base)`) on which at least one git command in this kernel run ended
/// without confirming an empty process tree. Monotonic: entries are never removed during a run.
static UNCONFIRMED_TREES: LazyLock<Mutex<HashSet<String>>> = LazyLock::new(Mutex::default);

/// Plain-language message shown to the user when the supervisor CLI cannot start because the
/// cross-process `<project>.cli.lock` could not be acquired after retrying.
pub(crate) const DIRECT_CLI_LOCK_FAILED_MESSAGE: &str = "程序没能锁住自己保存的那一份，为了不碰坏它，这次没有开始。多半是别的程序正占着程序数据目录里的文件，请稍后再发一次；如果一直这样，请查看程序日志。";

/// Returned by [`hold_direct_cli`] when the cross-process `<project>.cli.lock` could not be
/// acquired; callers must refuse to start the supervisor CLI.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DirectCliLockError {
    message: &'static str,
}

impl DirectCliLockError {
    pub(crate) fn user_message(&self) -> &'static str {
        self.message
    }
}

/// Per-copy in-process tracker for tool-enabled supervisor CLIs (`orchestrator/direct.rs`):
/// `(active_count, monotonic_epoch)`. Any start or exit bumps `epoch`, so a CLI that starts and
/// finishes during a git command still invalidates orphan recognition for that command.
static DIRECT_CLI_STATE: LazyLock<Mutex<HashMap<String, (usize, u64)>>> = LazyLock::new(Mutex::default);

fn release_direct_cli_state(base_key: &str) {
    let mut table = DIRECT_CLI_STATE.lock().unwrap_or_else(|p| p.into_inner());
    if let Some((active, epoch)) = table.get_mut(base_key) {
        *active = active.saturating_sub(1);
        *epoch = epoch.wrapping_add(1);
    }
}

/// In-process guard held while awaiting [`lock::cli_shared`] so cancelling the future or failing
/// to acquire the lock still decrements `active` and bumps `epoch`.
struct PendingDirectCliGuard {
    base_key: Option<String>,
}

impl PendingDirectCliGuard {
    fn into_guard(mut self, file_lock: lock::FileLock) -> DirectCliGuard {
        let base_key = self.base_key.take().expect("pending guard consumed once");
        DirectCliGuard { base_key, _file_lock: file_lock }
    }
}

impl Drop for PendingDirectCliGuard {
    fn drop(&mut self) {
        if let Some(base_key) = self.base_key.take() {
            release_direct_cli_state(&base_key);
        }
    }
}

/// RAII guard held by `orchestrator/direct.rs::run_cli` for the full lifetime of a tool-enabled
/// supervisor CLI whose `cwd` is an internal copy's mirror. Holds both the cross-process shared
/// `<project>.cli.lock` (non-optional) and the in-process `DIRECT_CLI_STATE` counter/epoch.
#[derive(Debug)]
pub(crate) struct DirectCliGuard {
    base_key: String,
    _file_lock: lock::FileLock,
}

impl Drop for DirectCliGuard {
    fn drop(&mut self) {
        release_direct_cli_state(&self.base_key);
    }
}

/// Acquires [`DirectCliGuard`] when `cwd` resolves anywhere under `<data_dir>/local/<12-hex-id>/`
/// for `data_dir` (wide protection check — see [`copy_to_protect`]); returns `Ok(None)` otherwise.
///
/// Increments `DIRECT_CLI_STATE` before awaiting [`lock::cli_shared`] inside `spawn_blocking`
/// (which blocks on lock contention and retries transient I/O errors up to `RUN_ATTEMPTS` times).
/// If acquiring the cross-process lock still fails (I/O error after retries or blocking task join
/// error), decrements `DIRECT_CLI_STATE` back, logs a warning, and returns `Err` so the caller
/// MUST refuse to start the supervisor CLI.
pub(crate) async fn hold_direct_cli_in(data_dir: &Path, cwd: &Path) -> Result<Option<DirectCliGuard>, DirectCliLockError> {
    let Some((resolved_data_dir, id)) = copy_to_protect(data_dir, cwd) else {
        return Ok(None);
    };
    hold_direct_cli_for_owner(resolved_data_dir, id).await.map(Some)
}

/// Acquires [`DirectCliGuard`] when `cwd` resolves under any known kernel `data_dir`'s
/// `local/<12-hex-id>/` (wide protection check — see [`copy_to_protect`]); returns `Ok(None)`
/// otherwise. Production callers that already have `state.data_dir` should call
/// [`hold_direct_cli_in`] directly.
pub(crate) async fn hold_direct_cli(cwd: &Path) -> Result<Option<DirectCliGuard>, DirectCliLockError> {
    let dirs: Vec<PathBuf> = KNOWN_DATA_DIRS.lock().unwrap_or_else(|p| p.into_inner()).iter().cloned().collect();
    for data_dir in dirs {
        if let Some((resolved_data_dir, id)) = copy_to_protect(&data_dir, cwd) {
            return hold_direct_cli_for_owner(resolved_data_dir, id).await.map(Some);
        }
    }
    Ok(None)
}

/// Unified key for [`DIRECT_CLI_STATE`]: normalizes `data_dir` via [`registry::normalize`]
/// (matching `local_projects` and `lock::data_dir_key`) and computes `path_key(&norm/local/<id>)`.
/// Registration ([`hold_direct_cli_for_owner`]), lookup ([`exclusive_control_gen`]), and test
/// helpers ([`direct_cli_epoch_for_test`], [`direct_cli_state_for_test`]) MUST all use this
/// single function so junction / symlink / 8.3 short-name spellings always hit the same entry.
fn direct_cli_key(data_dir: &Path, id: &str) -> String {
    let norm = registry::normalize(data_dir);
    path_key(&norm.join("local").join(id))
}

async fn hold_direct_cli_for_owner(data_dir: PathBuf, id_owned: String) -> Result<DirectCliGuard, DirectCliLockError> {
    let base_key = direct_cli_key(&data_dir, &id_owned);
    {
        let mut table = DIRECT_CLI_STATE.lock().unwrap_or_else(|p| p.into_inner());
        let entry = table.entry(base_key.clone()).or_insert((0, 0));
        entry.0 += 1;
        entry.1 = entry.1.wrapping_add(1);
    }
    // Build the pending guard before awaiting so dropping/cancelling the future while blocked in
    // `spawn_blocking` still decrements `active` and bumps `epoch`.
    let pending = PendingDirectCliGuard { base_key: Some(base_key) };
    let id_for_log = id_owned.clone();
    let acquired = tokio::task::spawn_blocking(move || lock::cli_shared(&data_dir, &id_owned)).await;
    match acquired {
        Ok(Ok(held)) => Ok(pending.into_guard(held)),
        Ok(Err(error)) => {
            drop(pending);
            logging::warn(
                "LOCAL",
                "重试后仍未能获取主控命令行跨进程锁，已拒绝启动主控命令行",
                json!({ "projectId": id_for_log, "error": error.to_string() }),
            );
            Err(DirectCliLockError { message: DIRECT_CLI_LOCK_FAILED_MESSAGE })
        }
        Err(error) => {
            drop(pending);
            logging::warn(
                "LOCAL",
                "等待主控命令行跨进程锁的任务异常结束，已拒绝启动主控命令行",
                json!({ "projectId": id_for_log, "error": error.to_string() }),
            );
            Err(DirectCliLockError { message: DIRECT_CLI_LOCK_FAILED_MESSAGE })
        }
    }
}

#[cfg(test)]
pub(crate) fn direct_cli_epoch_for_test(repo: &Path) -> u64 {
    let Some(base) = mirror_base(repo) else { return 0 };
    let Some((data_dir, id)) = copy_owner_parts(&base) else { return 0 };
    let base_key = direct_cli_key(data_dir, id);
    DIRECT_CLI_STATE.lock().unwrap_or_else(|p| p.into_inner()).get(&base_key).map_or(0, |&(_, epoch)| epoch)
}

#[cfg(test)]
pub(crate) fn direct_cli_state_for_test(data_dir: &Path, id: &str) -> (usize, u64) {
    let base_key = direct_cli_key(data_dir, id);
    DIRECT_CLI_STATE.lock().unwrap_or_else(|p| p.into_inner()).get(&base_key).copied().unwrap_or((0, 0))
}

#[cfg(test)]
pub(crate) fn has_exclusive_control_for_test(repo: &Path) -> bool {
    mirror_base(repo).and_then(|base| exclusive_control_gen(&base)).is_some()
}

fn copy_owner_parts(base: &Path) -> Option<(&Path, &str)> {
    let id = base.file_name()?.to_str()?;
    let local_dir = base.parent()?;
    let data_dir = local_dir.parent()?;
    Some((data_dir, id))
}

/// Proves that right now:
/// 1. THIS process holds the cross-process exclusive `<project>.lock` (`work::Turn`), returning its
///    monotonic `FileLock` generation token; AND
/// 2. NO tool-enabled supervisor CLI (`direct.rs`) is running on this copy in this process OR any
///    other process: none is counted in `DIRECT_CLI_STATE`, and `<project>.cli.lock` is free of
///    shared holders. The latter is known without asking the system while this process holds that
///    lock alone ([`work::keeps_clis_out`]: a writer keeps readers out for as long as it works);
///    asking again would meet that very hold. Otherwise a non-blocking exclusive OS probe tells.
///
/// `active > 0` comes first in either case. What is proven is this instant, as with the probe: who
/// needs more compares the returned pair before and after (`record_orphan_after_kill`).
///
/// Returns `Some((exclusive_gen, direct_cli_epoch))` only when both proofs succeed.
fn exclusive_control_gen(base: &Path) -> Option<(u64, u64)> {
    let (data_dir, id) = copy_owner_parts(base)?;
    let token = lock::held_project_exclusive(data_dir, id)?;
    let base_key = direct_cli_key(data_dir, id);
    let epoch = {
        let table = DIRECT_CLI_STATE.lock().unwrap_or_else(|p| p.into_inner());
        match table.get(&base_key) {
            Some(&(active, _)) if active > 0 => return None,
            Some(&(_, epoch)) => epoch,
            None => 0,
        }
    };
    if work::keeps_clis_out(data_dir, id) {
        return Some((token, epoch));
    }
    let _no_cli = match lock::try_no_cli(data_dir, id) {
        Ok(Some(guard)) => guard,
        Ok(None) => return None,
        Err(error) => {
            logging::warn(
                "LOCAL",
                "检查主控命令行跨进程锁时发生 IO 错误，本轮不认定也不清理孤儿锁",
                json!({ "projectId": id, "error": error.to_string() }),
            );
            return None;
        }
    };
    Some((token, epoch))
}

/// Pure string normalization of a path for in-memory map lookup (zero disk I/O).
fn path_key(path: &Path) -> String {
    let raw = path.to_string_lossy();
    #[cfg(windows)]
    let stripped = if let Some(unc) = raw.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{unc}")
    } else if let Some(rest) = raw.strip_prefix(r"\\?\") {
        rest.to_string()
    } else {
        raw.into_owned()
    };
    #[cfg(not(windows))]
    let stripped = raw.into_owned();

    #[cfg(windows)]
    let mut normalized = stripped.replace('/', "\\");
    #[cfg(not(windows))]
    let mut normalized = stripped;

    #[cfg(windows)]
    {
        while normalized.len() > 3 && normalized.ends_with('\\') {
            normalized.pop();
        }
        normalized.to_lowercase()
    }
    #[cfg(target_os = "macos")]
    {
        while normalized.len() > 1 && normalized.ends_with('/') {
            normalized.pop();
        }
        normalized.to_lowercase()
    }
    #[cfg(all(not(windows), not(target_os = "macos")))]
    {
        while normalized.len() > 1 && normalized.ends_with('/') {
            normalized.pop();
        }
        normalized
    }
}

fn data_dir_keys(data_dir: &Path) -> Vec<String> {
    let raw = path_key(data_dir);
    let norm = path_key(&registry::normalize(data_dir));
    if raw == norm { vec![norm] } else { vec![norm, raw] }
}

/// Registers this kernel's `data_dir` and loads all currently registered `local_projects` IDs from
/// `conn` into the in-memory ownership table. Called once per `db::open_database`.
pub(crate) fn register_data_dir(data_dir: &Path, conn: &Connection) {
    {
        let mut known = KNOWN_DATA_DIRS.lock().unwrap_or_else(|p| p.into_inner());
        known.insert(registry::normalize(data_dir));
    }
    let ids: HashSet<String> = registry::list(conn).map(|rows| rows.into_iter().map(|r| r.id).collect()).unwrap_or_default();
    let keys = data_dir_keys(data_dir);
    let mut table = REGISTERED_COPIES.lock().unwrap_or_else(|p| p.into_inner());
    for key in keys {
        table.insert(key, ids.clone());
    }
}

/// Records a newly registered local folder project in the in-memory ownership table.
pub(crate) fn note_registered_project(data_dir: &Path, id: &str) {
    {
        let mut known = KNOWN_DATA_DIRS.lock().unwrap_or_else(|p| p.into_inner());
        known.insert(registry::normalize(data_dir));
    }
    let keys = data_dir_keys(data_dir);
    let mut table = REGISTERED_COPIES.lock().unwrap_or_else(|p| p.into_inner());
    for key in keys {
        table.entry(key).or_default().insert(id.to_string());
    }
}

/// Removes a deleted local folder project from the in-memory ownership table.
pub(crate) fn forget_registered_project(id: &str, mirror_path: Option<&Path>) {
    let mut table = REGISTERED_COPIES.lock().unwrap_or_else(|p| p.into_inner());
    if let Some(data_dir) = mirror_path.and_then(|m| m.parent()?.parent()?.parent()) {
        for key in data_dir_keys(data_dir) {
            if let Some(ids) = table.get_mut(&key) {
                ids.remove(id);
            }
        }
    } else {
        for ids in table.values_mut() {
            ids.remove(id);
        }
    }
}

/// Test-only helper to simulate a cold kernel restart (wipes in-memory registration and taint
/// for `data_dir` before reopening the database).
#[cfg(test)]
pub(crate) fn reset_for_restart_test(data_dir: &Path) {
    let keys = data_dir_keys(data_dir);
    {
        let mut known = KNOWN_DATA_DIRS.lock().unwrap_or_else(|p| p.into_inner());
        known.retain(|d| !keys.contains(&path_key(d)));
    }
    let mut table = REGISTERED_COPIES.lock().unwrap_or_else(|p| p.into_inner());
    for key in &keys {
        table.remove(key);
    }
    drop(table);
    let mut tainted = UNCONFIRMED_TREES.lock().unwrap_or_else(|p| p.into_inner());
    tainted.retain(|base_key| !keys.iter().any(|k| base_key.starts_with(k)));
}

/// Whether `name` is a temp file written while updating [`FILE`].
pub(super) fn is_tmp_name(name: &str) -> bool {
    fsutil::is_temp_file_name(name, FILE)
}

/// Full on-volume identity of a lock file, read directly from an opened file handle.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LockIdentity {
    pub len: u64,
    pub modified_ns: String,
    pub created_ns: Option<String>,
    pub file_id: String,
    pub sha256: String,
}

/// One proven-orphan lock observed at the instant our killed git's process tree was confirmed empty.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct KilledLockRecord {
    pub lock_name: String,
    pub mirror_path: String,
    pub killed_at_ms: i64,
    pub identity: LockIdentity,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RecordFile {
    locks: Vec<KilledLockRecord>,
}

/// Snapshot taken immediately before starting git on an internal copy: for each entry in
/// [`ALLOWED_ORPHAN_LOCKS`], whether that directory entry already existed (or could not be
/// confirmed absent) before git started, plus proof of continuous cross-process exclusive control.
#[derive(Debug, Clone)]
pub(crate) struct PreExisting {
    present: [bool; ALLOWED_ORPHAN_LOCKS.len()],
    /// Generation token of this process's held exclusive `<project>.lock` before git started.
    /// `None` if this process did not hold exclusive control (e.g. read-only git, or a `direct.rs`
    /// CLI was active).
    exclusive_gen: Option<u64>,
    /// In-process `DIRECT_CLI_STATE` epoch before git started.
    direct_cli_epoch: u64,
}

/// Pure lexical path normalization used as a fallback when [`crate::orchestrator::git_run::realpath`]
/// cannot resolve a non-existent path: strips Windows `\\?\` / `\\?\UNC\` prefixes, resolves `.`
/// and `..` components, and drops trailing separators.
fn lexical_normalize(path: &Path) -> PathBuf {
    let raw = path.to_string_lossy();
    #[cfg(windows)]
    let stripped = if let Some(unc) = raw.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{unc}")
    } else if let Some(rest) = raw.strip_prefix(r"\\?\") {
        rest.to_string()
    } else {
        raw.into_owned()
    };
    #[cfg(not(windows))]
    let stripped = raw.into_owned();

    let mut out = PathBuf::new();
    for comp in Path::new(&stripped).components() {
        match comp {
            Component::Prefix(p) => out.push(p.as_os_str()),
            Component::RootDir => out.push(comp.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                if matches!(out.components().next_back(), Some(Component::Normal(_))) {
                    out.pop();
                }
            }
            Component::Normal(s) => out.push(s),
        }
    }
    out
}

/// Resolves `path` to its real on-disk location (following symlinks/junctions, collapsing `..`,
/// expanding Windows 8.3 short names, obtaining real on-disk casing, and stripping `\\?\`).
/// When `path` itself does not exist on disk, resolves the longest existing ancestor via `realpath`
/// and lexically appends the remaining tail; if no ancestor can be resolved, falls back to pure
/// lexical normalization.
fn resolve_for_protection(path: &Path) -> PathBuf {
    if let Ok(real) = crate::orchestrator::git_run::realpath(path) {
        return real;
    }
    let lex = lexical_normalize(path);
    if let Ok(real) = crate::orchestrator::git_run::realpath(&lex) {
        return real;
    }
    let mut tail = Vec::new();
    let mut cursor = lex.as_path();
    while let Some(parent) = cursor.parent() {
        if let Some(name) = cursor.file_name() {
            tail.push(name.to_os_string());
        }
        if let Ok(real_parent) = crate::orchestrator::git_run::realpath(parent) {
            let mut combined = real_parent;
            for part in tail.into_iter().rev() {
                combined.push(part);
            }
            return lexical_normalize(&combined);
        }
        cursor = parent;
    }
    lex
}

fn is_valid_project_id(id: &str, ignores_case: bool) -> bool {
    id.len() == 12
        && if ignores_case {
            id.bytes().all(|b| b.is_ascii_hexdigit())
        } else {
            id.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        }
}

fn component_eq(a: Component<'_>, b: Component<'_>, ignores_case: bool) -> bool {
    if !ignores_case {
        return a == b;
    }
    a.as_os_str().to_string_lossy().to_lowercase() == b.as_os_str().to_string_lossy().to_lowercase()
}

/// Core matching logic for [`copy_to_protect`] after both paths have been resolved:
/// returns the lowercase 12-hex project id whenever `resolved_cwd` is at or under
/// `<resolved_data_dir>/local/<12-hex-id>`.
pub(crate) fn match_copy_under_data_dir(resolved_data_dir: &Path, resolved_cwd: &Path, ignores_case: bool) -> Option<String> {
    let data_comps: Vec<Component<'_>> = resolved_data_dir.components().collect();
    let cwd_comps: Vec<Component<'_>> = resolved_cwd.components().collect();
    // Need at least `<data_dir> / local / <12-hex-id>`.
    if cwd_comps.len() < data_comps.len() + 2 {
        return None;
    }
    for (dc, cc) in data_comps.iter().zip(cwd_comps.iter()) {
        if !component_eq(*dc, *cc, ignores_case) {
            return None;
        }
    }
    let Component::Normal(local_seg) = cwd_comps[data_comps.len()] else {
        return None;
    };
    let local_str = local_seg.to_str()?;
    let local_matches = if ignores_case { local_str.eq_ignore_ascii_case("local") } else { local_str == "local" };
    if !local_matches {
        return None;
    }
    let Component::Normal(id_seg) = cwd_comps[data_comps.len() + 1] else {
        return None;
    };
    let id_str = id_seg.to_str()?;
    if !is_valid_project_id(id_str, ignores_case) {
        return None;
    }
    Some(if ignores_case { id_str.to_ascii_lowercase() } else { id_str.to_string() })
}

/// **Wide** recognition for the **protection** direction ([`hold_direct_cli`] / [`hold_direct_cli_in`]).
///
/// **Opposite direction from [`mirror_base`] — NEVER merge them into one function:**
/// - [`mirror_base`] is deliberately **narrow** (zero disk I/O, exact `<data>/local/<id>/mirror`,
///   exact case, must be in `REGISTERED_COPIES`) because it gates orphan lock recognition and
///   cleanup: a false negative only skips one cleanup (safe), while a false positive could touch a
///   wrong directory (dangerous).
/// - `copy_to_protect` is deliberately **wide** (touches disk via `realpath` to resolve symlinks,
///   junctions, `..`, Windows `\\?\`, 8.3 short names, and real casing; falls back to lexical
///   normalization if the path does not exist; uses `volume_ignores_case` on case-insensitive
///   volumes; matches any depth at or under `<data_dir>/local/<12-hex-id>/`; does NOT require
///   `REGISTERED_COPIES`) because it gates whether a supervisor CLI must acquire `<id>.cli.lock`
///   before starting: a false negative lets a CLI start lockless (dangerous, violates Invariant 甲),
///   while a false positive only takes an extra harmless shared `.cli.lock` (safe).
pub(crate) fn copy_to_protect(data_dir: &Path, cwd: &Path) -> Option<(PathBuf, String)> {
    let resolved_data_dir = resolve_for_protection(data_dir);
    let resolved_cwd = resolve_for_protection(cwd);
    let ignores_case = super::writeback::volume_ignores_case(&resolved_data_dir);
    let id = match_copy_under_data_dir(&resolved_data_dir, &resolved_cwd, ignores_case)?;
    Some((resolved_data_dir, id))
}

/// Pure in-memory **narrow** check (zero disk I/O) for orphan lock recognition & cleanup ONLY
/// (Invariant 乙 — opposite direction from [`copy_to_protect`], NEVER relax or merge):
/// returns `Some(base)` ONLY when `repo` has the exact `<data_dir>/local/<12-hex-id>/mirror` layout
/// AND `<data_dir>` is a known data directory of this kernel AND `<12-hex-id>` is a registered
/// project in `local_projects`.
/// Path shape alone is NEVER treated as proof — it only serves as a fast zero-lock reject.
/// User Git repositories (even matching the shape), unregistered folders under `data_dir`, member
/// worktrees, staging folders (`mirror.partial-*`), and `.git` subdirectories return `None`
/// without touching disk.
pub(crate) fn mirror_base(repo: &Path) -> Option<PathBuf> {
    if repo.file_name().and_then(|n| n.to_str()) != Some(MIRROR_DIR) {
        return None;
    }
    let base = repo.parent()?;
    let id = base.file_name()?.to_str()?;
    let valid_id = id.len() == 12 && id.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
    if !valid_id {
        return None;
    }
    let local_dir = base.parent()?;
    if local_dir.file_name().and_then(|n| n.to_str()) != Some("local") {
        return None;
    }
    let data_dir = local_dir.parent()?;
    let key = path_key(data_dir);
    let registered = REGISTERED_COPIES.lock().unwrap_or_else(|p| p.into_inner()).get(&key).is_some_and(|ids| ids.contains(id));
    if !registered {
        return None;
    }
    Some(base.to_path_buf())
}

/// Verifies `base`, `repo`, and `repo/.git` are all real in-place directories (no links/junctions).
fn stands_copy(base: &Path, repo: &Path) -> Option<PathBuf> {
    let git_dir = repo.join(".git");
    if matches!(files::stands(base), Ok(true)) && matches!(files::stands(repo), Ok(true)) && matches!(files::stands(&git_dir), Ok(true)) {
        Some(git_dir)
    } else {
        None
    }
}

/// Verifies `git_dir` contains a directory entry whose name equals `name` byte-for-byte.
/// On Windows NTFS this prevents case aliases (`INDEX.lock`) and ADS names (`index.lock:x.lock`)
/// from ever matching `"index.lock"`.
fn has_exact_entry(git_dir: &Path, name: &str) -> io::Result<bool> {
    let expected = OsStr::new(name);
    for entry in fs::read_dir(git_dir)? {
        let entry = entry?;
        if entry.file_name() == expected {
            return Ok(true);
        }
    }
    Ok(false)
}

enum ReadIdError {
    /// Not a regular non-symlink file, or exceeds `MAX_HASH_BYTES` (record is invalid).
    Invalid,
    /// Transient I/O or unsupported-volume error while reading identity (keep record on cleanup).
    Io,
}

/// Reads the full identity directly from an already-opened regular file handle.
fn read_identity_from_file(repo: &Path, file: &mut fs::File) -> Result<LockIdentity, ReadIdError> {
    #[cfg(test)]
    if test_no_file_id::is_forced(repo) {
        return Err(ReadIdError::Io);
    }
    #[cfg(not(test))]
    let _ = repo;
    let meta = file.metadata().map_err(|_| ReadIdError::Io)?;
    if !meta.is_file() || meta.file_type().is_symlink() {
        return Err(ReadIdError::Invalid);
    }
    let len = meta.len();
    if len > MAX_HASH_BYTES {
        return Err(ReadIdError::Invalid);
    }
    let nanos = |time: io::Result<std::time::SystemTime>| -> Option<String> {
        time.ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map(|d| d.as_nanos().to_string())
    };
    let modified_ns = nanos(meta.modified()).ok_or(ReadIdError::Io)?;
    let created_ns = nanos(meta.created());
    let file_id = contain::volume::file_identity_of(file).map_err(|_| ReadIdError::Io)?;
    file.rewind().map_err(|_| ReadIdError::Io)?;
    let mut buf = Vec::with_capacity(len as usize);
    let read = file.take(MAX_HASH_BYTES + 1).read_to_end(&mut buf).map_err(|_| ReadIdError::Io)?;
    if read as u64 != len {
        return Err(ReadIdError::Io);
    }
    let sha256 = util::hex(&Sha256::digest(&buf));
    Ok(LockIdentity { len, modified_ns, created_ns, file_id, sha256 })
}

/// Single pre-git hook called from `worktree.rs`:
/// - For non-internal-copy paths: pure path check only (zero disk I/O), returns `None`.
/// - For internal copies: clears any proven-orphan lock first (only when holding cross-process
///   exclusive control), then records whether each allowed lock name exists before git starts
///   together with the current exclusive-lock generation.
pub(crate) fn prepare_before_git(repo: &Path) -> Option<PreExisting> {
    let base = mirror_base(repo)?;
    clear_orphan_locks_in(&base, repo);
    let control = exclusive_control_gen(&base);
    let (exclusive_gen, direct_cli_epoch) = match control {
        Some((token, epoch)) => (Some(token), epoch),
        None => (None, 0),
    };
    let Some(git_dir) = stands_copy(&base, repo) else {
        return Some(PreExisting { present: [true; ALLOWED_ORPHAN_LOCKS.len()], exclusive_gen, direct_cli_epoch });
    };
    let mut present = [false; ALLOWED_ORPHAN_LOCKS.len()];
    for (slot, spec) in present.iter_mut().zip(ALLOWED_ORPHAN_LOCKS) {
        let lock_path = git_dir.join(spec.name);
        *slot = match fs::symlink_metadata(&lock_path) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => false,
            // Present or unreadable -> treat as pre-existing so we never claim it.
            _ => true,
        };
    }
    Some(PreExisting { present, exclusive_gen, direct_cli_epoch })
}

/// Clears any proven-orphan lock in `repo` (safe to call anywhere; needs no work lock).
#[cfg(test)]
pub(crate) fn clear_orphan_locks(repo: &Path) {
    if let Some(base) = mirror_base(repo) {
        clear_orphan_locks_in(&base, repo);
    }
}

enum ClearOutcome {
    /// Lock verified and removed, or already absent -> record can be dropped.
    Cleared,
    /// Identity mismatch, symlink, or non-regular/oversized file -> lock untouched, drop record.
    Invalidated,
    /// Open failed, sharing violation, or I/O error -> lock untouched, KEEP record for retry.
    KeepRecord,
}

fn clear_orphan_locks_in(base: &Path, repo: &Path) {
    // Fast path when no record file exists: single `symlink_metadata` stat.
    let record_path = base.join(FILE);
    match fs::symlink_metadata(&record_path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return,
        Ok(meta) if meta.is_file() && !meta.file_type().is_symlink() => {}
        _ => return,
    }

    // Require cross-process exclusive project lock and no active tool-enabled supervisor CLI.
    // Without it, leave both the lock file and the record untouched so the next write operation
    // under `work::Turn` can safely verify and clear (or invalidate) the record.
    if exclusive_control_gen(base).is_none() {
        return;
    }

    let Some(git_dir) = stands_copy(base, repo) else {
        return;
    };

    let _turn = RECORD_TURN.lock().unwrap_or_else(|p| p.into_inner());
    let expected_mirror = registry::normalize(repo).to_string_lossy().into_owned();
    let Some(records) = read_and_validate_records(base, &expected_mirror) else {
        // Malformed, oversized, unknown fields, disallowed lock name, or wrong mirror -> invalidate whole file.
        invalidate_record_file(base);
        return;
    };

    let mut keep_record = false;
    for record in &records.locks {
        // Never turn `record.lock_name` into a path: find the exact constant-table entry instead.
        let Some(spec) = ALLOWED_ORPHAN_LOCKS.iter().find(|s| s.name == record.lock_name) else {
            continue;
        };
        match has_exact_entry(&git_dir, spec.name) {
            Ok(false) => continue,
            Ok(true) => {}
            Err(_) => {
                keep_record = true;
                continue;
            }
        }
        let lock_path = git_dir.join(spec.name);
        match verify_and_remove_open_handle(repo, &lock_path, &record.identity) {
            ClearOutcome::Cleared => {
                logging::info(
                    "LOCAL",
                    "已清理上次被结束的 git 留在内部副本里的孤儿锁文件",
                    json!({ "lock": lock_path.to_string_lossy(), "killedAt": record.killed_at_ms }),
                );
            }
            ClearOutcome::Invalidated => {}
            ClearOutcome::KeepRecord => {
                keep_record = true;
            }
        }
    }

    if !keep_record {
        invalidate_record_file(base);
    }
}

/// Opens `lock_path` first, verifies its full identity directly on the opened handle, and removes
/// it only if every field matches.
fn verify_and_remove_open_handle(repo: &Path, lock_path: &Path, expected: &LockIdentity) -> ClearOutcome {
    #[cfg(windows)]
    {
        // `contain::volume::hold` opens with `GENERIC_READ | DELETE`, `FILE_SHARE_READ` (no write
        // or delete sharing), and `FILE_FLAG_OPEN_REPARSE_POINT`, and checks regular non-symlink.
        let mut held = match contain::volume::hold(lock_path) {
            Ok(Some(held)) => held,
            Ok(None) => return ClearOutcome::KeepRecord,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return ClearOutcome::Cleared,
            Err(e) if e.kind() == io::ErrorKind::InvalidInput => return ClearOutcome::Invalidated,
            Err(_) => return ClearOutcome::KeepRecord,
        };
        let Ok((file, _)) = held.content() else {
            return ClearOutcome::KeepRecord;
        };
        let current = match read_identity_from_file(repo, file) {
            Ok(id) => id,
            Err(ReadIdError::Invalid) => return ClearOutcome::Invalidated,
            Err(ReadIdError::Io) => return ClearOutcome::KeepRecord,
        };
        if &current != expected {
            return ClearOutcome::Invalidated;
        }
        // Delete via the exact same handle we just verified — zero path-level TOCTOU window.
        match held.remove() {
            Ok(()) => ClearOutcome::Cleared,
            Err(e) if e.kind() == io::ErrorKind::NotFound => ClearOutcome::Cleared,
            Err(_) => ClearOutcome::KeepRecord,
        }
    }
    #[cfg(unix)]
    {
        // POSIX has no unlink-by-fd syscall. We open with `O_NOFOLLOW | O_NONBLOCK`, read and
        // verify the full identity (including dev/ino/ctime/btime/len/mtime/sha256) directly on
        // the opened fd, and only then unlink the directory entry. A theoretical race remains
        // between verification on the fd and `fs::remove_file(lock_path)`.
        let mut file = match contain::volume::open_exclusive_read(lock_path) {
            Ok(file) => file,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return ClearOutcome::Cleared,
            Err(e) if e.kind() == io::ErrorKind::InvalidInput || e.raw_os_error() == Some(nix::libc::ELOOP) => {
                return ClearOutcome::Invalidated;
            }
            Err(_) => return ClearOutcome::KeepRecord,
        };
        let current = match read_identity_from_file(repo, &mut file) {
            Ok(id) => id,
            Err(ReadIdError::Invalid) => return ClearOutcome::Invalidated,
            Err(ReadIdError::Io) => return ClearOutcome::KeepRecord,
        };
        if &current != expected {
            return ClearOutcome::Invalidated;
        }
        match fs::remove_file(lock_path) {
            Ok(()) => ClearOutcome::Cleared,
            Err(e) if e.kind() == io::ErrorKind::NotFound => ClearOutcome::Cleared,
            Err(_) => ClearOutcome::KeepRecord,
        }
    }
}

/// Called from `worktree.rs` at the instant a git command in `repo` finishes and its
/// `ActiveGitGuard` has already been dropped.
/// - If `tree_confirmed_empty` is `false` (regardless of whether git exited normally, timed out,
///   or was stopped), permanently taints this copy for the rest of this kernel run so no lock on
///   it will ever be recognized as orphan.
/// - Otherwise, if `killed` (`timed_out || stopped`), records an orphan lock ONLY when all
///   conditions A1-A7 have affirmative evidence and this copy is untainted.
pub(crate) fn record_orphan_after_kill(repo: &Path, killed: bool, tree_confirmed_empty: bool, pre_existing: &PreExisting) {
    // A2 (fast in-memory ownership & registration check).
    let Some(base) = mirror_base(repo) else { return };
    let base_key = path_key(&base);
    // A3 + monotonic per-copy history: any unconfirmed tree permanently disables recognition on
    // this copy for the rest of this kernel run.
    if !tree_confirmed_empty {
        UNCONFIRMED_TREES.lock().unwrap_or_else(|p| p.into_inner()).insert(base_key);
        return;
    }
    if !killed {
        return;
    }
    if UNCONFIRMED_TREES.lock().unwrap_or_else(|p| p.into_inner()).contains(&base_key) {
        return;
    }
    // Cross-process exclusivity: this process must have continuously held the exact same
    // exclusive `<project>.lock` (`work::Turn`) from before git started through recognition,
    // with no tool-enabled supervisor CLI (`direct.rs`) active or run in between.
    let Some(gen_before) = pre_existing.exclusive_gen else {
        return;
    };
    if exclusive_control_gen(&base) != Some((gen_before, pre_existing.direct_cli_epoch)) {
        return;
    }
    // A2 (on-disk in-place directory check, no links).
    let Some(git_dir) = stands_copy(&base, repo) else { return };
    // A5: no other git of this process is running on this copy.
    if worktree::active_git_on(repo) > 0 {
        return;
    }

    let mirror_path = registry::normalize(repo).to_string_lossy().into_owned();
    let killed_at_ms = util::now_ms();
    let mut newly_recorded = Vec::new();

    for (was_present, spec) in pre_existing.present.iter().zip(ALLOWED_ORPHAN_LOCKS) {
        // A4: directory entry must NOT have existed before our git started.
        if *was_present {
            continue;
        }
        if !matches!(has_exact_entry(&git_dir, spec.name), Ok(true)) {
            continue;
        }
        let lock_path = git_dir.join(spec.name);
        // A7 (Windows): open with `share_mode(0)` (no process has it open at all) and no-follow.
        // A6: read full identity (with mandatory `file_id`) directly from the opened handle.
        let Ok(mut file) = contain::volume::open_exclusive_read(&lock_path) else {
            continue;
        };
        let Ok(identity) = read_identity_from_file(repo, &mut file) else {
            continue;
        };
        #[cfg(test)]
        test_between_active_checks::run_hook(repo);
        // Re-check A5 and cross-process exclusivity while still holding the handle.
        if worktree::active_git_on(repo) > 0 || exclusive_control_gen(&base) != Some((gen_before, pre_existing.direct_cli_epoch)) {
            return;
        }
        newly_recorded.push(KilledLockRecord {
            lock_name: spec.name.to_string(),
            mirror_path: mirror_path.clone(),
            killed_at_ms,
            identity,
        });
    }

    if newly_recorded.is_empty() {
        return;
    }

    let _turn = RECORD_TURN.lock().unwrap_or_else(|p| p.into_inner());
    let file = RecordFile { locks: newly_recorded };
    if let Err(error) = write_records(&base, &file) {
        logging::warn("LOCAL", "没能记下被结束的 git 留下的孤儿锁文件", json!({ "error": error.to_string() }));
        return;
    }
    let names: Vec<&str> = file.locks.iter().map(|r| r.lock_name.as_str()).collect();
    logging::warn(
        "LOCAL",
        "git 超时或中断且进程树已确认清空，记下了它留在内部副本里的孤儿锁文件",
        json!({ "mirror": mirror_path, "locks": names }),
    );
}

/// Reads and strictly validates `<base>/killed-git-locks.json`.
/// Checks file size BEFORE reading; any size overflow, parse error, unknown field, disallowed
/// lock name, duplicate lock name, or mismatched mirror path returns `None` (whole file invalid).
fn read_and_validate_records(base: &Path, expected_mirror: &str) -> Option<RecordFile> {
    let path = base.join(FILE);
    let meta = fs::symlink_metadata(&path).ok()?;
    if !meta.is_file() || meta.file_type().is_symlink() || meta.len() > MAX_RECORD_BYTES {
        return None;
    }
    let file = fs::File::open(&path).ok()?;
    let mut bytes = Vec::with_capacity(meta.len() as usize);
    let read = file.take(MAX_RECORD_BYTES + 1).read_to_end(&mut bytes).ok()?;
    if read as u64 > MAX_RECORD_BYTES {
        return None;
    }
    let parsed: RecordFile = serde_json::from_slice(&bytes).ok()?;
    if parsed.locks.is_empty() || parsed.locks.len() > ALLOWED_ORPHAN_LOCKS.len() {
        return None;
    }
    let mut seen = HashSet::with_capacity(parsed.locks.len());
    for rec in &parsed.locks {
        if !ALLOWED_ORPHAN_LOCKS.iter().any(|spec| spec.name == rec.lock_name) {
            return None;
        }
        // Defense-in-depth for when `ALLOWED_ORPHAN_LOCKS` grows beyond 1 entry: rejects duplicate
        // lock names in the same record file (currently unreachable while `ALLOWED_ORPHAN_LOCKS`
        // has only 1 entry because `parsed.locks.len() > ALLOWED_ORPHAN_LOCKS.len()` rejects >1 first).
        if !seen.insert(rec.lock_name.as_str()) {
            return None;
        }
        if rec.mirror_path != expected_mirror {
            return None;
        }
        if rec.identity.file_id.is_empty() || rec.identity.modified_ns.is_empty() || rec.identity.sha256.is_empty() {
            return None;
        }
    }
    Some(parsed)
}

fn invalidate_record_file(base: &Path) {
    let path = base.join(FILE);
    if let Ok(meta) = fs::symlink_metadata(&path)
        && meta.is_file()
        && !meta.file_type().is_symlink()
    {
        let _ = fs::remove_file(&path);
    }
}

fn write_records(base: &Path, records: &RecordFile) -> io::Result<()> {
    let path = base.join(FILE);
    let data = serde_json::to_vec_pretty(records)?;
    if data.len() as u64 > MAX_RECORD_BYTES {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "record exceeds MAX_RECORD_BYTES"));
    }
    let (tmp, mut out) = fsutil::create_new_temp_file(base, FILE)?;
    let write_result = io::Write::write_all(&mut out, &data).and_then(|()| out.sync_all());
    drop(out);
    if let Err(error) = write_result {
        let _ = fs::remove_file(&tmp);
        return Err(error);
    }
    if let Err(error) = fs::rename(&tmp, &path) {
        let _ = fs::remove_file(&tmp);
        return Err(error);
    }
    Ok(())
}

/// Extracts every lock file path explicitly named by git in its standard lock-error sentences, in
/// order of appearance. Never guesses or falls back to scanning `.git`.
fn extract_named_locks(stderr: &str) -> Vec<&str> {
    let mut out = Vec::new();
    for line in stderr.lines() {
        let trimmed = line.trim();
        let lower = trimmed.to_ascii_lowercase();
        // `fatal: Unable to create '<path>': File exists.`
        // `error: cannot lock ref '...': Unable to create '<path>': File exists.`
        if let Some(idx) = lower.find("unable to create '") {
            let rest = &trimmed[idx + "unable to create '".len()..];
            if let Some(end) = rest.find('\'') {
                let candidate = &rest[..end];
                if candidate.ends_with(".lock") {
                    out.push(candidate);
                    continue;
                }
            }
        }
        // zh_CN locale: `无法创建 '<path>'：文件已存在`
        if let Some(idx) = trimmed.find("无法创建 '") {
            let rest = &trimmed[idx + "无法创建 '".len()..];
            if let Some(end) = rest.find('\'') {
                let candidate = &rest[..end];
                if candidate.ends_with(".lock") {
                    out.push(candidate);
                    continue;
                }
            }
        }
        // `error: could not lock config file <path>: File exists`
        if let Some(idx) = lower.find("could not lock config file ") {
            let rest = &trimmed[idx + "could not lock config file ".len()..];
            let candidate = rest.split(": ").next().unwrap_or(rest).trim();
            if candidate.ends_with(".lock") {
                out.push(candidate);
                continue;
            }
        }
        // zh_CN locale: `无法锁定配置文件 <path>：...`
        if let Some(idx) = trimmed.find("无法锁定配置文件 ") {
            let rest = &trimmed[idx + "无法锁定配置文件 ".len()..];
            let candidate = rest.split(": ").next().unwrap_or(rest).split('：').next().unwrap_or(rest).trim();
            if candidate.ends_with(".lock") {
                out.push(candidate);
            }
        }
    }
    out
}

/// Truthfully explains a git lock error ONLY when git explicitly named a lock file path, that path
/// has no `..` traversal, resolves (with links resolved, no fallback) strictly inside this internal
/// copy's `.git` directory, and is an existing plain regular file (not a directory or symlink).
/// When stderr names multiple lock paths, checks them in order and returns the first that passes
/// every check; returns `None` only if none passes.
/// Never guesses or picks another lock; never claims "we left it"; never points outside `.git`.
pub(super) fn explain_lock_error(mirror: &Path, stderr: &str) -> Option<String> {
    let base = mirror_base(mirror)?;
    let candidates = extract_named_locks(stderr);
    if candidates.is_empty() {
        return None;
    }
    let git_dir = stands_copy(&base, mirror)?;
    let norm_git = crate::orchestrator::git_run::realpath(&git_dir).ok()?;
    for raw in candidates {
        let candidate = Path::new(raw);
        if candidate.components().any(|c| matches!(c, Component::ParentDir)) {
            continue;
        }
        let resolved = if candidate.is_absolute() { candidate.to_path_buf() } else { mirror.join(candidate) };
        let Ok(meta) = fs::symlink_metadata(&resolved) else {
            continue;
        };
        if !meta.is_file() || meta.file_type().is_symlink() {
            continue;
        }
        let Ok(real_lock) = crate::orchestrator::git_run::realpath(&resolved) else {
            continue;
        };
        if !real_lock.starts_with(&norm_git) || real_lock == norm_git {
            continue;
        }
        let folder = real_lock.parent().unwrap_or(&norm_git);
        return Some(format!(
            "程序里保存的那一份里有 git 锁文件：{}（在文件夹 {} 里），程序无法确认它的来源，所以没有自动删除。可能有别的程序正在用它；如果确定没有别的程序在用，可以手动删掉这个锁文件后再重试。",
            said::name(&real_lock.to_string_lossy()),
            said::name(&folder.to_string_lossy()),
        ));
    }
    None
}

/// Test-only seam to simulate a volume where `file_id` cannot be obtained (e.g. FAT32 / exFAT).
#[cfg(test)]
pub(crate) mod test_no_file_id {
    use std::collections::HashSet;
    use std::path::{Path, PathBuf};
    use std::sync::{LazyLock, Mutex};

    use crate::local::registry;

    static FORCED: LazyLock<Mutex<HashSet<PathBuf>>> = LazyLock::new(Mutex::default);

    pub(crate) struct Guard(PathBuf);

    impl Drop for Guard {
        fn drop(&mut self) {
            FORCED.lock().unwrap_or_else(|p| p.into_inner()).remove(&self.0);
        }
    }

    pub(crate) fn force_for(repo: &Path) -> Guard {
        let key = registry::normalize(repo);
        FORCED.lock().unwrap_or_else(|p| p.into_inner()).insert(key.clone());
        Guard(key)
    }

    pub(super) fn is_forced(repo: &Path) -> bool {
        let key = registry::normalize(repo);
        FORCED.lock().unwrap_or_else(|p| p.into_inner()).contains(&key)
    }
}

/// Test-only seam that invokes a one-shot hook inside `record_orphan_after_kill` between the first
/// `active_git_on` check and the second `active_git_on` re-check (AM10).
#[cfg(test)]
pub(crate) mod test_between_active_checks {
    use std::collections::HashMap;
    use std::path::{Path, PathBuf};
    use std::sync::{LazyLock, Mutex};

    use crate::local::registry;

    type Hook = Box<dyn FnOnce() + Send>;
    static HOOKS: LazyLock<Mutex<HashMap<PathBuf, Hook>>> = LazyLock::new(Mutex::default);

    pub(crate) struct Guard(PathBuf);

    impl Drop for Guard {
        fn drop(&mut self) {
            HOOKS.lock().unwrap_or_else(|p| p.into_inner()).remove(&self.0);
        }
    }

    pub(crate) fn arm(repo: &Path, hook: impl FnOnce() + Send + 'static) -> Guard {
        let key = registry::normalize(repo);
        HOOKS.lock().unwrap_or_else(|p| p.into_inner()).insert(key.clone(), Box::new(hook));
        Guard(key)
    }

    pub(super) fn run_hook(repo: &Path) {
        let key = registry::normalize(repo);
        let hook = HOOKS.lock().unwrap_or_else(|p| p.into_inner()).remove(&key);
        if let Some(hook) = hook {
            hook();
        }
    }
}
