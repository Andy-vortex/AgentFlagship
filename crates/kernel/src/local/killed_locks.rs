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
//!    2. Internal copy only: `repo` must match `<data_dir>/local/<12-hex-id>/mirror` (pure path
//!       check with zero disk I/O for everything else) and stand in place with no links. User Git
//!       repositories are never touched.
//!    3. Tree confirmed empty: git ended by timeout or stop (`timed_out || stopped`) AND the
//!       process layer affirmatively reported `tree_confirmed_empty == true` (non-degraded
//!       containment, `wait_empty` succeeded, teardown confirmed).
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
//!    3. Any mismatch, non-regular file, link, open failure, or sharing violation leaves the file
//!       untouched and invalidates the record.

use std::collections::HashSet;
use std::ffi::OsStr;
use std::fs;
use std::io::{self, Read, Seek};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::UNIX_EPOCH;

use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};

use super::mirror::MIRROR_DIR;
use super::{files, registry, said};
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
/// confirmed absent) before git started.
#[derive(Debug, Clone)]
pub(crate) struct PreExisting {
    present: [bool; ALLOWED_ORPHAN_LOCKS.len()],
}

/// Pure path check (zero disk I/O): returns `Some(base)` only when `repo` has the exact layout
/// `<data_dir>/local/<12-hex-id>/mirror` of an internal copy's main work tree.
/// User Git repositories, member worktrees, staging folders (`mirror.partial-*`), and `.git`
/// subdirectories return `None` without touching disk.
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
    local_dir.parent()?;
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

/// Reads the full identity directly from an already-opened regular file handle.
fn read_identity_from_file(repo: &Path, file: &mut fs::File) -> io::Result<LockIdentity> {
    #[cfg(test)]
    if test_no_file_id::is_forced(repo) {
        return Err(io::Error::new(io::ErrorKind::Unsupported, "simulated missing file_id"));
    }
    #[cfg(not(test))]
    let _ = repo;
    let meta = file.metadata()?;
    if !meta.is_file() || meta.file_type().is_symlink() {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "not a regular file"));
    }
    let len = meta.len();
    if len > MAX_HASH_BYTES {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "lock file exceeds hash limit"));
    }
    let nanos = |time: io::Result<std::time::SystemTime>| -> Option<String> {
        time.ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map(|d| d.as_nanos().to_string())
    };
    let modified_ns = nanos(meta.modified()).ok_or_else(|| io::Error::new(io::ErrorKind::Unsupported, "missing modified time"))?;
    let created_ns = nanos(meta.created());
    let file_id = contain::volume::file_identity_of(file)?;
    file.rewind()?;
    let mut buf = Vec::with_capacity(len as usize);
    let read = file.take(MAX_HASH_BYTES + 1).read_to_end(&mut buf)?;
    if read as u64 != len {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "lock file size changed while reading"));
    }
    let sha256 = util::hex(&Sha256::digest(&buf));
    Ok(LockIdentity { len, modified_ns, created_ns, file_id, sha256 })
}

/// Single pre-git hook called from `worktree.rs`:
/// - For non-internal-copy paths: pure path check only (zero disk I/O), returns `None`.
/// - For internal copies: clears any proven-orphan lock first, then records whether each allowed
///   lock name exists before git starts.
pub(crate) fn prepare_before_git(repo: &Path) -> Option<PreExisting> {
    let base = mirror_base(repo)?;
    clear_orphan_locks_in(&base, repo);
    let Some(git_dir) = stands_copy(&base, repo) else {
        return Some(PreExisting { present: [true; ALLOWED_ORPHAN_LOCKS.len()] });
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
    Some(PreExisting { present })
}

/// Clears any proven-orphan lock in `repo` (safe to call anywhere; needs no work lock).
#[cfg(test)]
pub(crate) fn clear_orphan_locks(repo: &Path) {
    if let Some(base) = mirror_base(repo) {
        clear_orphan_locks_in(&base, repo);
    }
}

fn clear_orphan_locks_in(base: &Path, repo: &Path) {
    // Fast path when no record file exists: single `symlink_metadata` stat.
    let record_path = base.join(FILE);
    match fs::symlink_metadata(&record_path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return,
        Ok(meta) if meta.is_file() && !meta.file_type().is_symlink() => {}
        _ => return,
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

    let mut all_handled = true;
    for record in &records.locks {
        // Never turn `record.lock_name` into a path: find the exact constant-table entry instead.
        let Some(spec) = ALLOWED_ORPHAN_LOCKS.iter().find(|s| s.name == record.lock_name) else {
            all_handled = false;
            continue;
        };
        match has_exact_entry(&git_dir, spec.name) {
            Ok(false) => {
                // Already gone; record will be invalidated below.
                continue;
            }
            Ok(true) => {}
            Err(_) => {
                all_handled = false;
                continue;
            }
        }
        let lock_path = git_dir.join(spec.name);
        match verify_and_remove_open_handle(repo, &lock_path, &record.identity) {
            Ok(()) => {
                logging::info(
                    "LOCAL",
                    "已清理上次被结束的 git 留在内部副本里的孤儿锁文件",
                    json!({ "lock": lock_path.to_string_lossy(), "killedAt": record.killed_at_ms }),
                );
            }
            Err(_) => {
                // Mismatch, open by someone else, or not a regular file: do NOT remove, invalidate record.
                all_handled = false;
            }
        }
    }

    // Whether the orphan lock was removed, already absent, or failed verification (replaced / in use),
    // the old record is no longer valid and is dropped.
    let _ = all_handled;
    invalidate_record_file(base);
}

/// Opens `lock_path` first, verifies its full identity directly on the opened handle, and removes
/// it only if every field matches.
fn verify_and_remove_open_handle(repo: &Path, lock_path: &Path, expected: &LockIdentity) -> io::Result<()> {
    #[cfg(windows)]
    {
        // `contain::volume::hold` opens with `GENERIC_READ | DELETE`, `FILE_SHARE_READ` (no write
        // or delete sharing), and `FILE_FLAG_OPEN_REPARSE_POINT`, and checks regular non-symlink.
        let mut held = contain::volume::hold(lock_path)?.ok_or_else(|| io::Error::new(io::ErrorKind::Unsupported, "hold unavailable"))?;
        let (file, _) = held.content()?;
        let current = read_identity_from_file(repo, file)?;
        if &current != expected {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "lock identity mismatch"));
        }
        // Delete via the exact same handle we just verified — zero path-level TOCTOU window.
        held.remove()
    }
    #[cfg(unix)]
    {
        // POSIX has no unlink-by-fd syscall. We open with `O_NOFOLLOW | O_NONBLOCK`, read and
        // verify the full identity (including dev/ino/ctime/btime/len/mtime/sha256) directly on
        // the opened fd, and only then unlink the directory entry. A theoretical race remains
        // between verification on the fd and `fs::remove_file(lock_path)`.
        let mut file = contain::volume::open_exclusive_read(lock_path)?;
        let current = read_identity_from_file(repo, &mut file)?;
        if &current != expected {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "lock identity mismatch"));
        }
        fs::remove_file(lock_path)
    }
}

/// Called from `worktree.rs` at the instant a git command in `repo` ended by timeout or stop and
/// its `ActiveGitGuard` has already been dropped.
/// Records an orphan lock ONLY when all conditions A1-A7 have affirmative evidence.
pub(crate) fn record_orphan_after_kill(repo: &Path, tree_confirmed_empty: bool, pre_existing: &PreExisting) {
    // A3: process layer must affirmatively confirm the whole process tree is empty.
    if !tree_confirmed_empty {
        return;
    }
    // A2: internal copy main work tree only, standing in place with no links.
    let Some(base) = mirror_base(repo) else { return };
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
        // Re-check A5 while still holding the handle.
        if worktree::active_git_on(repo) > 0 {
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

/// Extracts the lock file path explicitly named by git in its standard lock-error sentences.
/// Never guesses or falls back to scanning `.git`.
fn extract_named_lock(stderr: &str) -> Option<&str> {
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
                    return Some(candidate);
                }
            }
        }
        // zh_CN locale: `无法创建 '<path>'：文件已存在`
        if let Some(idx) = trimmed.find("无法创建 '") {
            let rest = &trimmed[idx + "无法创建 '".len()..];
            if let Some(end) = rest.find('\'') {
                let candidate = &rest[..end];
                if candidate.ends_with(".lock") {
                    return Some(candidate);
                }
            }
        }
        // `error: could not lock config file <path>: File exists`
        if let Some(idx) = lower.find("could not lock config file ") {
            let rest = &trimmed[idx + "could not lock config file ".len()..];
            let candidate = rest.split(": ").next().unwrap_or(rest).trim();
            if candidate.ends_with(".lock") {
                return Some(candidate);
            }
        }
        // zh_CN locale: `无法锁定配置文件 <path>：...`
        if let Some(idx) = trimmed.find("无法锁定配置文件 ") {
            let rest = &trimmed[idx + "无法锁定配置文件 ".len()..];
            let candidate = rest.split(": ").next().unwrap_or(rest).split('：').next().unwrap_or(rest).trim();
            if candidate.ends_with(".lock") {
                return Some(candidate);
            }
        }
    }
    None
}

/// Truthfully explains a git lock error ONLY when git explicitly named a lock file path, that path
/// normalizes inside this internal copy's `.git` directory, and the lock file exists right now.
/// Never guesses or picks another lock; never claims "we left it".
pub(super) fn explain_lock_error(mirror: &Path, stderr: &str) -> Option<String> {
    let base = mirror_base(mirror)?;
    let raw = extract_named_lock(stderr)?;
    let git_dir = stands_copy(&base, mirror)?;
    let candidate = Path::new(raw);
    let resolved = if candidate.is_absolute() { candidate.to_path_buf() } else { mirror.join(candidate) };
    let norm_git = registry::normalize(&git_dir);
    let norm_lock = registry::normalize(&resolved);
    if !norm_lock.starts_with(&norm_git) || norm_lock == norm_git {
        return None;
    }
    if fs::symlink_metadata(&norm_lock).is_err() {
        return None;
    }
    let folder = norm_lock.parent().unwrap_or(&norm_git);
    Some(format!(
        "程序里保存的那一份里有 git 锁文件：{}（在文件夹 {} 里），程序无法确认它的来源，所以没有自动删除。可能有别的程序正在用它；如果确定没有别的程序在用，可以手动删掉这个锁文件后再重试。",
        said::name(&norm_lock.to_string_lossy()),
        said::name(&folder.to_string_lossy()),
    ))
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
