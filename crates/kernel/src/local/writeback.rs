//! Safe local-folder write-back engine with pre-write journaling, move-aside-and-verify
//! protocol, no-clobber hard-link placement, full rollback, crash recovery, and undo support.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, OpenOptions};
use std::io;
use std::path::{Component, Path, PathBuf};
#[cfg(test)]
use std::sync::Arc;
use std::time::Duration;

use crate::local::journal::{
    self, Direction, JOURNAL_VERSION, Journal, JournalOp, JournalState, OpKind, OpStatus, Phase, blob_id_file, copy_hashed, sync_dir,
};
use crate::orchestrator::git_run;
use crate::{fsutil, util, workspace_files};

pub(crate) const TMP_PREFIX: &str = ".agentoffice-";
pub(crate) const MODE_FILE: u32 = 0o100644;
pub(crate) const MODE_EXEC: u32 = 0o100755;
pub(crate) const MODE_LINK: u32 = 0o120000;
pub(crate) const MODE_SUBMODULE: u32 = 0o160000;

/// One change to make in the user's folder, as L6 computes it from S0 and the candidate.
#[derive(Clone, Debug)]
pub(crate) struct Change {
    pub path: String,
    pub kind: OpKind,
    pub old_hash: Option<String>,
    pub new_hash: Option<String>,
    pub old_mode: Option<u32>,
    pub new_mode: Option<u32>,
    pub new_source: Option<PathBuf>,
    pub keep_replaced: bool,
}

#[derive(Clone, Debug)]
pub(crate) struct Request {
    pub id: String,
    pub root: PathBuf,
    pub changes: Vec<Change>,
    pub new_dirs: BTreeSet<String>,
    pub allow_sensitive: BTreeSet<String>,
    pub replaced_dir: Option<PathBuf>,
    pub prune_dirs: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Tuning {
    pub busy_delay: Duration,
    pub busy_retries: u32,
    pub ignore_case: Option<bool>,
}

impl Tuning {
    pub(crate) const DEFAULT: Tuning = Tuning { busy_delay: Duration::from_millis(200), busy_retries: 3, ignore_case: None };
}

#[cfg(test)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CrashPoint {
    AfterJournal,
    AfterStaged(usize),
    AfterMovedAside(usize),
    AfterPlaced(usize),
    InRevert(usize),
    AfterOp(usize),
    BeforeFinish,
    InRollbackAfter(usize),
}

#[cfg(test)]
pub(crate) type PathHook = Arc<dyn Fn(usize, &Path) + Send + Sync>;

#[cfg(test)]
pub(crate) type FailAttemptHook = Arc<dyn Fn(usize, u32) -> Option<io::Error> + Send + Sync>;

#[cfg(test)]
#[derive(Clone, Default)]
pub(crate) struct TestHooks {
    pub crash: Option<CrashPoint>,
    pub before_move_aside: Option<PathHook>,
    pub before_verify: Option<PathHook>,
    pub before_place: Option<PathHook>,
    pub no_hard_links: bool,
    pub fail_attempt: Option<FailAttemptHook>,
}

pub(crate) struct Writer {
    tuning: Tuning,
    #[cfg(test)]
    hooks: TestHooks,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Outcome {
    Applied(UndoRecord),
    Refused(Vec<Refusal>),
    Conflicts(Vec<Conflict>),
    Busy { busy: Vec<String>, not_restored: Vec<String> },
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct UndoRecord {
    pub id: String,
    pub dir: PathBuf,
    pub paths: Vec<String>,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Refusal {
    pub path: String,
    pub reason: RefusalReason,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum RefusalReason {
    UnsafePath,
    Sensitive,
    Link,
    OutsideRoot,
    NotRegularFile,
    SymlinkMode,
    Submodule,
    BadMode,
    CaseCollision(String),
    Duplicate,
    SourceMismatch,
    BadRequest(String),
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Conflict {
    pub path: String,
    pub reason: ConflictReason,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum ConflictReason {
    Changed,
    AlreadyExists,
    Missing,
    ParentMissing(String),
    ParentIsFile(String),
    ReadOnly,
    HardLinked,
    ChangedBeforeRename,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Recovered {
    pub id: String,
    pub forward: bool,
    pub completed: Vec<String>,
    pub restored: Vec<String>,
    pub kept_user: Vec<String>,
    pub not_restored: Vec<String>,
    pub tmp_removed: Vec<String>,
    pub rescued: Vec<String>,
}

#[derive(Debug)]
pub(crate) enum WritebackError {
    Io {
        context: String,
        error: io::Error,
    },
    Journal(String),
    #[cfg(test)]
    InjectedCrash(CrashPoint),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Placed {
    Linked,
    Renamed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TargetClass {
    Old,
    New,
    Other,
}

enum StepResult {
    Done,
    Conflict,
    Busy { putback_failed: bool },
}

struct JournalCtx<'a> {
    jdir: &'a Path,
    real_root: &'a Path,
    journal: &'a mut Journal,
}

#[derive(Default)]
struct RecoverLists {
    completed: Vec<String>,
    restored: Vec<String>,
    kept_user: Vec<String>,
    not_restored: Vec<String>,
    tmp_removed: Vec<String>,
    rescued: Vec<String>,
}

impl Writer {
    pub(crate) fn new() -> Writer {
        Writer {
            tuning: Tuning::DEFAULT,
            #[cfg(test)]
            hooks: TestHooks::default(),
        }
    }

    #[cfg(test)]
    pub(crate) fn with_test_tuning(tuning: Tuning, hooks: TestHooks) -> Writer {
        Writer { tuning, hooks }
    }

    #[cfg(test)]
    fn maybe_crash(&self, point: CrashPoint) -> Result<(), WritebackError> {
        if self.hooks.crash == Some(point) {
            return Err(WritebackError::InjectedCrash(point));
        }
        Ok(())
    }

    #[cfg(test)]
    fn fire_move_aside(&self, op: usize, target: &Path) {
        if let Some(ref f) = self.hooks.before_move_aside {
            f(op, target);
        }
    }

    #[cfg(not(test))]
    fn fire_move_aside(&self, _op: usize, _target: &Path) {}

    #[cfg(test)]
    fn fire_verify(&self, op: usize, old_path: &Path) {
        if let Some(ref f) = self.hooks.before_verify {
            f(op, old_path);
        }
    }

    #[cfg(not(test))]
    fn fire_verify(&self, _op: usize, _old_path: &Path) {}

    #[cfg(test)]
    fn fire_place(&self, op: usize, target: &Path) {
        if let Some(ref f) = self.hooks.before_place {
            f(op, target);
        }
    }

    #[cfg(not(test))]
    fn fire_place(&self, _op: usize, _target: &Path) {}

    #[cfg(test)]
    fn injected_attempt_error(&self, op: usize, attempt: u32) -> Option<io::Error> {
        self.hooks.fail_attempt.as_ref().and_then(|f| f(op, attempt))
    }

    #[cfg(not(test))]
    fn injected_attempt_error(&self, _op: usize, _attempt: u32) -> Option<io::Error> {
        None
    }

    #[cfg(test)]
    fn force_no_hard_links(&self) -> bool {
        self.hooks.no_hard_links
    }

    #[cfg(not(test))]
    fn force_no_hard_links(&self) -> bool {
        false
    }

    fn retry_io_raw<F>(&self, mut action: F) -> io::Result<()>
    where
        F: FnMut() -> io::Result<()>,
    {
        let mut attempt = 0u32;
        loop {
            match action() {
                Ok(()) => return Ok(()),
                Err(err) if is_busy_error(&err) && attempt < self.tuning.busy_retries => {
                    attempt += 1;
                    std::thread::sleep(self.tuning.busy_delay);
                }
                Err(err) => return Err(err),
            }
        }
    }

    fn retry_io<F>(&self, op_idx: usize, mut action: F) -> io::Result<()>
    where
        F: FnMut() -> io::Result<()>,
    {
        let mut attempt = 0u32;
        loop {
            if let Some(err) = self.injected_attempt_error(op_idx, attempt) {
                if is_busy_error(&err) && attempt < self.tuning.busy_retries {
                    attempt += 1;
                    std::thread::sleep(self.tuning.busy_delay);
                    continue;
                }
                return Err(err);
            }
            match action() {
                Ok(()) => return Ok(()),
                Err(err) if is_busy_error(&err) && attempt < self.tuning.busy_retries => {
                    attempt += 1;
                    std::thread::sleep(self.tuning.busy_delay);
                }
                Err(err) => return Err(err),
            }
        }
    }

    /// Put `src` at `dst` without replacing anything already at `dst`: `hard_link(src, dst)`
    /// (atomic; fails with AlreadyExists when `dst` exists). `src` remains in place (`Linked`)
    /// until the caller removes it. Only when the volume cannot make hard links (`links_unsupported`)
    /// does it fall back to renaming `src` to `dst` (`Renamed`) and record `no_clobber = false`.
    fn place_no_clobber(&self, ctx: &mut JournalCtx<'_>, op_idx: usize, src: &Path, dst: &Path) -> Result<Placed, io::Error> {
        let link_res = if self.force_no_hard_links() {
            Err(io::Error::new(io::ErrorKind::Unsupported, "hard links disabled"))
        } else {
            self.retry_io(op_idx, || fs::hard_link(src, dst))
        };
        match link_res {
            Ok(()) => Ok(Placed::Linked),
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => Err(err),
            Err(err) if links_unsupported(&err) => {
                ctx.journal.ops[op_idx].no_clobber = false;
                journal::write(ctx.jdir, ctx.journal)?;
                // Fallback 3/3 of fs::rename in this module: volume does not support hard links.
                self.retry_io(op_idx, || fs::rename(src, dst))?;
                Ok(Placed::Renamed)
            }
            Err(err) => Err(err),
        }
    }

    /// Remove a registered temporary/old file according to the deletion rule:
    /// if its content matches neither old nor new hash, copy it into `rescued/` first.
    /// Returns `Ok(true)` if a file was removed.
    fn remove_registered_file(&self, ctx: &mut JournalCtx<'_>, op_idx: usize, path: &Path) -> Result<bool, WritebackError> {
        let meta = match fs::symlink_metadata(path) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
            Err(e) => return Err(io_err("stat registered file", e)),
            Ok(m) => m,
        };
        if meta.file_type().is_symlink() || !meta.is_file() {
            return Ok(false);
        }
        let hash = blob_id_file(path).map_err(|e| io_err("hash registered file", e))?;
        let op = &ctx.journal.ops[op_idx];
        let is_known = hash.is_some() && (hash == op.old_hash || hash == op.new_hash);
        if !is_known {
            self.rescue_file(ctx, op_idx, path)?;
        }
        self.retry_io_raw(|| fs::remove_file(path)).map_err(|e| io_err("remove registered file", e))?;
        Ok(true)
    }

    /// Copy `path` into `<jdir>/rescued/<k>-<name>` (verifying hash and syncing) and record it.
    fn rescue_file(&self, ctx: &mut JournalCtx<'_>, op_idx: usize, path: &Path) -> Result<String, WritebackError> {
        let rescued_dir = ctx.jdir.join("rescued");
        fsutil::ensure_private_dir(&rescued_dir).map_err(|e| io_err("create rescued dir", e))?;
        let base = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "file".into());
        let mut rel = format!("rescued/{op_idx}-{base}");
        let mut dst = ctx.jdir.join(&rel);
        let mut seq = 1u32;
        while dst.exists() {
            rel = format!("rescued/{op_idx}-{seq}-{base}");
            dst = ctx.jdir.join(&rel);
            seq += 1;
        }
        let (mut src, len) = workspace_files::open_regular(path)
            .ok_or_else(|| io_err("open file to rescue", io::Error::new(io::ErrorKind::InvalidInput, "not regular")))?;
        let copied_hash = copy_hashed(&mut src, len, &dst).map_err(|e| io_err("copy rescued file", e))?;
        let verify_hash = blob_id_file(&dst).map_err(|e| io_err("verify rescued file", e))?;
        if verify_hash.as_deref() != Some(copied_hash.as_str()) {
            return Err(WritebackError::Journal("rescued file hash verification failed".into()));
        }
        sync_dir(&rescued_dir).map_err(|e| io_err("sync rescued dir", e))?;
        ctx.journal.ops[op_idx].rescued.push(rel.clone());
        journal::write(ctx.jdir, ctx.journal).map_err(|e| io_err("write journal after rescue", e))?;
        Ok(rel)
    }

    pub(crate) fn apply(&self, journal_root: &Path, req: &Request) -> Result<Outcome, WritebackError> {
        // Step 0: Pure validation (write nothing, create no journal directory).
        let (real_root, refusals) = self.validate_request(journal_root, req);
        if !refusals.is_empty() {
            return Ok(Outcome::Refused(refusals));
        }
        let real_root = real_root.expect("real_root present when refusals is empty");

        // Step 1: Full comparison + capture pre-images (still do not touch user folder).
        let jdir = journal_root.join(&req.id);
        let pre_dir = jdir.join("pre");
        let new_dir = jdir.join("new");
        fsutil::ensure_private_dir(&pre_dir).map_err(|e| io_err("create pre dir", e))?;
        fsutil::ensure_private_dir(&new_dir).map_err(|e| io_err("create new dir", e))?;

        let replaced_run_dir = req.replaced_dir.as_ref().map(|d| d.join(&req.id));
        let mut conflicts: Vec<Conflict> = Vec::new();
        let mut planned_set: BTreeSet<String> = BTreeSet::new();
        let mut journal_ops: Vec<JournalOp> = Vec::with_capacity(req.changes.len());

        for (idx, ch) in req.changes.iter().enumerate() {
            let mut op_conflict = false;
            for pr in parent_rels(&ch.path) {
                let p = join_rel(&req.root, &pr);
                match fs::symlink_metadata(&p) {
                    Err(e) if e.kind() == io::ErrorKind::NotFound => {
                        if req.new_dirs.contains(&pr) {
                            planned_set.insert(pr);
                        } else {
                            conflicts.push(Conflict { path: ch.path.clone(), reason: ConflictReason::ParentMissing(pr) });
                            op_conflict = true;
                            break;
                        }
                    }
                    Err(e) => {
                        cleanup_stage_dirs(&jdir, replaced_run_dir.as_deref());
                        return Err(io_err("stat parent", e));
                    }
                    Ok(meta) => {
                        if !meta.is_dir() {
                            conflicts.push(Conflict { path: ch.path.clone(), reason: ConflictReason::ParentIsFile(pr) });
                            op_conflict = true;
                            break;
                        }
                    }
                }
            }
            if op_conflict {
                continue;
            }

            let target = join_rel(&req.root, &ch.path);
            let meta_opt = match fs::symlink_metadata(&target) {
                Err(e) if e.kind() == io::ErrorKind::NotFound => None,
                Err(e) => {
                    cleanup_stage_dirs(&jdir, replaced_run_dir.as_deref());
                    return Err(io_err("stat target", e));
                }
                Ok(m) => Some(m),
            };

            let mut pre_rel: Option<String> = None;
            let mut replaced = false;

            match ch.kind {
                OpKind::Add => {
                    if meta_opt.is_some() {
                        conflicts.push(Conflict { path: ch.path.clone(), reason: ConflictReason::AlreadyExists });
                        continue;
                    }
                }
                OpKind::Modify | OpKind::Delete | OpKind::Chmod => {
                    let Some(meta) = meta_opt else {
                        conflicts.push(Conflict { path: ch.path.clone(), reason: ConflictReason::Missing });
                        continue;
                    };
                    if meta.permissions().readonly() {
                        conflicts.push(Conflict { path: ch.path.clone(), reason: ConflictReason::ReadOnly });
                        continue;
                    }
                    if is_hard_linked(&meta) {
                        conflicts.push(Conflict { path: ch.path.clone(), reason: ConflictReason::HardLinked });
                        continue;
                    }
                    let Some((mut file, len)) = workspace_files::open_regular(&target) else {
                        conflicts.push(Conflict { path: ch.path.clone(), reason: ConflictReason::Changed });
                        continue;
                    };
                    let pre_name = format!("pre/{idx}");
                    let pre_path = jdir.join(&pre_name);
                    let actual_hash = match copy_hashed(&mut file, len, &pre_path) {
                        Ok(h) => h,
                        Err(e) => {
                            cleanup_stage_dirs(&jdir, replaced_run_dir.as_deref());
                            return Err(io_err("capture pre-image", e));
                        }
                    };
                    if Some(actual_hash) != ch.old_hash {
                        conflicts.push(Conflict { path: ch.path.clone(), reason: ConflictReason::Changed });
                        continue;
                    }
                    if ch.keep_replaced {
                        let base = replaced_run_dir.as_ref().expect("validated replaced_dir");
                        let dst = join_rel(base, &ch.path);
                        if let Some(parent) = dst.parent()
                            && let Err(e) = fsutil::ensure_private_dir(parent)
                        {
                            cleanup_stage_dirs(&jdir, replaced_run_dir.as_deref());
                            return Err(io_err("create replaced parent", e));
                        }
                        let mut pre_file = File::open(&pre_path).map_err(|e| io_err("open pre for replaced", e))?;
                        let pre_len = pre_file.metadata().map_err(|e| io_err("stat pre for replaced", e))?.len();
                        if let Err(e) = copy_hashed(&mut pre_file, pre_len, &dst) {
                            cleanup_stage_dirs(&jdir, replaced_run_dir.as_deref());
                            return Err(io_err("copy replaced version", e));
                        }
                        replaced = true;
                    }
                    pre_rel = Some(pre_name);
                }
            }

            let (tmp, old, rtmp) = fresh_temp_names();
            let init_phase = match ch.kind {
                OpKind::Modify => Phase::M0,
                OpKind::Delete => Phase::D0,
                OpKind::Add => Phase::A0,
                OpKind::Chmod => Phase::C0,
            };
            journal_ops.push(JournalOp {
                path: ch.path.clone(),
                kind: ch.kind,
                old_hash: ch.old_hash.clone(),
                new_hash: ch.new_hash.clone(),
                old_mode: ch.old_mode,
                new_mode: ch.new_mode,
                tmp,
                old,
                rtmp,
                pre: pre_rel,
                post: None,
                replaced,
                status: OpStatus::Pending,
                phase: init_phase,
                dir: Direction::Forward,
                rescued: Vec::new(),
                no_clobber: true,
            });
        }

        if !conflicts.is_empty() {
            cleanup_stage_dirs(&jdir, replaced_run_dir.as_deref());
            return Ok(Outcome::Conflicts(conflicts));
        }

        // Copy post-images for Add/Modify and re-verify hashes.
        for (idx, ch) in req.changes.iter().enumerate() {
            if matches!(ch.kind, OpKind::Add | OpKind::Modify) {
                let src_path = ch.new_source.as_ref().expect("validated new_source");
                let Some((mut src_file, len)) = workspace_files::open_regular(src_path) else {
                    cleanup_stage_dirs(&jdir, replaced_run_dir.as_deref());
                    return Ok(Outcome::Refused(vec![Refusal { path: ch.path.clone(), reason: RefusalReason::SourceMismatch }]));
                };
                let post_name = format!("new/{idx}");
                let post_path = jdir.join(&post_name);
                let hash = match copy_hashed(&mut src_file, len, &post_path) {
                    Ok(h) => h,
                    Err(e) => {
                        cleanup_stage_dirs(&jdir, replaced_run_dir.as_deref());
                        return Err(io_err("copy post-image", e));
                    }
                };
                if Some(hash) != ch.new_hash {
                    cleanup_stage_dirs(&jdir, replaced_run_dir.as_deref());
                    return Ok(Outcome::Refused(vec![Refusal { path: ch.path.clone(), reason: RefusalReason::SourceMismatch }]));
                }
                journal_ops[idx].post = Some(post_name);
            }
        }

        let mut planned_dirs: Vec<String> = planned_set.into_iter().collect();
        planned_dirs.sort_by(|a, b| dir_depth(a).cmp(&dir_depth(b)).then_with(|| a.cmp(b)));

        // Step 2: Persist journal (Prepared) and sync pre/new directories.
        let mut journal = Journal {
            version: JOURNAL_VERSION,
            id: req.id.clone(),
            root: req.root.clone(),
            algo: "sha1".to_string(),
            state: JournalState::Prepared,
            created_at_ms: util::now_ms(),
            planned_dirs,
            created_dirs: Vec::new(),
            ops: journal_ops,
            outcome: None,
        };
        journal::write(&jdir, &journal).map_err(|e| io_err("write prepared journal", e))?;
        sync_dir(&pre_dir).map_err(|e| io_err("sync pre dir", e))?;
        sync_dir(&new_dir).map_err(|e| io_err("sync new dir", e))?;

        #[cfg(test)]
        self.maybe_crash(CrashPoint::AfterJournal)?;

        // Step 3: Execute operations one by one.
        let mut ctx = JournalCtx { jdir: &jdir, real_root: &real_root, journal: &mut journal };
        let mut touched_parents: BTreeSet<PathBuf> = BTreeSet::new();

        for k in 0..ctx.journal.ops.len() {
            let path = ctx.journal.ops[k].path.clone();
            if let Some(parent) = join_rel(&ctx.journal.root, &path).parent() {
                touched_parents.insert(parent.to_path_buf());
            }

            // Create any planned parent directories for this op, shallowest first.
            if let Err(err) = self.ensure_planned_parents(&mut ctx, &path) {
                let _ = self.rollback(&mut ctx, "io", None)?;
                return Err(err);
            }

            match self.execute_op(&mut ctx, k, Direction::Forward) {
                Ok(StepResult::Done) => {}
                Ok(StepResult::Conflict) => {
                    let _not_restored = self.rollback(&mut ctx, "changedBeforeRename", None)?;
                    return Ok(Outcome::Conflicts(vec![Conflict { path, reason: ConflictReason::ChangedBeforeRename }]));
                }
                Ok(StepResult::Busy { putback_failed }) => {
                    let initial_unrestored = if putback_failed { Some(path.clone()) } else { None };
                    let not_restored = self.rollback(&mut ctx, "busy", initial_unrestored)?;
                    return Ok(Outcome::Busy { busy: vec![path], not_restored });
                }
                Err(WritebackError::Io { context, error }) => {
                    let _ = self.rollback(&mut ctx, "io", None)?;
                    return Err(WritebackError::Io { context, error });
                }
                Err(other) => return Err(other),
            }
        }

        // Step 4: Finalize.
        for parent in &touched_parents {
            sync_dir(parent).map_err(|e| io_err("sync touched parent", e))?;
        }
        #[cfg(test)]
        self.maybe_crash(CrashPoint::BeforeFinish)?;

        ctx.journal.state = JournalState::Applied;
        ctx.journal.outcome = Some("forward".to_string());
        journal::write(ctx.jdir, ctx.journal).map_err(|e| io_err("write applied journal", e))?;

        prune_empty_dirs(&ctx.journal.root, &req.prune_dirs);

        let paths = ctx.journal.ops.iter().map(|o| o.path.clone()).collect();
        Ok(Outcome::Applied(UndoRecord { id: req.id.clone(), dir: jdir, paths }))
    }

    fn validate_request(&self, journal_root: &Path, req: &Request) -> (Option<PathBuf>, Vec<Refusal>) {
        let mut refusals = Vec::new();
        if !is_valid_id(&req.id) {
            refusals.push(Refusal { path: String::new(), reason: RefusalReason::BadRequest("invalid id".into()) });
        } else if journal_root.join(&req.id).exists() {
            refusals.push(Refusal { path: String::new(), reason: RefusalReason::BadRequest("journal id already exists".into()) });
        }

        let real_root = match fs::symlink_metadata(&req.root) {
            Ok(meta) if meta.is_dir() && !meta.file_type().is_symlink() => match git_run::realpath(&req.root) {
                Ok(r) => Some(r),
                Err(_) => {
                    refusals.push(Refusal { path: String::new(), reason: RefusalReason::BadRequest("cannot resolve root".into()) });
                    None
                }
            },
            _ => {
                refusals.push(Refusal {
                    path: String::new(),
                    reason: RefusalReason::BadRequest("root is not a directory or is a link".into()),
                });
                None
            }
        };

        let ignore_case = self.tuning.ignore_case.unwrap_or_else(|| real_root.as_deref().map(volume_ignores_case).unwrap_or(true));

        let mut seen_exact: BTreeSet<String> = BTreeSet::new();
        let mut seen_lower: BTreeMap<String, String> = BTreeMap::new();
        let mut seen_dir_lower: BTreeMap<String, String> = BTreeMap::new();

        for ch in &req.changes {
            let p = &ch.path;
            // 2. Field combinations.
            let bad_combo = match ch.kind {
                OpKind::Add => {
                    ch.old_hash.is_some()
                        || ch.old_mode.is_some()
                        || ch.new_hash.is_none()
                        || ch.new_source.is_none()
                        || ch.new_mode.is_none()
                }
                OpKind::Modify => {
                    ch.old_hash.is_none()
                        || ch.old_mode.is_none()
                        || ch.new_hash.is_none()
                        || ch.new_source.is_none()
                        || ch.new_mode.is_none()
                }
                OpKind::Delete => {
                    ch.old_hash.is_none()
                        || ch.old_mode.is_none()
                        || ch.new_hash.is_some()
                        || ch.new_source.is_some()
                        || ch.new_mode.is_some()
                }
                OpKind::Chmod => {
                    ch.old_hash.is_none()
                        || ch.new_hash != ch.old_hash
                        || ch.new_source.is_some()
                        || ch.old_mode.is_none()
                        || ch.new_mode.is_none()
                        || ch.old_mode == ch.new_mode
                }
            };
            if bad_combo {
                refusals.push(Refusal { path: p.clone(), reason: RefusalReason::BadRequest("invalid field combination".into()) });
                continue;
            }
            if ch.keep_replaced && req.replaced_dir.is_none() {
                refusals.push(Refusal { path: p.clone(), reason: RefusalReason::BadRequest("keep_replaced requires replaced_dir".into()) });
                continue;
            }

            // 3. Mode checks.
            if let Some(m) = ch.new_mode {
                if m == MODE_LINK {
                    refusals.push(Refusal { path: p.clone(), reason: RefusalReason::SymlinkMode });
                    continue;
                }
                if m == MODE_SUBMODULE {
                    refusals.push(Refusal { path: p.clone(), reason: RefusalReason::Submodule });
                    continue;
                }
                if m != MODE_FILE && m != MODE_EXEC {
                    refusals.push(Refusal { path: p.clone(), reason: RefusalReason::BadMode });
                    continue;
                }
            }
            if let Some(m) = ch.old_mode
                && m != MODE_FILE
                && m != MODE_EXEC
            {
                refusals.push(Refusal { path: p.clone(), reason: RefusalReason::BadMode });
                continue;
            }

            // 4. Path spelling rules.
            if is_unsafe_path(p) {
                refusals.push(Refusal { path: p.clone(), reason: RefusalReason::UnsafePath });
                continue;
            }

            // 5. Sensitive names.
            if workspace_files::is_sensitive(p) && !req.allow_sensitive.contains(p) {
                refusals.push(Refusal { path: p.clone(), reason: RefusalReason::Sensitive });
                continue;
            }

            // 6. Duplicates & case collisions.
            if !seen_exact.insert(p.clone()) {
                refusals.push(Refusal { path: p.clone(), reason: RefusalReason::Duplicate });
                continue;
            }
            if ignore_case {
                let low = p.to_lowercase();
                if let Some(other) = seen_lower.get(&low) {
                    if other != p {
                        refusals.push(Refusal { path: other.clone(), reason: RefusalReason::CaseCollision(p.clone()) });
                        refusals.push(Refusal { path: p.clone(), reason: RefusalReason::CaseCollision(other.clone()) });
                        continue;
                    }
                } else {
                    seen_lower.insert(low, p.clone());
                }
                let mut parent_collision = false;
                for pr in parent_rels(p) {
                    let plow = pr.to_lowercase();
                    if let Some(other) = seen_dir_lower.get(&plow) {
                        if other != &pr {
                            refusals.push(Refusal { path: other.clone(), reason: RefusalReason::CaseCollision(pr.clone()) });
                            refusals.push(Refusal { path: pr.clone(), reason: RefusalReason::CaseCollision(other.clone()) });
                            parent_collision = true;
                            break;
                        }
                    } else {
                        seen_dir_lower.insert(plow, pr);
                    }
                }
                if parent_collision {
                    continue;
                }
            }

            // 7. Links & outside-root checks.
            if let Some(ref rr) = real_root {
                if let Err(reason) = check_parents_live(&req.root, rr, p) {
                    refusals.push(Refusal { path: p.clone(), reason });
                    continue;
                }
                let target = join_rel(&req.root, p);
                match fs::symlink_metadata(&target) {
                    Ok(meta) => {
                        if meta.file_type().is_symlink() {
                            refusals.push(Refusal { path: p.clone(), reason: RefusalReason::Link });
                            continue;
                        }
                        if !meta.is_file() {
                            refusals.push(Refusal { path: p.clone(), reason: RefusalReason::NotRegularFile });
                            continue;
                        }
                    }
                    Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                    Err(_) => {
                        refusals.push(Refusal { path: p.clone(), reason: RefusalReason::OutsideRoot });
                        continue;
                    }
                }
            }

            // 8. Source hash & outside-root check.
            if let Some(ref src) = ch.new_source {
                if let Some(ref rr) = real_root
                    && let Ok(real_src) = git_run::realpath(src)
                    && real_src.starts_with(rr)
                {
                    refusals.push(Refusal { path: p.clone(), reason: RefusalReason::BadRequest("source inside root".into()) });
                    continue;
                }
                match blob_id_file(src) {
                    Ok(Some(actual)) if ch.new_hash.as_deref() == Some(actual.as_str()) => {}
                    _ => {
                        refusals.push(Refusal { path: p.clone(), reason: RefusalReason::SourceMismatch });
                        continue;
                    }
                }
            }
        }

        (real_root, refusals)
    }

    fn ensure_planned_parents(&self, ctx: &mut JournalCtx<'_>, rel: &str) -> Result<(), WritebackError> {
        for pr in parent_rels(rel) {
            if !ctx.journal.planned_dirs.iter().any(|d| d == &pr) {
                continue;
            }
            if ctx.journal.created_dirs.iter().any(|d| d == &pr) {
                continue;
            }
            let dir_path = join_rel(&ctx.journal.root, &pr);
            if dir_path.exists() {
                continue;
            }
            ctx.journal.created_dirs.push(pr.clone());
            journal::write(ctx.jdir, ctx.journal).map_err(|e| io_err("record created_dir", e))?;
            match fs::create_dir(&dir_path) {
                Ok(()) => {}
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                    ctx.journal.created_dirs.retain(|d| d != &pr);
                    journal::write(ctx.jdir, ctx.journal).map_err(|e| io_err("unrecord existing dir", e))?;
                }
                Err(e) => {
                    ctx.journal.created_dirs.retain(|d| d != &pr);
                    let _ = journal::write(ctx.jdir, ctx.journal);
                    return Err(io_err("create planned dir", e));
                }
            }
        }
        Ok(())
    }

    fn execute_op(&self, ctx: &mut JournalCtx<'_>, k: usize, dir: Direction) -> Result<StepResult, WritebackError> {
        ctx.journal.ops[k].dir = dir;
        let kind = ctx.journal.ops[k].kind;
        match (kind, dir) {
            (OpKind::Modify, Direction::Forward) => self.exec_modify(ctx, k, Direction::Forward),
            (OpKind::Modify, Direction::Restore) => self.exec_modify(ctx, k, Direction::Restore),
            (OpKind::Delete, Direction::Forward) => self.exec_delete(ctx, k, Direction::Forward),
            (OpKind::Add, Direction::Restore) => self.exec_delete(ctx, k, Direction::Restore),
            (OpKind::Add, Direction::Forward) => self.exec_add(ctx, k, Direction::Forward),
            (OpKind::Delete, Direction::Restore) => self.exec_add(ctx, k, Direction::Restore),
            (OpKind::Chmod, _) => self.exec_chmod(ctx, k, dir),
        }
    }

    fn exec_modify(&self, ctx: &mut JournalCtx<'_>, k: usize, dir: Direction) -> Result<StepResult, WritebackError> {
        let rel = ctx.journal.ops[k].path.clone();
        let target = join_rel(&ctx.journal.root, &rel);
        let parent = target.parent().unwrap_or(&ctx.journal.root).to_path_buf();
        let (exp_old, exp_new, img_rel, stage_name, m5_name, target_mode) = match dir {
            Direction::Forward => (
                ctx.journal.ops[k].old_hash.clone(),
                ctx.journal.ops[k].new_hash.clone(),
                ctx.journal.ops[k].post.clone().expect("modify post image"),
                ctx.journal.ops[k].tmp.clone(),
                ctx.journal.ops[k].rtmp.clone(),
                ctx.journal.ops[k].new_mode.unwrap_or(MODE_FILE),
            ),
            Direction::Restore => (
                ctx.journal.ops[k].new_hash.clone(),
                ctx.journal.ops[k].old_hash.clone(),
                ctx.journal.ops[k].pre.clone().expect("modify pre image"),
                ctx.journal.ops[k].rtmp.clone(),
                ctx.journal.ops[k].tmp.clone(),
                ctx.journal.ops[k].old_mode.unwrap_or(MODE_FILE),
            ),
        };
        let stage_path = parent.join(&stage_name);
        let old_path = parent.join(&ctx.journal.ops[k].old);
        let m5_path = parent.join(&m5_name);

        // M1: Stage new content beside target.
        let orig_mode = fs::symlink_metadata(&target).ok().map(|m| unix_mode(&m));
        stage_file(&ctx.jdir.join(&img_rel), &stage_path, orig_mode, target_mode)?;
        #[cfg(test)]
        self.maybe_crash(CrashPoint::AfterStaged(k))?;
        ctx.journal.ops[k].phase = Phase::M1;
        journal::write(ctx.jdir, ctx.journal).map_err(|e| io_err("write M1", e))?;

        // M2: Early check (parents + target hash == exp_old) then move target aside to O.
        if check_parents_live(&ctx.journal.root, ctx.real_root, &rel).is_err() {
            let _ = self.remove_registered_file(ctx, k, &stage_path);
            return Ok(StepResult::Conflict);
        }
        let cur_hash = blob_id_file(&target).ok().flatten();
        if cur_hash != exp_old {
            let _ = self.remove_registered_file(ctx, k, &stage_path);
            return Ok(StepResult::Conflict);
        }
        self.fire_move_aside(k, &target);
        if old_path.exists() {
            let _ = self.remove_registered_file(ctx, k, &stage_path);
            return Err(io_err("old path unexpectedly exists", io::Error::new(io::ErrorKind::AlreadyExists, "old exists")));
        }
        if let Err(err) = self.move_aside_to_old(k, &target, &old_path) {
            let _ = self.remove_registered_file(ctx, k, &stage_path);
            if is_busy_error(&err) {
                return Ok(StepResult::Busy { putback_failed: false });
            }
            return Err(io_err("move target aside", err));
        }
        #[cfg(test)]
        self.maybe_crash(CrashPoint::AfterMovedAside(k))?;
        ctx.journal.ops[k].phase = Phase::M2;
        journal::write(ctx.jdir, ctx.journal).map_err(|e| io_err("write M2", e))?;

        // M3: Place staged file at T without clobbering.
        self.fire_place(k, &target);
        let placed = match self.place_no_clobber(ctx, k, &stage_path, &target) {
            Ok(p) => p,
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {
                // M7: T was created in the race window; keep T, clean S and O.
                let _ = self.remove_registered_file(ctx, k, &stage_path)?;
                let _ = self.remove_registered_file(ctx, k, &old_path)?;
                ctx.journal.ops[k].phase = Phase::M7;
                if dir == Direction::Restore {
                    ctx.journal.ops[k].status = OpStatus::Kept;
                }
                journal::write(ctx.jdir, ctx.journal).map_err(|e| io_err("write M7", e))?;
                return Ok(StepResult::Conflict);
            }
            Err(err) => {
                let busy = is_busy_error(&err);
                // Put O back to T (P2: never delete O while T is absent).
                let putback_failed = match self.place_no_clobber(ctx, k, &old_path, &target) {
                    Ok(Placed::Linked) => {
                        let _ = self.retry_io(k, || fs::remove_file(&old_path));
                        false
                    }
                    Ok(Placed::Renamed) => false,
                    Err(e2) if e2.kind() == io::ErrorKind::AlreadyExists => {
                        let _ = self.remove_registered_file(ctx, k, &old_path);
                        false
                    }
                    Err(_) => true,
                };
                let _ = self.remove_registered_file(ctx, k, &stage_path);
                if busy {
                    return Ok(StepResult::Busy { putback_failed });
                }
                return Err(io_err("place staged file", err));
            }
        };
        #[cfg(test)]
        self.maybe_crash(CrashPoint::AfterPlaced(k))?;
        ctx.journal.ops[k].phase = Phase::M3;
        journal::write(ctx.jdir, ctx.journal).map_err(|e| io_err("write M3", e))?;

        // M4: Verify O == exp_old.
        self.fire_verify(k, &old_path);
        let o_hash = blob_id_file(&old_path).map_err(|e| io_err("verify old file", e))?;
        if o_hash == exp_old {
            self.retry_io(k, || fs::remove_file(&old_path)).map_err(|e| io_err("remove verified old", e))?;
            if placed == Placed::Linked {
                let _ = self.remove_registered_file(ctx, k, &stage_path)?;
            }
            #[cfg(test)]
            self.maybe_crash(CrashPoint::AfterOp(k))?;
            ctx.journal.ops[k].phase = Phase::M4;
            ctx.journal.ops[k].status = if dir == Direction::Forward { OpStatus::Done } else { OpStatus::RolledBack };
            journal::write(ctx.jdir, ctx.journal).map_err(|e| io_err("write M4", e))?;
            return Ok(StepResult::Done);
        }

        // M5: O != exp_old -> user saved right before move-aside; move T aside to m5_path and verify.
        self.move_aside_to_m5(k, &target, &m5_path).map_err(|e| io_err("M5 move target aside", e))?;
        let m5_hash = blob_id_file(&m5_path).map_err(|e| io_err("M5 verify", e))?;
        if m5_hash == exp_new {
            let _ = self.remove_registered_file(ctx, k, &m5_path)?;
            #[cfg(test)]
            self.maybe_crash(CrashPoint::InRevert(k))?;
            ctx.journal.ops[k].phase = Phase::M5;
            journal::write(ctx.jdir, ctx.journal).map_err(|e| io_err("write M5", e))?;

            // M6: Put user's version O back to T without clobbering.
            self.fire_place(k, &target);
            match self.place_no_clobber(ctx, k, &old_path, &target) {
                Ok(Placed::Linked) => {
                    self.retry_io(k, || fs::remove_file(&old_path)).map_err(|e| io_err("M6 remove old link", e))?;
                }
                Ok(Placed::Renamed) => {}
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                    self.rescue_file(ctx, k, &old_path)?;
                    self.retry_io(k, || fs::remove_file(&old_path)).map_err(|e| io_err("M6 remove rescued old", e))?;
                }
                Err(e) if is_busy_error(&e) => {
                    let _ = self.remove_registered_file(ctx, k, &stage_path);
                    return Ok(StepResult::Busy { putback_failed: true });
                }
                Err(e) => return Err(io_err("M6 putback", e)),
            }
        } else {
            // T was modified again by user before M5 moved it aside: put m5_path back, rescue O.
            match self.place_no_clobber(ctx, k, &m5_path, &target) {
                Ok(Placed::Linked) => {
                    let _ = self.retry_io(k, || fs::remove_file(&m5_path));
                }
                Ok(Placed::Renamed) => {}
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                    self.rescue_file(ctx, k, &m5_path)?;
                    let _ = self.retry_io(k, || fs::remove_file(&m5_path));
                }
                Err(e) => return Err(io_err("M5 restore newer user T", e)),
            }
            self.rescue_file(ctx, k, &old_path)?;
            self.retry_io(k, || fs::remove_file(&old_path)).map_err(|e| io_err("M5 remove rescued old", e))?;
        }

        if placed == Placed::Linked {
            let _ = self.remove_registered_file(ctx, k, &stage_path)?;
        }
        ctx.journal.ops[k].phase = Phase::M6;
        if dir == Direction::Restore {
            ctx.journal.ops[k].status = OpStatus::Kept;
        }
        journal::write(ctx.jdir, ctx.journal).map_err(|e| io_err("write M6", e))?;
        Ok(StepResult::Conflict)
    }

    fn exec_delete(&self, ctx: &mut JournalCtx<'_>, k: usize, dir: Direction) -> Result<StepResult, WritebackError> {
        let rel = ctx.journal.ops[k].path.clone();
        let target = join_rel(&ctx.journal.root, &rel);
        let parent = target.parent().unwrap_or(&ctx.journal.root).to_path_buf();
        let exp_old = match dir {
            Direction::Forward => ctx.journal.ops[k].old_hash.clone(),
            Direction::Restore => ctx.journal.ops[k].new_hash.clone(),
        };
        let old_path = parent.join(&ctx.journal.ops[k].old);

        // D1: Early check + move target aside to O.
        if check_parents_live(&ctx.journal.root, ctx.real_root, &rel).is_err() {
            return Ok(StepResult::Conflict);
        }
        let cur_hash = blob_id_file(&target).ok().flatten();
        if cur_hash != exp_old {
            return Ok(StepResult::Conflict);
        }
        self.fire_move_aside(k, &target);
        if old_path.exists() {
            return Err(io_err("old path exists before delete", io::Error::new(io::ErrorKind::AlreadyExists, "old exists")));
        }
        if let Err(err) = self.move_aside_to_old(k, &target, &old_path) {
            if is_busy_error(&err) {
                return Ok(StepResult::Busy { putback_failed: false });
            }
            return Err(io_err("D1 move aside", err));
        }
        #[cfg(test)]
        self.maybe_crash(CrashPoint::AfterMovedAside(k))?;
        ctx.journal.ops[k].phase = Phase::D1;
        journal::write(ctx.jdir, ctx.journal).map_err(|e| io_err("write D1", e))?;

        // D2: Verify O == exp_old -> delete O.
        self.fire_verify(k, &old_path);
        let o_hash = blob_id_file(&old_path).map_err(|e| io_err("D2 verify old", e))?;
        if o_hash == exp_old {
            self.retry_io(k, || fs::remove_file(&old_path)).map_err(|e| io_err("D2 remove old", e))?;
            #[cfg(test)]
            self.maybe_crash(CrashPoint::AfterOp(k))?;
            ctx.journal.ops[k].phase = Phase::D2;
            ctx.journal.ops[k].status = if dir == Direction::Forward { OpStatus::Done } else { OpStatus::RolledBack };
            journal::write(ctx.jdir, ctx.journal).map_err(|e| io_err("write D2", e))?;
            return Ok(StepResult::Done);
        }

        // D3: O != exp_old -> InRevert crash point before action, then put O back without clobbering.
        #[cfg(test)]
        self.maybe_crash(CrashPoint::InRevert(k))?;
        self.fire_place(k, &target);
        match self.place_no_clobber(ctx, k, &old_path, &target) {
            Ok(Placed::Linked) => {
                self.retry_io(k, || fs::remove_file(&old_path)).map_err(|e| io_err("D3 remove old link", e))?;
            }
            Ok(Placed::Renamed) => {}
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                self.rescue_file(ctx, k, &old_path)?;
                self.retry_io(k, || fs::remove_file(&old_path)).map_err(|e| io_err("D3 remove rescued old", e))?;
            }
            Err(e) if is_busy_error(&e) => {
                return Ok(StepResult::Busy { putback_failed: true });
            }
            Err(e) => return Err(io_err("D3 putback", e)),
        }
        ctx.journal.ops[k].phase = Phase::D3;
        if dir == Direction::Restore {
            ctx.journal.ops[k].status = OpStatus::Kept;
        }
        journal::write(ctx.jdir, ctx.journal).map_err(|e| io_err("write D3", e))?;
        Ok(StepResult::Conflict)
    }

    fn exec_add(&self, ctx: &mut JournalCtx<'_>, k: usize, dir: Direction) -> Result<StepResult, WritebackError> {
        let rel = ctx.journal.ops[k].path.clone();
        let target = join_rel(&ctx.journal.root, &rel);
        let parent = target.parent().unwrap_or(&ctx.journal.root).to_path_buf();
        let (img_rel, stage_name, target_mode) = match dir {
            Direction::Forward => (
                ctx.journal.ops[k].post.clone().expect("add post image"),
                ctx.journal.ops[k].tmp.clone(),
                ctx.journal.ops[k].new_mode.unwrap_or(MODE_FILE),
            ),
            Direction::Restore => (
                ctx.journal.ops[k].pre.clone().expect("delete pre image"),
                ctx.journal.ops[k].rtmp.clone(),
                ctx.journal.ops[k].old_mode.unwrap_or(MODE_FILE),
            ),
        };
        let stage_path = parent.join(&stage_name);

        // Early parent check before staging so we never write through a swapped parent link.
        if check_parents_live(&ctx.journal.root, ctx.real_root, &rel).is_err() {
            return Ok(StepResult::Conflict);
        }

        // A1: Stage new content.
        stage_file(&ctx.jdir.join(&img_rel), &stage_path, None, target_mode)?;
        #[cfg(test)]
        self.maybe_crash(CrashPoint::AfterStaged(k))?;
        ctx.journal.ops[k].phase = Phase::A1;
        journal::write(ctx.jdir, ctx.journal).map_err(|e| io_err("write A1", e))?;

        // A2: Early check (parents + T absent) -> place_no_clobber(S, T).
        if check_parents_live(&ctx.journal.root, ctx.real_root, &rel).is_err() {
            let _ = self.remove_registered_file(ctx, k, &stage_path);
            return Ok(StepResult::Conflict);
        }
        if fs::symlink_metadata(&target).is_ok() {
            let _ = self.remove_registered_file(ctx, k, &stage_path)?;
            ctx.journal.ops[k].phase = Phase::A4;
            if dir == Direction::Restore {
                ctx.journal.ops[k].status = OpStatus::Kept;
            }
            journal::write(ctx.jdir, ctx.journal).map_err(|e| io_err("write A4", e))?;
            return Ok(StepResult::Conflict);
        }
        self.fire_place(k, &target);
        let placed = match self.place_no_clobber(ctx, k, &stage_path, &target) {
            Ok(p) => p,
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                let _ = self.remove_registered_file(ctx, k, &stage_path)?;
                ctx.journal.ops[k].phase = Phase::A4;
                if dir == Direction::Restore {
                    ctx.journal.ops[k].status = OpStatus::Kept;
                }
                journal::write(ctx.jdir, ctx.journal).map_err(|e| io_err("write A4", e))?;
                return Ok(StepResult::Conflict);
            }
            Err(e) if is_busy_error(&e) => {
                let _ = self.remove_registered_file(ctx, k, &stage_path);
                return Ok(StepResult::Busy { putback_failed: false });
            }
            Err(e) => {
                let _ = self.remove_registered_file(ctx, k, &stage_path);
                return Err(io_err("A2 place", e));
            }
        };
        #[cfg(test)]
        self.maybe_crash(CrashPoint::AfterPlaced(k))?;
        ctx.journal.ops[k].phase = Phase::A2;
        journal::write(ctx.jdir, ctx.journal).map_err(|e| io_err("write A2", e))?;

        // A3: Remove staged link name S if still present.
        if placed == Placed::Linked {
            let _ = self.remove_registered_file(ctx, k, &stage_path)?;
        }
        #[cfg(test)]
        self.maybe_crash(CrashPoint::AfterOp(k))?;
        ctx.journal.ops[k].phase = Phase::A3;
        ctx.journal.ops[k].status = if dir == Direction::Forward { OpStatus::Done } else { OpStatus::RolledBack };
        journal::write(ctx.jdir, ctx.journal).map_err(|e| io_err("write A3", e))?;
        Ok(StepResult::Done)
    }

    fn exec_chmod(&self, ctx: &mut JournalCtx<'_>, k: usize, dir: Direction) -> Result<StepResult, WritebackError> {
        let rel = ctx.journal.ops[k].path.clone();
        let target = join_rel(&ctx.journal.root, &rel);
        let exp_hash = ctx.journal.ops[k].old_hash.clone();
        let target_mode = match dir {
            Direction::Forward => ctx.journal.ops[k].new_mode.unwrap_or(MODE_FILE),
            Direction::Restore => ctx.journal.ops[k].old_mode.unwrap_or(MODE_FILE),
        };

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if check_parents_live(&ctx.journal.root, ctx.real_root, &rel).is_err() {
                return Ok(StepResult::Conflict);
            }
            if blob_id_file(&target).ok().flatten() != exp_hash {
                return Ok(StepResult::Conflict);
            }
            let meta = fs::symlink_metadata(&target).map_err(|e| io_err("chmod stat", e))?;
            let orig = meta.permissions().mode() & 0o777;
            let next = apply_exec_bit(orig, target_mode);
            fs::set_permissions(&target, fs::Permissions::from_mode(next)).map_err(|e| io_err("chmod set", e))?;
        }
        #[cfg(not(unix))]
        {
            let _ = (&target, &exp_hash, target_mode);
        }

        #[cfg(test)]
        self.maybe_crash(CrashPoint::AfterOp(k))?;
        ctx.journal.ops[k].phase = Phase::C1;
        ctx.journal.ops[k].status = if dir == Direction::Forward { OpStatus::Done } else { OpStatus::RolledBack };
        journal::write(ctx.jdir, ctx.journal).map_err(|e| io_err("write C1", e))?;
        Ok(StepResult::Done)
    }

    fn move_aside_to_old(&self, op_idx: usize, target: &Path, old_path: &Path) -> io::Result<()> {
        // Call 1/3 of fs::rename in this module (shared by M2 and D1): move target aside to O.
        self.retry_io(op_idx, || fs::rename(target, old_path))
    }

    fn move_aside_to_m5(&self, op_idx: usize, target: &Path, m5_path: &Path) -> io::Result<()> {
        // Call 2/3 of fs::rename in this module: move target aside to rtmp/tmp in M5 / N3a.
        self.retry_io(op_idx, || fs::rename(target, m5_path))
    }

    /// Explicit rollback (never called from Drop). Returns the list of paths that could not be
    /// restored (if non-empty, journal stays `RollingBack` for `recover`).
    fn rollback(&self, ctx: &mut JournalCtx<'_>, reason: &str, initial_unrestored: Option<String>) -> Result<Vec<String>, WritebackError> {
        ctx.journal.state = JournalState::RollingBack;
        ctx.journal.outcome = Some(reason.to_string());
        journal::write(ctx.jdir, ctx.journal).map_err(|e| io_err("write RollingBack", e))?;

        let mut not_restored: Vec<String> = Vec::new();
        if let Some(p) = initial_unrestored {
            not_restored.push(p);
        }

        for k in (0..ctx.journal.ops.len()).rev() {
            if ctx.journal.ops[k].status != OpStatus::Done {
                continue;
            }
            let rel = ctx.journal.ops[k].path.clone();
            let target = join_rel(&ctx.journal.root, &rel);
            let cls = classify_target(&ctx.journal.ops[k], &target);
            if cls != TargetClass::New {
                ctx.journal.ops[k].status = OpStatus::Kept;
                journal::write(ctx.jdir, ctx.journal).map_err(|e| io_err("write Kept in rollback", e))?;
                continue;
            }
            match self.execute_op(ctx, k, Direction::Restore)? {
                StepResult::Done => {
                    #[cfg(test)]
                    self.maybe_crash(CrashPoint::InRollbackAfter(k))?;
                }
                StepResult::Conflict => {
                    ctx.journal.ops[k].status = OpStatus::Kept;
                    journal::write(ctx.jdir, ctx.journal).map_err(|e| io_err("write Kept after conflict", e))?;
                }
                StepResult::Busy { .. } => {
                    not_restored.push(rel);
                }
            }
        }

        // Clean registered tmp/rtmp and old (respecting P2: never delete old while T is absent).
        for k in 0..ctx.journal.ops.len() {
            let rel = ctx.journal.ops[k].path.clone();
            let target = join_rel(&ctx.journal.root, &rel);
            let parent = target.parent().unwrap_or(&ctx.journal.root).to_path_buf();
            let tmp_path = parent.join(&ctx.journal.ops[k].tmp);
            let rtmp_path = parent.join(&ctx.journal.ops[k].rtmp);
            let old_path = parent.join(&ctx.journal.ops[k].old);

            if fs::symlink_metadata(&old_path).is_ok() {
                if fs::symlink_metadata(&target).is_ok() {
                    if same_file::is_same_file(&target, &old_path).unwrap_or(false) {
                        let _ = self.retry_io(k, || fs::remove_file(&old_path));
                    } else {
                        let _ = self.remove_registered_file(ctx, k, &old_path);
                    }
                } else {
                    // P2: T absent, O present -> must put back, never delete.
                    match self.place_no_clobber(ctx, k, &old_path, &target) {
                        Ok(Placed::Linked) => {
                            let _ = self.retry_io(k, || fs::remove_file(&old_path));
                        }
                        Ok(Placed::Renamed) => {}
                        Err(_) => {
                            if !not_restored.contains(&rel) {
                                not_restored.push(rel);
                            }
                        }
                    }
                }
            }
            let _ = self.remove_registered_file(ctx, k, &tmp_path);
            let _ = self.remove_registered_file(ctx, k, &rtmp_path);
        }

        if not_restored.is_empty() {
            let created = ctx.journal.created_dirs.clone();
            prune_empty_dirs(&ctx.journal.root, &created);
            ctx.journal.state = JournalState::RolledBack;
            ctx.journal.outcome = Some(reason.to_string());
            journal::write(ctx.jdir, ctx.journal).map_err(|e| io_err("write RolledBack", e))?;
        }
        Ok(not_restored)
    }

    pub(crate) fn recover(&self, journal_root: &Path) -> Result<Vec<Recovered>, WritebackError> {
        let items = journal::list_unfinished(journal_root).map_err(|e| io_err("list unfinished journals", e))?;
        let mut results = Vec::new();
        let mut unreadable = Vec::new();

        for (jdir, loaded) in items {
            match loaded {
                Ok(mut journal) => {
                    let rec = self.recover_one(&jdir, &mut journal)?;
                    results.push(rec);
                }
                Err(_) => {
                    let name = jdir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                    unreadable.push(name);
                }
            }
        }

        if !unreadable.is_empty() {
            return Err(WritebackError::Journal(format!("unreadable journals: {}", unreadable.join(", "))));
        }
        Ok(results)
    }

    fn recover_one(&self, jdir: &Path, journal: &mut Journal) -> Result<Recovered, WritebackError> {
        let real_root =
            git_run::realpath(&journal.root).map_err(|e| WritebackError::Journal(format!("cannot resolve journal root: {e}")))?;
        let mut ctx = JournalCtx { jdir, real_root: &real_root, journal };

        let mut state = RecoverLists::default();

        // Step 1: Normalize on-disk state for every op (N1 / N2 / N3a / N3b / N4 + tmp/rtmp).
        for k in 0..ctx.journal.ops.len() {
            let rel = ctx.journal.ops[k].path.clone();
            let target = join_rel(&ctx.journal.root, &rel);
            let parent = target.parent().unwrap_or(&ctx.journal.root).to_path_buf();
            let tmp_name = ctx.journal.ops[k].tmp.clone();
            let old_name = ctx.journal.ops[k].old.clone();
            let rtmp_name = ctx.journal.ops[k].rtmp.clone();
            let tmp_path = parent.join(&tmp_name);
            let old_path = parent.join(&old_name);
            let rtmp_path = parent.join(&rtmp_name);

            let o_exists = fs::symlink_metadata(&old_path).is_ok();
            if o_exists {
                let t_exists = fs::symlink_metadata(&target).is_ok();
                if !t_exists {
                    // N1: T absent, O present -> put O back to T without clobbering.
                    match self.place_no_clobber(&mut ctx, k, &old_path, &target) {
                        Ok(Placed::Linked) => {
                            let _ = self.retry_io(k, || fs::remove_file(&old_path));
                            state.tmp_removed.push(rel_beside(&rel, &old_name));
                        }
                        Ok(Placed::Renamed) => {
                            state.tmp_removed.push(rel_beside(&rel, &old_name));
                        }
                        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                            // T appeared concurrently -> handle as N2 / N3.
                            self.normalize_t_and_o(&mut ctx, k, &mut state)?;
                        }
                        Err(_) => {
                            // P2: leave O in place and mark not_restored.
                            if !state.not_restored.contains(&rel) {
                                state.not_restored.push(rel.clone());
                            }
                        }
                    }
                } else {
                    self.normalize_t_and_o(&mut ctx, k, &mut state)?;
                }
            }

            // Remove registered tmp and rtmp by exact name only.
            if self.remove_registered_file(&mut ctx, k, &tmp_path)? {
                state.tmp_removed.push(rel_beside(&rel, &tmp_name));
            }
            if self.remove_registered_file(&mut ctx, k, &rtmp_path)? {
                state.tmp_removed.push(rel_beside(&rel, &rtmp_name));
            }
            // Collect any rescued entries recorded on this op.
            for r in &ctx.journal.ops[k].rescued {
                if !state.rescued.contains(r) {
                    state.rescued.push(r.clone());
                }
            }
        }

        if !state.not_restored.is_empty() {
            return Ok(Recovered {
                id: ctx.journal.id.clone(),
                forward: false,
                completed: state.completed,
                restored: state.restored,
                kept_user: state.kept_user,
                not_restored: state.not_restored,
                tmp_removed: state.tmp_removed,
                rescued: state.rescued,
            });
        }

        // Step 2: Classify every op by its forward definition.
        let mut classes: Vec<TargetClass> = Vec::with_capacity(ctx.journal.ops.len());
        for op in &ctx.journal.ops {
            let target = join_rel(&ctx.journal.root, &op.path);
            classes.push(classify_target(op, &target));
        }

        // Step 3: Decide direction (forward vs restore).
        let should_forward = ctx.journal.state != JournalState::RollingBack && !classes.contains(&TargetClass::Other);
        let mut went_forward = should_forward;

        if should_forward {
            let mut switched_to_restore = false;
            for (k, &cls) in classes.iter().enumerate() {
                if cls == TargetClass::New {
                    ctx.journal.ops[k].status = OpStatus::Done;
                    continue;
                }
                let rel = ctx.journal.ops[k].path.clone();
                self.ensure_planned_parents(&mut ctx, &rel)?;
                match self.execute_op(&mut ctx, k, Direction::Forward)? {
                    StepResult::Done => {
                        state.completed.push(rel);
                    }
                    StepResult::Conflict | StepResult::Busy { .. } => {
                        switched_to_restore = true;
                        break;
                    }
                }
            }

            if !switched_to_restore {
                ctx.journal.state = JournalState::Recovered;
                ctx.journal.outcome = Some("forward".to_string());
                journal::write(ctx.jdir, ctx.journal).map_err(|e| io_err("write recovered forward", e))?;
                return Ok(Recovered {
                    id: ctx.journal.id.clone(),
                    forward: true,
                    completed: state.completed,
                    restored: state.restored,
                    kept_user: state.kept_user,
                    not_restored: state.not_restored,
                    tmp_removed: state.tmp_removed,
                    rescued: state.rescued,
                });
            }
            went_forward = false;
            state.completed.clear();
        }

        // Restore direction.
        ctx.journal.state = JournalState::RollingBack;
        journal::write(ctx.jdir, ctx.journal).map_err(|e| io_err("write RollingBack in recover", e))?;

        for k in (0..ctx.journal.ops.len()).rev() {
            let rel = ctx.journal.ops[k].path.clone();
            let target = join_rel(&ctx.journal.root, &rel);
            let cls = classify_target(&ctx.journal.ops[k], &target);
            match cls {
                TargetClass::Old => {
                    ctx.journal.ops[k].status = OpStatus::RolledBack;
                }
                TargetClass::Other => {
                    ctx.journal.ops[k].status = OpStatus::Kept;
                    if !state.kept_user.contains(&rel) {
                        state.kept_user.push(rel);
                    }
                }
                TargetClass::New => match self.execute_op(&mut ctx, k, Direction::Restore)? {
                    StepResult::Done => {
                        state.restored.push(rel);
                    }
                    StepResult::Conflict => {
                        ctx.journal.ops[k].status = OpStatus::Kept;
                        if !state.kept_user.contains(&rel) {
                            state.kept_user.push(rel);
                        }
                    }
                    StepResult::Busy { .. } => {
                        if !state.not_restored.contains(&rel) {
                            state.not_restored.push(rel);
                        }
                    }
                },
            }
            for r in &ctx.journal.ops[k].rescued {
                if !state.rescued.contains(r) {
                    state.rescued.push(r.clone());
                }
            }
        }

        if state.not_restored.is_empty() {
            let created = ctx.journal.created_dirs.clone();
            prune_empty_dirs(&ctx.journal.root, &created);
            ctx.journal.state = JournalState::Recovered;
            ctx.journal.outcome = Some("restored".to_string());
        }
        journal::write(ctx.jdir, ctx.journal).map_err(|e| io_err("write recovered restored", e))?;

        Ok(Recovered {
            id: ctx.journal.id.clone(),
            forward: went_forward,
            completed: state.completed,
            restored: state.restored,
            kept_user: state.kept_user,
            not_restored: state.not_restored,
            tmp_removed: state.tmp_removed,
            rescued: state.rescued,
        })
    }

    fn normalize_t_and_o(&self, ctx: &mut JournalCtx<'_>, k: usize, state: &mut RecoverLists) -> Result<(), WritebackError> {
        let rel = ctx.journal.ops[k].path.clone();
        let target = join_rel(&ctx.journal.root, &rel);
        let parent = target.parent().unwrap_or(&ctx.journal.root).to_path_buf();
        let old_name = ctx.journal.ops[k].old.clone();
        let old_path = parent.join(&old_name);
        let rtmp_path = parent.join(&ctx.journal.ops[k].rtmp);
        let tmp_path = parent.join(&ctx.journal.ops[k].tmp);
        let (dir_old, dir_new) = match ctx.journal.ops[k].dir {
            Direction::Forward => (ctx.journal.ops[k].old_hash.clone(), ctx.journal.ops[k].new_hash.clone()),
            Direction::Restore => (ctx.journal.ops[k].new_hash.clone(), ctx.journal.ops[k].old_hash.clone()),
        };

        // P1 N3b special case: O and T are the same file (M6/D3 crashed after hard_link, before removing O).
        if same_file::is_same_file(&target, &old_path).unwrap_or(false) {
            self.retry_io(k, || fs::remove_file(&old_path)).map_err(|e| io_err("remove linked old", e))?;
            state.tmp_removed.push(rel_beside(&rel, &old_name));
            return Ok(());
        }

        let o_hash = blob_id_file(&old_path).map_err(|e| io_err("hash old in recover", e))?;
        let o_is_known = o_hash.is_some() && (o_hash == dir_old || o_hash == dir_new);
        if o_is_known {
            // N2: O is old or new (backed up in pre/ or new/) -> remove O.
            self.retry_io(k, || fs::remove_file(&old_path)).map_err(|e| io_err("N2 remove old", e))?;
            state.tmp_removed.push(rel_beside(&rel, &old_name));
            return Ok(());
        }

        // O is "other" (a user version). Check T to distinguish N3a vs N3b (Plan Supplement P1).
        let t_hash = blob_id_file(&target).ok().flatten();
        if dir_new.is_some() && t_hash == dir_new {
            // N3a: T == new (our placed content), O == user's version -> follow M5/M6 to restore O to T.
            let m5_path = if ctx.journal.ops[k].dir == Direction::Forward { &rtmp_path } else { &tmp_path };
            if fs::symlink_metadata(m5_path).is_ok() {
                let _ = self.remove_registered_file(ctx, k, m5_path)?;
            }
            self.move_aside_to_m5(k, &target, m5_path).map_err(|e| io_err("N3a move T aside", e))?;
            let m5_hash = blob_id_file(m5_path).map_err(|e| io_err("N3a verify m5", e))?;
            if m5_hash == dir_new {
                let _ = self.remove_registered_file(ctx, k, m5_path)?;
                match self.place_no_clobber(ctx, k, &old_path, &target) {
                    Ok(Placed::Linked) => {
                        self.retry_io(k, || fs::remove_file(&old_path)).map_err(|e| io_err("N3a remove old link", e))?;
                        state.tmp_removed.push(rel_beside(&rel, &old_name));
                    }
                    Ok(Placed::Renamed) => {
                        state.tmp_removed.push(rel_beside(&rel, &old_name));
                    }
                    Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                        let r = self.rescue_file(ctx, k, &old_path)?;
                        state.rescued.push(r);
                        self.retry_io(k, || fs::remove_file(&old_path)).map_err(|e| io_err("N3a remove rescued old", e))?;
                        state.tmp_removed.push(rel_beside(&rel, &old_name));
                    }
                    Err(_) => {
                        if !state.not_restored.contains(&rel) {
                            state.not_restored.push(rel);
                        }
                    }
                }
            } else {
                // T changed before N3a moved it aside: put m5 back, rescue O.
                match self.place_no_clobber(ctx, k, m5_path, &target) {
                    Ok(Placed::Linked) => {
                        let _ = self.retry_io(k, || fs::remove_file(m5_path));
                    }
                    Ok(Placed::Renamed) => {}
                    Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                        let r = self.rescue_file(ctx, k, m5_path)?;
                        state.rescued.push(r);
                        let _ = self.retry_io(k, || fs::remove_file(m5_path));
                    }
                    Err(e) => return Err(io_err("N3a restore m5", e)),
                }
                let r = self.rescue_file(ctx, k, &old_path)?;
                state.rescued.push(r);
                self.retry_io(k, || fs::remove_file(&old_path)).map_err(|e| io_err("N3a remove old", e))?;
                state.tmp_removed.push(rel_beside(&rel, &old_name));
            }
        } else {
            // N3b: T != new and O == other -> rescue O and remove it.
            let r = self.rescue_file(ctx, k, &old_path)?;
            state.rescued.push(r);
            self.retry_io(k, || fs::remove_file(&old_path)).map_err(|e| io_err("N3b remove old", e))?;
            state.tmp_removed.push(rel_beside(&rel, &old_name));
        }
        Ok(())
    }
}

/// Build the reverse `Request` for a finished write-back (`Applied`, or `Recovered` with outcome `"forward"`).
pub(crate) fn undo_request(record_dir: &Path, new_id: &str) -> Result<Request, WritebackError> {
    let journal = journal::read(record_dir).map_err(|e| WritebackError::Journal(format!("read journal: {e}")))?;
    let can_undo = journal.state == JournalState::Applied
        || (journal.state == JournalState::Recovered && journal.outcome.as_deref() == Some("forward"));
    if !can_undo {
        return Err(WritebackError::Journal(format!("journal state {:?} cannot be undone", journal.state)));
    }

    let mut changes = Vec::with_capacity(journal.ops.len());
    let mut new_dirs = BTreeSet::new();
    let mut allow_sensitive = BTreeSet::new();

    for op in &journal.ops {
        if workspace_files::is_sensitive(&op.path) {
            allow_sensitive.insert(op.path.clone());
        }
        let change = match op.kind {
            OpKind::Add => Change {
                path: op.path.clone(),
                kind: OpKind::Delete,
                old_hash: op.new_hash.clone(),
                new_hash: None,
                old_mode: op.new_mode,
                new_mode: None,
                new_source: None,
                keep_replaced: false,
            },
            OpKind::Delete => {
                for pr in parent_rels(&op.path) {
                    new_dirs.insert(pr);
                }
                let pre = op.pre.as_ref().ok_or_else(|| WritebackError::Journal("missing pre image for Delete".into()))?;
                Change {
                    path: op.path.clone(),
                    kind: OpKind::Add,
                    old_hash: None,
                    new_hash: op.old_hash.clone(),
                    old_mode: None,
                    new_mode: op.old_mode,
                    new_source: Some(record_dir.join(pre)),
                    keep_replaced: false,
                }
            }
            OpKind::Modify => {
                let pre = op.pre.as_ref().ok_or_else(|| WritebackError::Journal("missing pre image for Modify".into()))?;
                Change {
                    path: op.path.clone(),
                    kind: OpKind::Modify,
                    old_hash: op.new_hash.clone(),
                    new_hash: op.old_hash.clone(),
                    old_mode: op.new_mode,
                    new_mode: op.old_mode,
                    new_source: Some(record_dir.join(pre)),
                    keep_replaced: false,
                }
            }
            OpKind::Chmod => Change {
                path: op.path.clone(),
                kind: OpKind::Chmod,
                old_hash: op.new_hash.clone(),
                new_hash: op.old_hash.clone(),
                old_mode: op.new_mode,
                new_mode: op.old_mode,
                new_source: None,
                keep_replaced: false,
            },
        };
        changes.push(change);
    }

    let prune_dirs: Vec<String> = journal.created_dirs.iter().rev().cloned().collect();
    Ok(Request { id: new_id.to_string(), root: journal.root, changes, new_dirs, allow_sensitive, replaced_dir: None, prune_dirs })
}

/// Detect whether the volume containing `root` is case-insensitive.
/// Any error defaults to `true` (the safer direction).
pub(crate) fn volume_ignores_case(root: &Path) -> bool {
    let real = git_run::realpath(root).unwrap_or_else(|_| root.to_path_buf());
    let comps: Vec<Component<'_>> = real.components().collect();
    let Some(idx) = comps.iter().rposition(|c| match c {
        Component::Normal(os) => os.to_string_lossy().chars().any(|ch| ch.is_ascii_alphabetic()),
        _ => false,
    }) else {
        return true;
    };

    let mut orig = PathBuf::new();
    let mut flipped = PathBuf::new();
    for (i, comp) in comps.iter().enumerate() {
        if i < idx {
            orig.push(comp.as_os_str());
            flipped.push(comp.as_os_str());
        } else if i == idx {
            let s = comp.as_os_str().to_string_lossy();
            let swapped: String = s
                .chars()
                .map(|ch| {
                    if ch.is_ascii_lowercase() {
                        ch.to_ascii_uppercase()
                    } else if ch.is_ascii_uppercase() {
                        ch.to_ascii_lowercase()
                    } else {
                        ch
                    }
                })
                .collect();
            orig.push(comp.as_os_str());
            flipped.push(swapped);
            break;
        }
    }
    same_file::is_same_file(&orig, &flipped).unwrap_or(true)
}

fn io_err(context: &str, error: io::Error) -> WritebackError {
    WritebackError::Io { context: context.to_string(), error }
}

/// Copied from `crates/kernel/src/workspace_files.rs:146-148` (`has_prefix`).
fn has_prefix(rel: &str) -> bool {
    matches!(Path::new(rel).components().next(), Some(Component::Prefix(_)))
}

/// Copied from `crates/kernel/src/secret.rs:32-49` (`links_unsupported`).
fn links_unsupported(error: &io::Error) -> bool {
    if error.kind() == io::ErrorKind::Unsupported {
        return true;
    }
    let Some(code) = error.raw_os_error() else { return false };
    #[cfg(windows)]
    let codes = [1, 50];
    #[cfg(unix)]
    let codes = {
        use nix::errno::Errno;
        [Errno::EPERM as i32, Errno::ENOTSUP as i32, Errno::EOPNOTSUPP as i32, Errno::ENOSYS as i32]
    };
    #[cfg(not(any(windows, unix)))]
    let codes: [i32; 0] = [];
    codes.contains(&code)
}

fn is_busy_error(error: &io::Error) -> bool {
    let Some(code) = error.raw_os_error() else { return false };
    #[cfg(windows)]
    {
        matches!(code, 32 | 33 | 5)
    }
    #[cfg(unix)]
    {
        use nix::errno::Errno;
        code == Errno::EBUSY as i32 || code == Errno::ETXTBSY as i32
    }
    #[cfg(not(any(windows, unix)))]
    {
        let _ = code;
        false
    }
}

fn is_hard_linked(meta: &fs::Metadata) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        meta.nlink() > 1
    }
    #[cfg(not(unix))]
    {
        // Windows std does not expose `number_of_links` on stable Rust (unstable `windows_by_handle`).
        // Accepted per L5 plan ruling P4: skip hard-link check on Windows.
        let _ = meta;
        false
    }
}

fn unix_mode(meta: &fs::Metadata) -> u32 {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode() & 0o777
    }
    #[cfg(not(unix))]
    {
        let _ = meta;
        0o644
    }
}

#[cfg(unix)]
fn apply_exec_bit(orig_mode: u32, target_mode: u32) -> u32 {
    if target_mode == MODE_EXEC { orig_mode | 0o111 } else { orig_mode & !0o111 }
}

fn stage_file(src_img: &Path, dst: &Path, orig_mode: Option<u32>, target_mode: u32) -> Result<(), WritebackError> {
    let mut src = File::open(src_img).map_err(|e| io_err("open staged source image", e))?;
    let mut out = OpenOptions::new().write(true).create_new(true).open(dst).map_err(|e| io_err("create staged file", e))?;
    let res = (|| -> io::Result<()> {
        io::copy(&mut src, &mut out)?;
        out.sync_all()?;
        Ok(())
    })();
    if let Err(e) = res {
        drop(out);
        let _ = fs::remove_file(dst);
        return Err(io_err("write staged file", e));
    }
    drop(out);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = match orig_mode {
            Some(m) => apply_exec_bit(m, target_mode),
            None => {
                if target_mode == MODE_EXEC {
                    0o755
                } else {
                    0o644
                }
            }
        };
        fs::set_permissions(dst, fs::Permissions::from_mode(mode)).map_err(|e| io_err("set staged perms", e))?;
    }
    #[cfg(not(unix))]
    {
        let _ = (orig_mode, target_mode);
    }
    Ok(())
}

fn is_valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 64 && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

fn is_windows_reserved_name(segment: &str) -> bool {
    let stem = segment.split('.').next().unwrap_or("").trim_end_matches(' ');
    if stem.is_empty() {
        return false;
    }
    let upper = stem.to_ascii_uppercase();
    if matches!(upper.as_str(), "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$") {
        return true;
    }
    if let Some(rest) = upper.strip_prefix("COM").or_else(|| upper.strip_prefix("LPT")) {
        let mut chars = rest.chars();
        if let (Some(ch), None) = (chars.next(), chars.next()) {
            return ch.is_ascii_digit() || matches!(ch, '\u{00B9}' | '\u{00B2}' | '\u{00B3}');
        }
    }
    false
}

fn is_unsafe_path(p: &str) -> bool {
    if p.is_empty()
        || p.starts_with('/')
        || p.contains('\\')
        || p.contains('\0')
        || Path::new(p).is_absolute()
        || has_prefix(p)
        || workspace_files::has_alias_syntax(p)
    {
        return true;
    }
    for seg in p.split('/') {
        if seg.is_empty()
            || seg == "."
            || seg == ".."
            || seg.eq_ignore_ascii_case(".git")
            || seg.to_ascii_lowercase().starts_with(TMP_PREFIX)
            || is_windows_reserved_name(seg)
        {
            return true;
        }
    }
    false
}

fn join_rel(root: &Path, rel: &str) -> PathBuf {
    let mut out = root.to_path_buf();
    for seg in rel.split('/') {
        if !seg.is_empty() {
            out.push(seg);
        }
    }
    out
}

fn parent_rels(rel: &str) -> Vec<String> {
    let parts: Vec<&str> = rel.split('/').collect();
    let mut out = Vec::new();
    let mut cur = String::new();
    for part in parts.iter().take(parts.len().saturating_sub(1)) {
        if !cur.is_empty() {
            cur.push('/');
        }
        cur.push_str(part);
        out.push(cur.clone());
    }
    out
}

fn dir_depth(rel: &str) -> usize {
    rel.matches('/').count()
}

fn rel_beside(rel: &str, name: &str) -> String {
    match rel.rsplit_once('/') {
        Some((parent, _)) => format!("{parent}/{name}"),
        None => name.to_string(),
    }
}

fn check_parents_live(root: &Path, real_root: &Path, rel: &str) -> Result<(), RefusalReason> {
    for pr in parent_rels(rel) {
        let p = join_rel(root, &pr);
        match fs::symlink_metadata(&p) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => break,
            Err(_) => return Err(RefusalReason::OutsideRoot),
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    return Err(RefusalReason::Link);
                }
                if meta.is_dir() {
                    let Ok(real) = git_run::realpath(&p) else {
                        return Err(RefusalReason::OutsideRoot);
                    };
                    let Ok(rest) = real.strip_prefix(real_root) else {
                        return Err(RefusalReason::OutsideRoot);
                    };
                    for comp in rest.components() {
                        if let Component::Normal(os) = comp
                            && os.to_string_lossy().eq_ignore_ascii_case(".git")
                        {
                            return Err(RefusalReason::UnsafePath);
                        }
                    }
                }
            }
        }
    }
    Ok(())
}

fn classify_target(op: &JournalOp, target: &Path) -> TargetClass {
    let hash = match blob_id_file(target) {
        Ok(h) => h,
        Err(_) => return TargetClass::Other,
    };
    match op.kind {
        OpKind::Add => {
            if hash == op.new_hash {
                TargetClass::New
            } else if hash.is_none() {
                TargetClass::Old
            } else {
                TargetClass::Other
            }
        }
        OpKind::Delete => {
            if hash.is_none() {
                TargetClass::New
            } else if hash == op.old_hash {
                TargetClass::Old
            } else {
                TargetClass::Other
            }
        }
        OpKind::Modify => {
            if hash == op.new_hash {
                TargetClass::New
            } else if hash == op.old_hash {
                TargetClass::Old
            } else {
                TargetClass::Other
            }
        }
        OpKind::Chmod => {
            if hash != op.old_hash {
                return TargetClass::Other;
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let Ok(meta) = fs::symlink_metadata(target) else {
                    return TargetClass::Other;
                };
                let has_exec = meta.permissions().mode() & 0o111 != 0;
                let want_new = op.new_mode == Some(MODE_EXEC);
                let want_old = op.old_mode == Some(MODE_EXEC);
                if has_exec == want_new {
                    TargetClass::New
                } else if has_exec == want_old {
                    TargetClass::Old
                } else {
                    TargetClass::Other
                }
            }
            #[cfg(not(unix))]
            {
                if op.status == OpStatus::Done { TargetClass::New } else { TargetClass::Old }
            }
        }
    }
}

fn fresh_temp_names() -> (String, String, String) {
    let tmp = format!("{TMP_PREFIX}{}.tmp", util::hex(&util::random_bytes::<16>()));
    let mut old = format!("{TMP_PREFIX}{}.old", util::hex(&util::random_bytes::<16>()));
    while old == tmp {
        old = format!("{TMP_PREFIX}{}.old", util::hex(&util::random_bytes::<16>()));
    }
    let mut rtmp = format!("{TMP_PREFIX}{}.tmp", util::hex(&util::random_bytes::<16>()));
    while rtmp == tmp || rtmp == old {
        rtmp = format!("{TMP_PREFIX}{}.tmp", util::hex(&util::random_bytes::<16>()));
    }
    (tmp, old, rtmp)
}

fn prune_empty_dirs(root: &Path, dirs: &[String]) {
    let mut sorted = dirs.to_vec();
    sorted.sort_by(|a, b| dir_depth(b).cmp(&dir_depth(a)).then_with(|| b.cmp(a)));
    for d in sorted {
        let p = join_rel(root, &d);
        let _ = fs::remove_dir(&p);
    }
}

fn cleanup_stage_dirs(jdir: &Path, replaced_run_dir: Option<&Path>) {
    let _ = fs::remove_dir_all(jdir);
    if let Some(rdir) = replaced_run_dir {
        let _ = fs::remove_dir_all(rdir);
    }
}

#[cfg(test)]
#[path = "writeback_tests.rs"]
mod tests;
