//! Safe local-folder write-back engine with pre-write journaling, move-aside-and-verify
//! protocol, no-clobber placement (a hard link, or a rename that replaces nothing), full
//! rollback, crash recovery, and undo support.

mod exec;
mod guard;
mod helpers;
mod look;
mod place;
mod recover;

#[cfg(test)]
mod tests;

use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};
#[cfg(test)]
use std::sync::Arc;
use std::time::Duration;

use crate::local::journal::{
    self, Away, Back, Direction, JOURNAL_VERSION, Journal, JournalOp, JournalProbe, JournalState, OpKind, OpStatus, Phase, Traits,
    blob_id_file, copy_hashed, sync_dir,
};
use crate::local::names::{Names, is_spelling};
use crate::local::registry;
use crate::orchestrator::git_run;
use crate::{fsutil, util, workspace_files};

use self::helpers::{
    check_parents_live, cleanup_stage_dirs, collect_residual_temp_ops, create_own_dir, dir_depth, fresh_probe_names, fresh_temp_names,
    in_the_way, io_err, is_begun, is_hard_linked, is_locked, is_valid_id, is_valid_tmp_name, join_rel, links_unsupported, marks,
    nearest_existing_parent_rel, of_the_disk, parent_rels, probe_rel, prune_empty_dirs, validate_journal_names,
};
pub(crate) use self::helpers::{is_in_the_way, is_leftover_journal_dir, is_unsafe_path, volume_ignores_case};
pub(crate) use self::recover::UNREADABLE;

pub(crate) const TMP_PREFIX: &str = ".agentoffice-";
pub(crate) const HARD_LINKS_UNSUPPORTED_MSG: &str = "这个文件夹所在的磁盘没法保证不盖掉你刚放进去的同名文件（个别网络盘、苹果电脑上的 exFAT 或 FAT32 U 盘会这样），所以没有写回，你的文件一个都没动。请把文件夹复制到电脑自带的硬盘上再试。";
pub(crate) const FOLDER_NOT_SYNCED_MSG: &str = "这个文件夹所在的磁盘没法确认改动已经存稳（个别网络共享文件夹会这样），万一断电或断网，文件可能会丢，所以没有写回，你的文件一个都没动。请把文件夹复制到电脑自带的硬盘上再试。";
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
    /// Of an undo: what the record says the file had. `spelled` only counts for one that is not there.
    pub traits: Traits,
}

impl Change {
    /// See [`JournalOp::place`].
    fn place(&self) -> &str {
        self.traits.spelled.as_deref().unwrap_or(&self.path)
    }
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
    AfterProbeLinked(usize),
    AfterJournal,
    /// A folder the write-back makes is on record, and not made yet.
    AfterDirRecorded,
    AfterStaged(usize),
    AfterMovedAside(usize),
    AfterPlaced(usize),
    InRevert(usize),
    /// The journal has it that the user's file is put back next.
    BeforePutBack(usize),
    AfterOp(usize),
    BeforeFinish,
    InRollbackAfter(usize),
}

#[cfg(test)]
pub(crate) type PathHook = Arc<dyn Fn(usize, &Path) + Send + Sync>;

#[cfg(test)]
pub(crate) type FailAttemptHook = Arc<dyn Fn(usize, u32) -> Option<io::Error> + Send + Sync>;

#[cfg(test)]
pub(crate) type DirPredHook = Arc<dyn Fn(&str) -> bool + Send + Sync>;

#[cfg(test)]
pub(crate) type ProbeLinkHook = Arc<dyn Fn(&str, &Path) + Send + Sync>;

#[cfg(test)]
pub(crate) type PathErrHook = Arc<dyn Fn(&Path) -> Option<io::Error> + Send + Sync>;

#[cfg(test)]
pub(crate) type JournalWriteErrHook = Arc<dyn Fn(&Journal) -> Option<io::Error> + Send + Sync>;

/// What `rename_no_replace` does on the volume of a test.
#[cfg(test)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum TestRename {
    #[default]
    Real,
    Unsupported,
    /// Replaces what is there.
    Replaces,
    /// Refuses a name that is taken, and a free one too.
    OnlyRefuses,
    /// Refuses a name that is taken, but with an error that does not say so.
    RefusesVaguely,
}

#[cfg(test)]
#[derive(Clone, Default)]
pub(crate) struct TestHooks {
    pub crash: Option<CrashPoint>,
    /// Before a target is looked at to decide what becomes of it.
    pub before_look: Option<PathHook>,
    /// Between that and the first thing done to it.
    pub before_op: Option<PathHook>,
    pub before_move_aside: Option<PathHook>,
    pub before_revert_move: Option<PathHook>,
    pub before_verify: Option<PathHook>,
    pub before_place: Option<PathHook>,
    /// Between the last look at one of our names and its removal.
    pub before_remove: Option<PathHook>,
    /// Before the files that are in use are tried once more: how often that was done.
    pub before_wait: Option<PathHook>,
    pub before_probe_link: Option<ProbeLinkHook>,
    pub no_hard_links: bool,
    pub no_hard_links_for: Option<DirPredHook>,
    pub rename: TestRename,
    pub probe_link_error: Option<io::ErrorKind>,
    pub fail_attempt: Option<FailAttemptHook>,
    pub fail_sync_dir: Option<PathErrHook>,
    pub fail_cleanup_stage: Option<PathErrHook>,
    pub fail_probe_remove: Option<PathErrHook>,
    pub fail_journal_write: Option<JournalWriteErrHook>,
}

pub(crate) struct Writer {
    tuning: Tuning,
    /// The real path every root must have, see [`Writer::only_at`].
    home: Option<PathBuf>,
    /// The number of the first error, since something new was begun, that a file is in use or not to be had, and that
    /// did not pass.
    refused: Cell<Option<i32>>,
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
    /// The folder is gone, or its place leads to another one now.
    Elsewhere,
    NotRegularFile,
    SymlinkMode,
    Submodule,
    BadMode,
    CaseCollision(String),
    Duplicate,
    SourceMismatch,
    /// Files in this folder cannot be given their names safely; `message` says why.
    HardLinksUnsupported {
        dir: String,
        message: String,
    },
    BadRequest(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Conflict {
    pub path: String,
    pub reason: ConflictReason,
}

#[derive(Clone, Debug, PartialEq, Eq)]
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

#[derive(Debug)]
pub(crate) struct Recovered {
    pub id: String,
    pub forward: bool,
    pub completed: Vec<String>,
    pub restored: Vec<String>,
    pub kept_user: Vec<String>,
    pub not_restored: Vec<String>,
    pub tmp_removed: Vec<String>,
    pub rescued: Vec<String>,
    /// A power cut lost the user's file: it is the one from before the write-back again. Not what they
    /// may have saved in the very moment of the write-back.
    pub from_backup: Vec<String>,
    /// As `from_backup`, but the backup is gone or damaged as well: there is no file.
    pub lost: Vec<String>,
    /// Temporary files left in the user's folder: they may share their content on the disk with the
    /// target, which deleting them would ruin.
    pub left: Vec<String>,
    /// What the disk said when something could not be done of which `not_restored` tells.
    pub error: Option<io::Error>,
    /// The number of the first error that a file is in use, or not to be had, if there was one.
    pub refused: Option<i32>,
}

#[derive(Debug)]
pub(crate) enum WritebackError {
    Io {
        context: String,
        error: io::Error,
        /// The file of the user's that was worked on, or the folder it is in, with a `/` at the end.
        at: Option<String>,
    },
    Journal(String),
    /// The folder of the journal is gone, or its place leads to another one now. Nothing in either was
    /// changed. These files may have content of the write-back in them.
    Elsewhere(Vec<String>),
    Unfinished {
        conflicts: Vec<Conflict>,
        cause: Option<String>,
        /// Paths not guaranteed to be back at their pre-write state, including any temporary
        /// files created by the write-back engine that remain in the user's folder.
        not_restored: Vec<String>,
        /// What the disk said, if it was that. `None`: a file is in use, or not to be had, or nothing is known.
        error: Option<io::Error>,
        /// The number of the error in the second case.
        refused: Option<i32>,
    },
    #[cfg(test)]
    InjectedCrash(CrashPoint),
}

impl WritebackError {
    /// While `rel` was worked on. An error of the program's own files is not about any of the user's.
    fn at(self, rel: &str) -> WritebackError {
        match self {
            WritebackError::Io { context, error, at: None } if !journal::is_own(&error) => {
                WritebackError::Io { context, error, at: Some(rel.to_string()) }
            }
            other => other,
        }
    }
}

/// What the disk said, or the number of an error that a file is in use or not to be had.
fn told_apart(error: WritebackError) -> (Option<io::Error>, Option<i32>) {
    let WritebackError::Io { error, .. } = error else { return (None, None) };
    let refused = in_the_way(&error);
    (of_the_disk(error), refused)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TargetClass {
    Old,
    New,
    Other,
    /// There, but not readable now, or its folder is not where it was: not known.
    Unreadable,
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

impl Writer {
    pub(crate) fn new() -> Writer {
        Writer {
            tuning: Tuning::DEFAULT,
            home: None,
            refused: Cell::new(None),
            #[cfg(test)]
            hooks: TestHooks::default(),
        }
    }

    #[cfg(test)]
    pub(crate) fn with_test_tuning(tuning: Tuning, hooks: TestHooks) -> Writer {
        Writer { tuning, home: None, refused: Cell::new(None), hooks }
    }

    /// For this folder only: whatever a request or a journal names, nothing is touched unless its real
    /// path is `root`. A link that took the place of the folder, or of one above it, is never followed.
    pub(crate) fn only_at(self, root: &Path) -> Writer {
        Writer { home: Some(root.to_path_buf()), ..self }
    }

    /// Of an [`Outcome::Busy`], or of the files that [`Self::all_in_the_way`] told: what the system said.
    pub(crate) fn refused(&self) -> Option<i32> {
        self.refused.get()
    }

    fn is_home(&self, real: &Path) -> bool {
        self.home.as_deref().is_none_or(|home| registry::is_root(real, home))
    }

    /// The folder is still where it was when this write-back or recovery began.
    fn still_there(ctx: &JournalCtx<'_>) -> bool {
        git_run::realpath(&ctx.journal.root).is_ok_and(|real| real == ctx.real_root)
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
    fn fire_revert_move(&self, op: usize, target: &Path) {
        if let Some(ref f) = self.hooks.before_revert_move {
            f(op, target);
        }
    }

    #[cfg(not(test))]
    fn fire_revert_move(&self, _op: usize, _target: &Path) {}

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
    fn fire_remove(&self, op: usize, path: &Path) {
        if let Some(ref f) = self.hooks.before_remove {
            f(op, path);
        }
    }

    #[cfg(not(test))]
    fn fire_remove(&self, _op: usize, _path: &Path) {}

    #[cfg(test)]
    fn fire_wait(&self, attempt: usize, root: &Path) {
        if let Some(ref f) = self.hooks.before_wait {
            f(attempt, root);
        }
    }

    #[cfg(not(test))]
    fn fire_wait(&self, _attempt: usize, _root: &Path) {}

    /// `contain::volume::rename_no_replace`: gives `from` the name `to` unless that is taken.
    fn rename_no_replace(&self, from: &Path, to: &Path) -> io::Result<()> {
        #[cfg(test)]
        match self.hooks.rename {
            TestRename::Real => {}
            TestRename::Unsupported => return Err(io::ErrorKind::Unsupported.into()),
            TestRename::Replaces => return fs::rename(from, to),
            TestRename::OnlyRefuses if to.exists() => return Err(io::ErrorKind::AlreadyExists.into()),
            TestRename::RefusesVaguely if to.exists() => return Err(io::Error::other("no")),
            TestRename::RefusesVaguely => {}
            TestRename::OnlyRefuses => return Err(io::ErrorKind::Unsupported.into()),
        }
        contain::volume::rename_no_replace(from, to)
    }

    #[cfg(test)]
    fn fire_probe_link(&self, rel_dir: &str, dst_path: &Path) {
        if let Some(ref f) = self.hooks.before_probe_link {
            f(rel_dir, dst_path);
        }
    }

    #[cfg(not(test))]
    fn fire_probe_link(&self, _rel_dir: &str, _dst_path: &Path) {}

    #[cfg(test)]
    fn injected_attempt_error(&self, op: usize, attempt: u32) -> Option<io::Error> {
        self.hooks.fail_attempt.as_ref().and_then(|f| f(op, attempt))
    }

    #[cfg(not(test))]
    fn injected_attempt_error(&self, _op: usize, _attempt: u32) -> Option<io::Error> {
        None
    }

    #[cfg(test)]
    fn force_no_hard_links(&self, rel_dir: &str) -> bool {
        if self.hooks.no_hard_links {
            return true;
        }
        self.hooks.no_hard_links_for.as_ref().is_some_and(|f| f(rel_dir))
    }

    #[cfg(not(test))]
    fn force_no_hard_links(&self, _rel_dir: &str) -> bool {
        false
    }

    pub(super) fn sync_dir_checked(&self, dir: &Path) -> io::Result<()> {
        #[cfg(test)]
        if let Some(ref f) = self.hooks.fail_sync_dir
            && let Some(err) = f(dir)
        {
            return Err(err);
        }
        sync_dir(dir)
    }

    fn cleanup_stage_dirs_checked(&self, jdir: &Path, replaced_run_dir: Option<&Path>) -> io::Result<()> {
        #[cfg(test)]
        if let Some(ref f) = self.hooks.fail_cleanup_stage
            && let Some(err) = f(jdir)
        {
            return Err(err);
        }
        cleanup_stage_dirs(jdir, replaced_run_dir)
    }

    fn remove_probe_path(&self, path: &Path) -> io::Result<()> {
        #[cfg(test)]
        if let Some(ref f) = self.hooks.fail_probe_remove
            && let Some(err) = f(path)
        {
            return Err(err);
        }
        self.retry_io_raw(|| fs::remove_file(path))
    }

    pub(super) fn write_journal_checked(&self, jdir: &Path, journal: &Journal) -> io::Result<()> {
        #[cfg(test)]
        if let Some(ref f) = self.hooks.fail_journal_write
            && let Some(err) = f(journal)
        {
            return Err(journal::own(err));
        }
        journal::write(jdir, journal)
    }

    /// Clean up staging directories after a pre-Prepared error. Returns plain `Err(Io)` only when
    /// `jdir` is successfully removed; otherwise returns `Err(Unfinished)` because a non-final
    /// journal (`Probing` or `Prepared`) may remain on disk.
    fn fail_before_prepared(&self, jdir: &Path, replaced_run_dir: Option<&Path>, context: &str, err: io::Error) -> WritebackError {
        match self.cleanup_stage_dirs_checked(jdir, replaced_run_dir) {
            Ok(()) => io_err(context, err),
            Err(clean_err) => WritebackError::Unfinished {
                conflicts: Vec::new(),
                cause: Some(format!("{context}: {err}; cleanup journal dir failed: {clean_err}")),
                not_restored: Vec::new(),
                refused: in_the_way(&err).or(in_the_way(&clean_err)),
                error: of_the_disk(err).or(of_the_disk(clean_err).map(journal::own)),
            },
        }
    }

    /// Clean up staging directories before returning a pre-Prepared `Refused` / `Conflicts` outcome.
    /// If `jdir` cannot be removed, a `Probing` journal remains on disk, so return `Err(Unfinished)`.
    fn finish_clean_outcome_before_prepared(
        &self,
        jdir: &Path,
        replaced_run_dir: Option<&Path>,
        outcome: Outcome,
    ) -> Result<Outcome, WritebackError> {
        match self.cleanup_stage_dirs_checked(jdir, replaced_run_dir) {
            Ok(()) => Ok(outcome),
            Err(clean_err) => {
                let mut cause = format!("cleanup journal dir failed: {clean_err}");
                let conflicts = match outcome {
                    Outcome::Conflicts(c) => c,
                    Outcome::Refused(refusals) => {
                        cause = format!("refused: {refusals:?}; {cause}");
                        Vec::new()
                    }
                    _ => Vec::new(),
                };
                let refused = in_the_way(&clean_err);
                let error = of_the_disk(clean_err).map(journal::own);
                Err(WritebackError::Unfinished { conflicts, cause: Some(cause), not_restored: Vec::new(), error, refused })
            }
        }
    }

    /// Probe hard-link support in every target directory (deduplicated, using the nearest
    /// existing ancestor for planned new directories) before touching any user file.
    /// Probe names are registered in a `Probing` journal so crash recovery cleans them up.
    /// Says for each change whether its folder has no hard links and it is to be placed with a rename
    /// that replaces nothing; a folder where that does not work either is refused.
    fn probe_hard_links(&self, jdir: &Path, real_root: &Path, req: &Request) -> Result<Result<Vec<bool>, Refusal>, WritebackError> {
        if req.changes.is_empty() {
            return Ok(Ok(Vec::new()));
        }
        let mut rename_dirs = BTreeSet::new();
        let mut dirs = Vec::with_capacity(req.changes.len());
        let mut seen = BTreeSet::new();
        let mut probes = Vec::new();
        for ch in &req.changes {
            let dir = nearest_existing_parent_rel(&req.root, &ch.path);
            dirs.push(dir.clone());
            if seen.insert(dir.clone()) {
                let (src, dst) = fresh_probe_names();
                probes.push(JournalProbe { dir, src, dst });
            }
        }
        let probe_journal = Journal {
            version: JOURNAL_VERSION,
            id: req.id.clone(),
            root: req.root.clone(),
            algo: "sha1".to_string(),
            state: JournalState::Probing,
            created_at_ms: util::now_ms(),
            planned_dirs: Vec::new(),
            created_dirs: Vec::new(),
            probes: probes.clone(),
            ops: Vec::new(),
            outcome: None,
        };
        if let Err(e) = self.write_journal_checked(jdir, &probe_journal) {
            return Err(self.fail_before_prepared(jdir, None, "write probing journal", e));
        }

        for (idx, probe) in probes.iter().enumerate() {
            let pdir = if probe.dir.is_empty() {
                req.root.clone()
            } else {
                if let Err(reason) = check_parents_live(&req.root, real_root, &format!("{}/x", probe.dir)) {
                    if let Err(clean_err) = self.cleanup_stage_dirs_checked(jdir, None) {
                        return Err(WritebackError::Unfinished {
                            conflicts: Vec::new(),
                            cause: Some(format!("refused: {reason:?}; cleanup journal dir failed: {clean_err}")),
                            not_restored: Vec::new(),
                            refused: in_the_way(&clean_err),
                            error: of_the_disk(clean_err).map(journal::own),
                        });
                    }
                    return Ok(Err(Refusal { path: probe.dir.clone(), reason }));
                }
                join_rel(&req.root, &probe.dir)
            };
            let src_path = pdir.join(&probe.src);
            let dst_path = pdir.join(&probe.dst);
            let src_rel = probe_rel(&probe.dir, &probe.src);
            let dst_rel = probe_rel(&probe.dir, &probe.dst);
            if let Err(e) = OpenOptions::new().write(true).create_new(true).open(&src_path) {
                return Err(self.fail_before_prepared(jdir, None, "create hard-link probe", e).at(&format!("{}/", probe.dir)));
            }
            self.fire_probe_link(&probe.dir, &dst_path);
            let link_res = if self.force_no_hard_links(&probe.dir) {
                Err(io::Error::new(io::ErrorKind::Unsupported, "hard links disabled"))
            } else {
                fs::hard_link(&src_path, &dst_path)
            };
            #[cfg(test)]
            let link_res = self.hooks.probe_link_error.map_or(link_res, |kind| Err(kind.into()));
            match link_res {
                Ok(()) => {
                    #[cfg(test)]
                    self.maybe_crash(CrashPoint::AfterProbeLinked(idx))?;
                    #[cfg(not(test))]
                    let _ = idx;
                    if let Err(dst_err) = self.remove_probe_path(&dst_path) {
                        let mut not_restored = vec![dst_rel.clone()];
                        let cause = match self.remove_probe_path(&src_path) {
                            Ok(()) => format!("remove hard-link probe {dst_rel}: {dst_err}"),
                            Err(src_err) => {
                                not_restored.push(src_rel.clone());
                                format!("remove hard-link probe {dst_rel}: {dst_err}; remove hard-link probe {src_rel}: {src_err}")
                            }
                        };
                        let refused = in_the_way(&dst_err);
                        let (conflicts, error) = (Vec::new(), of_the_disk(dst_err));
                        return Err(WritebackError::Unfinished { conflicts, cause: Some(cause), not_restored, error, refused });
                    }
                    if let Err(src_err) = self.remove_probe_path(&src_path) {
                        return Err(WritebackError::Unfinished {
                            conflicts: Vec::new(),
                            cause: Some(format!("remove hard-link probe {src_rel}: {src_err}")),
                            not_restored: vec![src_rel],
                            refused: in_the_way(&src_err),
                            error: of_the_disk(src_err),
                        });
                    }
                }
                Err(err) => {
                    let by_rename = match links_unsupported(&err).then(|| self.probe_rename(idx, &src_path, &dst_path)).transpose() {
                        Ok(by_rename) => by_rename == Some(true),
                        #[cfg(test)]
                        Err(e @ WritebackError::InjectedCrash(_)) => return Err(e),
                        Err(e) => {
                            let mut not_restored = vec![dst_rel];
                            if src_path.exists() && self.remove_probe_path(&src_path).is_err() {
                                not_restored.push(src_rel);
                            }
                            let cause = Some(format!("{e:?}"));
                            let (error, refused) = told_apart(e);
                            return Err(WritebackError::Unfinished { conflicts: Vec::new(), cause, not_restored, error, refused });
                        }
                    };
                    // Only remove `src` which we created via create_new; never remove `dst`
                    // because hard_link failed (e.g. AlreadyExists means another file owns `dst`).
                    // The rename probe has removed the `dst` it created, and moved `src` away.
                    if !by_rename
                        && src_path.exists()
                        && let Err(rm_err) = self.remove_probe_path(&src_path)
                    {
                        return Err(WritebackError::Unfinished {
                            conflicts: Vec::new(),
                            cause: Some(format!("probe hard link failed ({err}); remove hard-link probe {src_rel}: {rm_err}")),
                            not_restored: vec![src_rel],
                            refused: in_the_way(&rm_err),
                            error: of_the_disk(rm_err),
                        });
                    }
                    // `sync_renamed` would never let go of a journal with files in such a folder.
                    let not_synced = if by_rename { self.sync_dir_checked(&pdir).err() } else { None };
                    if by_rename && not_synced.is_none() {
                        rename_dirs.insert(probe.dir.clone());
                        continue;
                    }
                    if links_unsupported(&err) {
                        let (message, err) = not_synced.map_or((HARD_LINKS_UNSUPPORTED_MSG, err), |e| (FOLDER_NOT_SYNCED_MSG, e));
                        if let Err(clean_err) = self.cleanup_stage_dirs_checked(jdir, None) {
                            return Err(WritebackError::Unfinished {
                                conflicts: Vec::new(),
                                cause: Some(format!("{message} ({err}); cleanup journal dir failed: {clean_err}")),
                                not_restored: Vec::new(),
                                refused: in_the_way(&clean_err),
                                error: of_the_disk(clean_err).map(journal::own),
                            });
                        }
                        return Ok(Err(Refusal {
                            path: probe.dir.clone(),
                            reason: RefusalReason::HardLinksUnsupported { dir: probe.dir.clone(), message: message.to_string() },
                        }));
                    }
                    return Err(self.fail_before_prepared(jdir, None, "probe hard link", err).at(&format!("{}/", probe.dir)));
                }
            }
        }
        Ok(Ok(dirs.iter().map(|dir| rename_dirs.contains(dir)).collect()))
    }

    pub(crate) fn apply(&self, journal_root: &Path, req: &Request) -> Result<Outcome, WritebackError> {
        // Step 0: Pure validation (write nothing, create no journal directory).
        let (real_root, refusals) = self.validate_request(journal_root, req);
        if !refusals.is_empty() {
            return Ok(Outcome::Refused(refusals));
        }
        let real_root = real_root.expect("real_root present when refusals is empty");

        // Step 0.5: Probe in every target directory how files can be placed, before touching user files.
        // The journal directory is made here, by this call alone: every clean-up below deletes it, and
        // must never delete the one another write-back with the same id is working with.
        let jdir = journal_root.join(&req.id);
        match create_own_dir(&jdir) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                let reason = RefusalReason::BadRequest("journal id already exists".into());
                return Ok(Outcome::Refused(vec![Refusal { path: String::new(), reason }]));
            }
            Err(e) => return Err(io_err("create journal dir", e)),
        }
        let by_rename = match self.probe_hard_links(&jdir, &real_root, req)? {
            Ok(by_rename) => by_rename,
            Err(refusal) => return Ok(Outcome::Refused(vec![refusal])),
        };

        // Step 1: Full comparison + capture pre-images (still do not touch user folder).
        // Set once this call has made `<replaced_dir>/<id>`: until then a clean-up must leave it alone.
        let mut replaced_run_dir: Option<PathBuf> = None;
        let pre_dir = jdir.join("pre");
        let new_dir = jdir.join("new");
        if let Err(e) = fsutil::ensure_private_dir(&pre_dir) {
            return Err(self.fail_before_prepared(&jdir, replaced_run_dir.as_deref(), "create pre dir", e));
        }
        if let Err(e) = fsutil::ensure_private_dir(&new_dir) {
            return Err(self.fail_before_prepared(&jdir, replaced_run_dir.as_deref(), "create new dir", e));
        }

        let mut conflicts: Vec<Conflict> = Vec::new();
        let mut planned_set: BTreeSet<String> = BTreeSet::new();
        let mut journal_ops: Vec<JournalOp> = Vec::with_capacity(req.changes.len());

        let mut names = Names::new(&req.root);
        // Those that cannot be read now. The others are looked at all the same: the user is told of all at once.
        let mut unread: Vec<String> = Vec::new();
        for (idx, ch) in req.changes.iter().enumerate() {
            let mut traits = ch.traits.clone();
            let mut op_conflict = false;
            for pr in parent_rels(ch.place()) {
                let p = join_rel(&req.root, &pr);
                match fs::symlink_metadata(&p) {
                    Err(e) if journal::is_absent(&e) => {
                        if req.new_dirs.contains(&pr) {
                            planned_set.insert(pr);
                        } else {
                            conflicts.push(Conflict { path: ch.path.clone(), reason: ConflictReason::ParentMissing(pr) });
                            op_conflict = true;
                            break;
                        }
                    }
                    Err(e) => {
                        return Err(self.fail_before_prepared(&jdir, replaced_run_dir.as_deref(), "stat parent", e).at(&ch.path));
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

            let target = join_rel(&req.root, ch.place());
            let meta_opt = match fs::symlink_metadata(&target) {
                Err(e) if journal::is_absent(&e) => None,
                Err(e) => {
                    return Err(self.fail_before_prepared(&jdir, replaced_run_dir.as_deref(), "stat target", e).at(&ch.path));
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
                    // What cannot even be read is told as that, below: on Unix a file without any right counts as
                    // read-only too.
                    // The first one that cannot be had is waited for, and all of them together at the end.
                    let open = || if unread.is_empty() { self.open_target(&target) } else { workspace_files::try_open_regular(&target) };
                    if meta.permissions().readonly() && open().is_ok() {
                        conflicts.push(Conflict { path: ch.path.clone(), reason: ConflictReason::ReadOnly });
                        continue;
                    }
                    if is_hard_linked(&meta) {
                        conflicts.push(Conflict { path: ch.path.clone(), reason: ConflictReason::HardLinked });
                        continue;
                    }
                    let (mut file, len) = match open() {
                        Ok(Some(open)) => open,
                        Ok(None) => {
                            conflicts.push(Conflict { path: ch.path.clone(), reason: ConflictReason::Changed });
                            continue;
                        }
                        // Not readable is not changed: nobody may ask the user to replace what it has.
                        Err(e) => {
                            self.note(&e);
                            unread.push(ch.path.clone());
                            continue;
                        }
                    };
                    // The user's file keeps its own name, whatever the member calls it.
                    traits.spelled = Some(names.on_disk(&ch.path)).filter(|name| *name != ch.path && is_spelling(name, &ch.path));
                    traits.before = Some(marks(&meta));
                    let pre_name = format!("pre/{idx}");
                    let pre_path = jdir.join(&pre_name);
                    let actual_hash = match copy_hashed(&mut file, len, &pre_path) {
                        Ok(h) => h,
                        // Open to everybody, but another program has locked a part of it.
                        Err(e) if is_locked(&e) => {
                            self.note(&e);
                            unread.push(ch.path.clone());
                            continue;
                        }
                        Err(e) => {
                            return Err(self.fail_before_prepared(&jdir, replaced_run_dir.as_deref(), "capture pre-image", e).at(&ch.path));
                        }
                    };
                    if Some(actual_hash) != ch.old_hash {
                        conflicts.push(Conflict { path: ch.path.clone(), reason: ConflictReason::Changed });
                        continue;
                    }
                    if ch.keep_replaced {
                        let base = req.replaced_dir.as_ref().expect("validated replaced_dir").join(&req.id);
                        if replaced_run_dir.is_none() {
                            match create_own_dir(&base) {
                                Ok(()) => replaced_run_dir = Some(base.clone()),
                                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                                    let reason = RefusalReason::BadRequest("replaced id already exists".into());
                                    let refused = Outcome::Refused(vec![Refusal { path: String::new(), reason }]);
                                    return self.finish_clean_outcome_before_prepared(&jdir, None, refused);
                                }
                                Err(e) => return Err(self.fail_before_prepared(&jdir, None, "create replaced dir", e)),
                            }
                        }
                        let dst = join_rel(&base, traits.spelled.as_deref().unwrap_or(&ch.path));
                        if let Some(parent) = dst.parent()
                            && let Err(e) = fsutil::ensure_private_dir(parent)
                        {
                            return Err(self.fail_before_prepared(&jdir, replaced_run_dir.as_deref(), "create replaced parent", e));
                        }
                        let mut pre_file = match File::open(&pre_path) {
                            Ok(f) => f,
                            Err(e) => {
                                return Err(self.fail_before_prepared(&jdir, replaced_run_dir.as_deref(), "open pre for replaced", e));
                            }
                        };
                        let pre_len = match pre_file.metadata() {
                            Ok(m) => m.len(),
                            Err(e) => {
                                return Err(self.fail_before_prepared(&jdir, replaced_run_dir.as_deref(), "stat pre for replaced", e));
                            }
                        };
                        if let Err(e) = copy_hashed(&mut pre_file, pre_len, &dst) {
                            return Err(self.fail_before_prepared(&jdir, replaced_run_dir.as_deref(), "copy replaced version", e));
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
                by_rename: by_rename[idx],
                mark: None,
                left: Vec::new(),
                away: Away::default(),
                end: None,
                traits,
            });
        }

        if !unread.is_empty() {
            let busy = Outcome::Busy { busy: self.all_in_the_way(req, &unread), not_restored: Vec::new() };
            return self.finish_clean_outcome_before_prepared(&jdir, replaced_run_dir.as_deref(), busy);
        }
        if !conflicts.is_empty() {
            return self.finish_clean_outcome_before_prepared(&jdir, replaced_run_dir.as_deref(), Outcome::Conflicts(conflicts));
        }

        // Copy post-images for Add/Modify and re-verify hashes.
        for (idx, ch) in req.changes.iter().enumerate() {
            if matches!(ch.kind, OpKind::Add | OpKind::Modify) {
                let src_path = ch.new_source.as_ref().expect("validated new_source");
                let Some((mut src_file, len)) = workspace_files::open_regular(src_path) else {
                    return self.finish_clean_outcome_before_prepared(
                        &jdir,
                        replaced_run_dir.as_deref(),
                        Outcome::Refused(vec![Refusal { path: ch.path.clone(), reason: RefusalReason::SourceMismatch }]),
                    );
                };
                let post_name = format!("new/{idx}");
                let post_path = jdir.join(&post_name);
                let hash = match copy_hashed(&mut src_file, len, &post_path) {
                    Ok(h) => h,
                    Err(e) => {
                        return Err(self.fail_before_prepared(&jdir, replaced_run_dir.as_deref(), "copy post-image", e));
                    }
                };
                if Some(hash) != ch.new_hash {
                    return self.finish_clean_outcome_before_prepared(
                        &jdir,
                        replaced_run_dir.as_deref(),
                        Outcome::Refused(vec![Refusal { path: ch.path.clone(), reason: RefusalReason::SourceMismatch }]),
                    );
                }
                journal_ops[idx].post = Some(post_name);
            }
        }

        let mut planned_dirs: Vec<String> = planned_set.into_iter().collect();
        planned_dirs.sort_by(|a, b| dir_depth(a).cmp(&dir_depth(b)).then_with(|| a.cmp(b)));

        // Step 2: Sync pre/new directories first, then persist journal (Prepared).
        // Nothing fallible may run between persisting Prepared and entering Step 3.
        if let Err(e) = self.sync_dir_checked(&pre_dir) {
            return Err(self.fail_before_prepared(&jdir, replaced_run_dir.as_deref(), "sync pre dir", e));
        }
        if let Err(e) = self.sync_dir_checked(&new_dir) {
            return Err(self.fail_before_prepared(&jdir, replaced_run_dir.as_deref(), "sync new dir", e));
        }

        // The last thing before the first file is touched: with one of them not to be had none is, instead of the
        // ones before it being written and then taken back from the backup. One that is opened after this is found
        // in its turn.
        let busy = self.not_free(&req.root, &req.changes);
        if !busy.is_empty() {
            let busy = Outcome::Busy { busy, not_restored: Vec::new() };
            return self.finish_clean_outcome_before_prepared(&jdir, replaced_run_dir.as_deref(), busy);
        }

        let mut journal = Journal {
            version: JOURNAL_VERSION,
            id: req.id.clone(),
            root: req.root.clone(),
            algo: "sha1".to_string(),
            state: JournalState::Prepared,
            created_at_ms: util::now_ms(),
            planned_dirs,
            created_dirs: Vec::new(),
            probes: Vec::new(),
            ops: journal_ops,
            outcome: None,
        };
        if let Err(e) = self.write_journal_checked(&jdir, &journal) {
            return Err(self.fail_before_prepared(&jdir, replaced_run_dir.as_deref(), "write prepared journal", e));
        }

        #[cfg(test)]
        self.maybe_crash(CrashPoint::AfterJournal)?;

        // Step 3: Execute operations one by one.
        let mut ctx = JournalCtx { jdir: &jdir, real_root: &real_root, journal: &mut journal };
        let mut touched_parents: BTreeSet<PathBuf> = BTreeSet::new();

        for k in 0..ctx.journal.ops.len() {
            let path = ctx.journal.ops[k].path.clone();
            let place = ctx.journal.ops[k].place().to_string();
            if let Some(parent) = join_rel(&ctx.journal.root, &place).parent() {
                touched_parents.insert(parent.to_path_buf());
            }

            // Create any planned parent directories for this op, shallowest first.
            if let Err(err) = self.ensure_planned_parents(&mut ctx, &place) {
                #[cfg(test)]
                if matches!(err, WritebackError::InjectedCrash(_)) {
                    return Err(err);
                }
                let cause = format!("{err:?}");
                return self.rollback_then_return(&mut ctx, "io", None, Vec::new(), Some(cause), Err(err.at(&path)));
            }

            self.refused.set(None);
            match self.execute_op(&mut ctx, k, Direction::Forward) {
                Ok(StepResult::Done) => {}
                Ok(StepResult::Conflict) => {
                    let conflicts = vec![Conflict { path, reason: ConflictReason::ChangedBeforeRename }];
                    return self.rollback_then_return(
                        &mut ctx,
                        "changedBeforeRename",
                        None,
                        conflicts.clone(),
                        None,
                        Ok(Outcome::Conflicts(conflicts)),
                    );
                }
                Ok(StepResult::Busy { putback_failed }) => {
                    let initial_unrestored = if putback_failed { Some(path.clone()) } else { None };
                    let cause = format!("busy: {path}");
                    return self.rollback_then_return(
                        &mut ctx,
                        "busy",
                        initial_unrestored,
                        Vec::new(),
                        Some(cause),
                        Ok(Outcome::Busy { busy: vec![path], not_restored: Vec::new() }),
                    );
                }
                Err(err @ WritebackError::Io { .. }) => {
                    let cause = format!("{err:?}");
                    return self.rollback_then_return(&mut ctx, "io", None, Vec::new(), Some(cause), Err(err.at(&path)));
                }
                #[cfg(test)]
                Err(WritebackError::InjectedCrash(cp)) => return Err(WritebackError::InjectedCrash(cp)),
                Err(other) => {
                    let cause = format!("{other:?}");
                    return self.rollback_then_return(&mut ctx, "io", None, Vec::new(), Some(cause), Err(other));
                }
            }
        }

        // Step 4: Finalize.
        for parent in &touched_parents {
            if let Err(e) = self.sync_dir_checked(parent) {
                let not_restored = ctx.journal.ops.iter().map(|o| o.path.clone()).collect();
                return Err(WritebackError::Unfinished {
                    conflicts: Vec::new(),
                    cause: Some(format!("sync touched parent: {e}")),
                    not_restored,
                    error: Some(e),
                    refused: None,
                });
            }
        }
        #[cfg(test)]
        self.maybe_crash(CrashPoint::BeforeFinish)?;

        ctx.journal.state = JournalState::Applied;
        ctx.journal.outcome = Some("forward".to_string());
        if let Err(e) = self.write_journal_checked(ctx.jdir, ctx.journal) {
            let not_restored = ctx.journal.ops.iter().map(|o| o.path.clone()).collect();
            return Err(WritebackError::Unfinished {
                conflicts: Vec::new(),
                cause: Some(format!("write applied journal: {e}")),
                not_restored,
                error: Some(e),
                refused: None,
            });
        }

        prune_empty_dirs(&ctx.journal.root, &req.prune_dirs);

        let paths = ctx.journal.ops.iter().map(|o| o.path.clone()).collect();
        Ok(Outcome::Applied(UndoRecord { id: req.id.clone(), dir: jdir, paths }))
    }

    /// Run rollback and enforce the invariant: `apply` returns `on_clean_rollback` ONLY when the
    /// journal reached a final state (`RolledBack`); otherwise it returns `WritebackError::Unfinished`
    /// carrying the conflicts, original cause, and all paths not guaranteed to be back at old content.
    fn rollback_then_return(
        &self,
        ctx: &mut JournalCtx<'_>,
        reason: &str,
        initial_unrestored: Option<String>,
        conflicts: Vec<Conflict>,
        cause: Option<String>,
        on_clean_rollback: Result<Outcome, WritebackError>,
    ) -> Result<Outcome, WritebackError> {
        let mut not_restored = Vec::new();
        // Of a file that is in use: why it is not written, and why it is not back if nothing else is known.
        let busy = if matches!(on_clean_rollback, Ok(Outcome::Busy { .. })) { self.refused.get() } else { None };
        match self.rollback(ctx, reason, initial_unrestored, &mut not_restored) {
            Ok(_) if not_restored.is_empty() && ctx.journal.state == JournalState::RolledBack => {
                self.refused.set(busy);
                on_clean_rollback
            }
            Ok((error, refused)) => {
                collect_residual_temp_ops(ctx.journal, &mut not_restored);
                Err(WritebackError::Unfinished { conflicts, cause, not_restored, error, refused: refused.or(busy) })
            }
            #[cfg(test)]
            Err(WritebackError::InjectedCrash(cp)) => Err(WritebackError::InjectedCrash(cp)),
            Err(rb_err) => {
                for op in &ctx.journal.ops {
                    if op.status != OpStatus::RolledBack && !not_restored.contains(&op.path) {
                        not_restored.push(op.path.clone());
                    }
                }
                collect_residual_temp_ops(ctx.journal, &mut not_restored);
                let combined_cause = match cause {
                    Some(c) => Some(format!("{c}; rollback failed: {rb_err:?}")),
                    None => Some(format!("rollback failed: {rb_err:?}")),
                };
                let (error, refused) = told_apart(rb_err);
                Err(WritebackError::Unfinished { conflicts, cause: combined_cause, not_restored, error, refused })
            }
        }
    }

    fn validate_request(&self, journal_root: &Path, req: &Request) -> (Option<PathBuf>, Vec<Refusal>) {
        let mut refusals = Vec::new();
        if !is_valid_id(&req.id) {
            refusals.push(Refusal { path: String::new(), reason: RefusalReason::BadRequest("invalid id".into()) });
        } else {
            if journal_root.join(&req.id).exists() {
                refusals.push(Refusal { path: String::new(), reason: RefusalReason::BadRequest("journal id already exists".into()) });
            }
            if let Some(ref rdir) = req.replaced_dir
                && rdir.join(&req.id).exists()
            {
                refusals.push(Refusal { path: String::new(), reason: RefusalReason::BadRequest("replaced id already exists".into()) });
            }
        }

        let no_root = |why: &str| match self.home {
            Some(_) => Refusal { path: String::new(), reason: RefusalReason::Elsewhere },
            None => Refusal { path: String::new(), reason: RefusalReason::BadRequest(why.into()) },
        };
        let real_root = match fs::symlink_metadata(&req.root) {
            Ok(meta) if meta.is_dir() && !meta.file_type().is_symlink() => match git_run::realpath(&req.root) {
                Ok(r) if self.is_home(&r) => Some(r),
                Ok(_) => {
                    refusals.push(no_root("the root is somewhere else"));
                    None
                }
                Err(_) => {
                    refusals.push(no_root("cannot resolve root"));
                    None
                }
            },
            _ => {
                refusals.push(no_root("root is not a directory or is a link"));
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
                    Err(e) if journal::is_absent(&e) => {}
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

        for dir in &req.prune_dirs {
            if is_unsafe_path(dir) {
                refusals.push(Refusal { path: dir.clone(), reason: RefusalReason::UnsafePath });
            }
        }

        (real_root, refusals)
    }
}

/// Whether this is a name that only the program gives to a file in the user's folder.
pub(crate) fn is_our_name(name: &str) -> bool {
    [".tmp", ".old"].iter().any(|ext| is_valid_tmp_name(name, ext))
}

/// Whether every name in `journal` is one that this program writes, and nothing is missing. Nobody goes by any other.
pub(crate) fn is_sound(journal: &Journal) -> bool {
    validate_journal_names(journal)
}

/// The last step of [`Writer::apply`], for a request whose journal turned out to be over after an error: takes away
/// the folders it leaves empty.
pub(crate) fn prune(request: &Request) {
    prune_empty_dirs(&request.root, &request.prune_dirs);
}

/// The files of an unfinished journal that may have content of the write-back in them.
pub(crate) fn half_written(journal: &Journal) -> Vec<String> {
    if journal.state == JournalState::Probing {
        return Vec::new();
    }
    let ops = journal.ops.iter().enumerate();
    let half = ops.filter(|(k, op)| is_begun(&journal.ops, *k) && !matches!(op.status, OpStatus::RolledBack | OpStatus::Kept));
    half.map(|(_, op)| op.path.clone()).collect()
}

/// Build the reverse `Request` for a finished write-back (`Applied`, or `Recovered` with outcome `"forward"`).
pub(crate) fn undo_request(record_dir: &Path, new_id: &str) -> Result<Request, WritebackError> {
    let journal = journal::read(record_dir).map_err(|e| WritebackError::Journal(format!("read journal: {e}")))?;
    if !validate_journal_names(&journal) {
        return Err(WritebackError::Journal("invalid registered names in journal".into()));
    }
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
        let back = |from: Option<u32>| op.traits.before.map(|to| Back { to, from });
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
                traits: Traits::default(),
            },
            OpKind::Delete => {
                for pr in parent_rels(op.place()) {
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
                    traits: Traits { spelled: op.traits.spelled.clone(), back: back(None), ..Traits::default() },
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
                    traits: Traits { back: back(op.traits.after), ..Traits::default() },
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
                traits: Traits { back: back(op.traits.after), ..Traits::default() },
            },
        };
        changes.push(change);
    }

    let prune_dirs: Vec<String> = journal.created_dirs.iter().rev().cloned().collect();
    Ok(Request { id: new_id.to_string(), root: journal.root, changes, new_dirs, allow_sensitive, replaced_dir: None, prune_dirs })
}
