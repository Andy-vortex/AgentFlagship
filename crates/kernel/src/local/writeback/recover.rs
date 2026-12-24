use std::collections::BTreeSet;
use std::fs;
use std::io;
use std::path::Path;

use crate::local::journal::{self, Direction, Journal, JournalState, Mark, OpKind, OpStatus, Phase, blob_id_file, is_absent};
use crate::orchestrator::git_run;

#[cfg(test)]
use super::CrashPoint;
use super::helpers::{
    check_parents_live, collect_residual_temp_ops, discard_dir, io_err, is_initial_phase, is_leftover_journal_dir, join_rel,
    prune_empty_dirs, rel_beside, validate_journal_names,
};
use super::{JournalCtx, MODE_FILE, RecoverLists, Recovered, StepResult, TargetClass, WritebackError, Writer, half_written};

/// What [`Writer::recover_each`] says of a journal nobody can read.
pub(crate) const UNREADABLE: &str = "unreadable journal";

impl Writer {
    /// Explicit rollback (never called from Drop). Populates `not_restored` with any path that
    /// could not be restored or still has residual temp files (if non-empty, journal stays
    /// `RollingBack` for `recover`).
    pub(super) fn rollback(
        &self,
        ctx: &mut JournalCtx<'_>,
        reason: &str,
        initial_unrestored: Option<String>,
        not_restored: &mut Vec<String>,
    ) -> Result<(), WritebackError> {
        if let Some(p) = initial_unrestored
            && !not_restored.contains(&p)
        {
            not_restored.push(p);
        }
        if !validate_journal_names(ctx.journal) {
            return Err(WritebackError::Journal("invalid registered names in journal".into()));
        }
        ctx.journal.state = JournalState::RollingBack;
        ctx.journal.outcome = Some(reason.to_string());
        self.write_journal_checked(ctx.jdir, ctx.journal).map_err(|e| io_err("write RollingBack", e))?;

        // Normalize any in-flight operation (e.g. M3..M4, D1..D2, A2..A3) before restoring.
        let mut norm_state = RecoverLists::default();
        self.cleanup_registered_in_rollback(ctx, &mut norm_state, not_restored);

        for k in (0..ctx.journal.ops.len()).rev() {
            let rel = ctx.journal.ops[k].path.clone();
            if not_restored.contains(&rel) {
                continue;
            }
            if ctx.journal.ops[k].status != OpStatus::Done && is_initial_phase(ctx.journal.ops[k].phase) {
                continue;
            }
            match self.class_of(ctx, k) {
                TargetClass::Old => {
                    if ctx.journal.ops[k].status == OpStatus::Done {
                        ctx.journal.ops[k].status = OpStatus::Kept;
                        self.write_journal_checked(ctx.jdir, ctx.journal).map_err(|e| io_err("write Kept in rollback", e))?;
                    }
                    continue;
                }
                TargetClass::Other if Writer::is_nowhere(ctx, k) => {
                    not_restored.push(rel);
                    continue;
                }
                TargetClass::Other => {
                    ctx.journal.ops[k].status = OpStatus::Kept;
                    self.write_journal_checked(ctx.jdir, ctx.journal).map_err(|e| io_err("write Kept in rollback", e))?;
                    continue;
                }
                TargetClass::Unreadable => {
                    // It got no further than the new content beside the file, which is gone again: the
                    // file itself was never moved.
                    let op = &ctx.journal.ops[k];
                    let aside = join_rel(&ctx.journal.root, &rel_beside(&rel, &op.old));
                    let begun = op.status != OpStatus::Pending
                        || op.phase != Phase::M1
                        || !fs::symlink_metadata(aside).is_err_and(|e| journal::is_absent(&e));
                    if begun || !Writer::folder_there(ctx, k) {
                        not_restored.push(rel);
                    }
                    continue;
                }
                TargetClass::New => {}
            }
            match self.execute_op(ctx, k, Direction::Restore) {
                Ok(StepResult::Done) => {
                    #[cfg(test)]
                    self.maybe_crash(CrashPoint::InRollbackAfter(k))?;
                }
                // Its folder went away since the look at it.
                Ok(StepResult::Conflict) if Writer::out_of_sight(ctx, k) => not_restored.push(rel),
                Ok(StepResult::Conflict) => {
                    ctx.journal.ops[k].status = OpStatus::Kept;
                    self.write_journal_checked(ctx.jdir, ctx.journal).map_err(|e| io_err("write Kept after conflict", e))?;
                }
                Ok(StepResult::Busy { .. }) | Err(WritebackError::Io { .. }) => {
                    if !not_restored.contains(&rel) {
                        not_restored.push(rel);
                    }
                }
                Err(other) => return Err(other),
            }
        }

        // Final cleanup of registered tmp/rtmp and old (respecting P2: never delete old while T is absent).
        self.cleanup_registered_in_rollback(ctx, &mut norm_state, not_restored);

        // Verify no registered tmp/rtmp/old remains on disk before writing a terminal state.
        collect_residual_temp_ops(ctx.journal, not_restored);
        self.sync_renamed(ctx.journal, not_restored);
        if not_restored.is_empty() && !Writer::still_there(ctx) {
            // What it looked like where the folder used to be says nothing about its files.
            not_restored.extend(ctx.journal.ops.iter().map(|op| op.path.clone()));
        }

        if not_restored.is_empty() {
            let created = ctx.journal.created_dirs.clone();
            prune_empty_dirs(&ctx.journal.root, &created);
            ctx.journal.state = JournalState::RolledBack;
            ctx.journal.outcome = Some(reason.to_string());
            self.write_journal_checked(ctx.jdir, ctx.journal).map_err(|e| io_err("write RolledBack", e))?;
        }
        Ok(())
    }

    fn cleanup_registered_in_rollback(&self, ctx: &mut JournalCtx<'_>, state: &mut RecoverLists, not_restored: &mut Vec<String>) {
        for k in 0..ctx.journal.ops.len() {
            let rel = ctx.journal.ops[k].path.clone();
            let rel_dir = rel.rsplit_once('/').map(|(p, _)| p).unwrap_or("");
            let target = join_rel(&ctx.journal.root, &rel);
            let parent = target.parent().unwrap_or(&ctx.journal.root).to_path_buf();
            let tmp_path = parent.join(&ctx.journal.ops[k].tmp);
            let rtmp_path = parent.join(&ctx.journal.ops[k].rtmp);
            let old_path = parent.join(&ctx.journal.ops[k].old);

            if fs::symlink_metadata(&old_path).is_ok() {
                if fs::symlink_metadata(&target).is_ok() {
                    if self.normalize_t_and_o(ctx, k, state).is_err() && !not_restored.contains(&rel) {
                        not_restored.push(rel.clone());
                    }
                } else {
                    // P2: T absent, O present -> must put back, never delete.
                    self.fire_place(k, &target);
                    match self.put_back(ctx, k, rel_dir, &old_path, &target) {
                        Ok(()) => {
                            if self.remove_placed(ctx, k, &old_path).is_err() && !not_restored.contains(&rel) {
                                not_restored.push(rel.clone());
                            }
                        }
                        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                            if self.normalize_t_and_o(ctx, k, state).is_err() && !not_restored.contains(&rel) {
                                not_restored.push(rel.clone());
                            }
                        }
                        Err(_) => {
                            if !not_restored.contains(&rel) {
                                not_restored.push(rel.clone());
                            }
                        }
                    }
                }
            }
            for p in &state.not_restored {
                if !not_restored.contains(p) {
                    not_restored.push(p.clone());
                }
            }
            if self.remove_registered_file(ctx, k, &tmp_path).is_err() && !not_restored.contains(&rel) {
                not_restored.push(rel.clone());
            }
            if self.remove_registered_file(ctx, k, &rtmp_path).is_err() && !not_restored.contains(&rel) {
                not_restored.push(rel.clone());
            }
        }
    }

    /// [`Self::recover_each`] with the first problem in place of what the other journals came to.
    #[cfg(test)]
    pub(crate) fn recover(&self, journal_root: &Path) -> Result<Vec<Recovered>, WritebackError> {
        let mut results = Vec::new();
        let mut unreadable = Vec::new();
        for (id, result) in self.recover_each(journal_root, |_| true)? {
            match result {
                Ok(done) => results.push(done),
                Err(WritebackError::Journal(why)) if why == UNREADABLE => unreadable.push(id),
                Err(error) => return Err(error),
            }
        }
        if !unreadable.is_empty() {
            return Err(WritebackError::Journal(format!("unreadable journals: {}", unreadable.join(", "))));
        }
        Ok(results)
    }

    /// Ends every unfinished write-back under `journal_root`, each on its own: one that cannot be read
    /// or ended says so under its id and keeps none of the others from being told. One that nobody
    /// `wanted` any more is never carried on, only taken back.
    #[allow(clippy::type_complexity)]
    pub(crate) fn recover_each(
        &self,
        journal_root: &Path,
        wanted: impl Fn(&str) -> bool,
    ) -> Result<Vec<(String, Result<Recovered, WritebackError>)>, WritebackError> {
        let items = journal::list_unfinished(journal_root).map_err(|e| io_err("list unfinished journals", e))?;
        let mut results = Vec::new();

        for (jdir, loaded) in items {
            let id = jdir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            match loaded {
                Ok(journal) if !validate_journal_names(&journal) => results.push((id, Err(WritebackError::Journal(UNREADABLE.into())))),
                Ok(mut journal) => {
                    let result = self.recover_one(&jdir, &mut journal, wanted(&id));
                    results.push((id, result));
                }
                Err(_) => {
                    if is_leftover_journal_dir(&jdir) && discard_dir(&jdir).is_ok() {
                        crate::logging::info("LOCAL", "清掉一个没开始写回的日志目录", serde_json::json!({ "dir": jdir.to_string_lossy() }));
                        continue;
                    }
                    results.push((id, Err(WritebackError::Journal(UNREADABLE.into()))));
                }
            }
        }
        Ok(results)
    }

    fn recover_one(&self, jdir: &Path, journal: &mut Journal, wanted: bool) -> Result<Recovered, WritebackError> {
        let real_root = match git_run::realpath(&journal.root) {
            Ok(real) if self.is_home(&real) => real,
            Ok(_) => return Err(WritebackError::Elsewhere(half_written(journal))),
            Err(_) if fs::metadata(&journal.root).is_err_and(|e| journal::is_absent(&e)) => {
                return Err(WritebackError::Elsewhere(half_written(journal)));
            }
            Err(e) => return Err(WritebackError::Journal(format!("cannot resolve journal root: {e}"))),
        };
        let mut ctx = JournalCtx { jdir, real_root: &real_root, journal };

        let mut state = RecoverLists::default();

        // Step 0: Clean any registered pre-write hard-link probe files.
        let probes = ctx.journal.probes.clone();
        for probe in &probes {
            let pdir = if probe.dir.is_empty() { ctx.journal.root.clone() } else { join_rel(&ctx.journal.root, &probe.dir) };
            let dst_path = pdir.join(&probe.dst);
            let src_path = pdir.join(&probe.src);
            if self.remove_probe_file(ctx.jdir, &dst_path)? {
                let rel_name = if probe.dir.is_empty() { probe.dst.clone() } else { format!("{}/{}", probe.dir, probe.dst) };
                state.tmp_removed.push(rel_name);
            }
            if self.remove_probe_file(ctx.jdir, &src_path)? {
                let rel_name = if probe.dir.is_empty() { probe.src.clone() } else { format!("{}/{}", probe.dir, probe.src) };
                state.tmp_removed.push(rel_name);
            }
        }

        if ctx.journal.state == JournalState::Probing {
            ctx.journal.state = JournalState::Recovered;
            ctx.journal.outcome = Some("restored".to_string());
            journal::write(ctx.jdir, ctx.journal).map_err(|e| io_err("write recovered probing", e))?;
            return Ok(Recovered {
                id: ctx.journal.id.clone(),
                forward: false,
                completed: state.completed,
                restored: state.restored,
                kept_user: state.kept_user,
                not_restored: state.not_restored,
                tmp_removed: state.tmp_removed,
                rescued: state.rescued,
                from_backup: state.from_backup,
                lost: state.lost,
                left: state.left,
            });
        }

        // Ops with a temporary file left where it is, see `keep_twins`.
        let mut twins: BTreeSet<String> = BTreeSet::new();

        // Step 1: Normalize on-disk state for every op (N1 / N2 / N3a / N3b / N4 + tmp/rtmp).
        for k in 0..ctx.journal.ops.len() {
            let rel = ctx.journal.ops[k].path.clone();
            let rel_dir = rel.rsplit_once('/').map(|(p, _)| p).unwrap_or("");
            let target = join_rel(&ctx.journal.root, &rel);
            let parent = target.parent().unwrap_or(&ctx.journal.root).to_path_buf();
            let tmp_name = ctx.journal.ops[k].tmp.clone();
            let old_name = ctx.journal.ops[k].old.clone();
            let rtmp_name = ctx.journal.ops[k].rtmp.clone();
            let tmp_path = parent.join(&tmp_name);
            let old_path = parent.join(&old_name);
            let rtmp_path = parent.join(&rtmp_name);

            let twin = if ctx.journal.ops[k].by_rename {
                self.keep_twins(&mut ctx, k, [&old_path, &tmp_path, &rtmp_path])
            } else {
                Ok(Vec::new())
            };
            if let Err(WritebackError::Io { .. }) = twin {
                // Not readable now: nothing can be said about it, so nothing is deleted.
                if !state.not_restored.contains(&rel) {
                    state.not_restored.push(rel);
                }
                continue;
            }
            let twin = twin?;
            ctx.journal.ops[k].left = twin.iter().map(|name| rel_beside(&rel, name)).collect();
            if !twin.is_empty() {
                state.left.extend(ctx.journal.ops[k].left.iter().cloned());
                for r in &ctx.journal.ops[k].rescued {
                    if !state.rescued.contains(r) {
                        state.rescued.push(r.clone());
                    }
                }
                twins.insert(rel);
                continue;
            }

            if self.make_anew_if_lost(&mut ctx, k, &target, [&old_path, &tmp_path, &rtmp_path])? {
                if ctx.journal.ops[k].mark != Some(Mark::Lost) && fs::symlink_metadata(&target).is_err() {
                    state.not_restored.push(rel);
                }
                continue;
            }

            let o_exists = fs::symlink_metadata(&old_path).is_ok();
            if o_exists {
                let t_exists = fs::symlink_metadata(&target).is_ok();
                if !t_exists {
                    // N1: T absent, O present -> put O back to T without clobbering.
                    self.fire_place(k, &target);
                    match self.put_back(&mut ctx, k, rel_dir, &old_path, &target) {
                        Ok(()) => {
                            if self.remove_placed(&ctx, k, &old_path).is_ok() {
                                state.tmp_removed.push(rel_beside(&rel, &old_name));
                            } else if !state.not_restored.contains(&rel) {
                                state.not_restored.push(rel.clone());
                            }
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
                from_backup: state.from_backup,
                lost: state.lost,
                left: state.left,
            });
        }

        // Step 2: Classify every op by its forward definition.
        let mut classes: Vec<TargetClass> = Vec::with_capacity(ctx.journal.ops.len());
        for k in 0..ctx.journal.ops.len() {
            classes.push(self.class_of(&ctx, k));
        }

        // Step 3: Decide direction (forward vs restore).
        // An op with twins cannot be worked on: it goes along only if it is done already.
        let twins_done = ctx.journal.ops.iter().zip(&classes).all(|(op, cls)| *cls == TargetClass::New || !twins.contains(&op.path));
        let should_forward = wanted && ctx.journal.state == JournalState::Prepared && !classes.contains(&TargetClass::Other) && twins_done;
        if should_forward && classes.contains(&TargetClass::Unreadable) {
            // Whether it can go on is not known yet: everything stays as it is until the next look.
            let unread = ctx.journal.ops.iter().zip(&classes).filter(|(_, class)| **class == TargetClass::Unreadable);
            state.not_restored.extend(unread.map(|(op, _)| op.path.clone()));
            return Ok(Recovered {
                id: ctx.journal.id.clone(),
                forward: false,
                completed: state.completed,
                restored: state.restored,
                kept_user: state.kept_user,
                not_restored: state.not_restored,
                tmp_removed: state.tmp_removed,
                rescued: state.rescued,
                from_backup: state.from_backup,
                lost: state.lost,
                left: state.left,
            });
        }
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
                    StepResult::Conflict | StepResult::Busy { putback_failed: false } => {
                        switched_to_restore = true;
                        break;
                    }
                    StepResult::Busy { putback_failed: true } => {
                        if !state.not_restored.contains(&rel) {
                            state.not_restored.push(rel);
                        }
                        for r in &ctx.journal.ops[k].rescued {
                            if !state.rescued.contains(r) {
                                state.rescued.push(r.clone());
                            }
                        }
                        ctx.journal.state = JournalState::RollingBack;
                        journal::write(ctx.jdir, ctx.journal).map_err(|e| io_err("write RollingBack after putback failure", e))?;
                        return Ok(Recovered {
                            id: ctx.journal.id.clone(),
                            forward: false,
                            completed: Vec::new(),
                            restored: state.restored,
                            kept_user: state.kept_user,
                            not_restored: state.not_restored,
                            tmp_removed: state.tmp_removed,
                            rescued: state.rescued,
                            from_backup: state.from_backup,
                            lost: state.lost,
                            left: state.left,
                        });
                    }
                }
            }

            if !switched_to_restore {
                if !Writer::still_there(&ctx) {
                    return Err(WritebackError::Elsewhere(half_written(ctx.journal)));
                }
                collect_residual_temp_ops(ctx.journal, &mut state.not_restored);
                state.not_restored.retain(|p| !twins.contains(p));
                self.sync_renamed(ctx.journal, &mut state.not_restored);
                if state.not_restored.is_empty() {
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
                        from_backup: state.from_backup,
                        lost: state.lost,
                        left: state.left,
                    });
                }
                journal::write(ctx.jdir, ctx.journal).map_err(|e| io_err("write unfinished forward", e))?;
                return Ok(Recovered {
                    id: ctx.journal.id.clone(),
                    forward: false,
                    completed: state.completed,
                    restored: state.restored,
                    kept_user: state.kept_user,
                    not_restored: state.not_restored,
                    tmp_removed: state.tmp_removed,
                    rescued: state.rescued,
                    from_backup: state.from_backup,
                    lost: state.lost,
                    left: state.left,
                });
            }
            went_forward = false;
            state.completed.clear();
        }

        // Restore direction.
        ctx.journal.state = JournalState::RollingBack;
        journal::write(ctx.jdir, ctx.journal).map_err(|e| io_err("write RollingBack in recover", e))?;

        // Before entering the restore loop, retry N1 for any op with T absent and O present.
        for k in 0..ctx.journal.ops.len() {
            let rel = ctx.journal.ops[k].path.clone();
            let rel_dir = rel.rsplit_once('/').map(|(p, _)| p).unwrap_or("");
            let target = join_rel(&ctx.journal.root, &rel);
            let parent = target.parent().unwrap_or(&ctx.journal.root).to_path_buf();
            let old_name = ctx.journal.ops[k].old.clone();
            let old_path = parent.join(&old_name);
            if fs::symlink_metadata(&old_path).is_ok() && fs::symlink_metadata(&target).is_err() {
                self.fire_place(k, &target);
                match self.put_back(&mut ctx, k, rel_dir, &old_path, &target) {
                    Ok(()) => {
                        if self.remove_placed(&ctx, k, &old_path).is_ok() {
                            state.tmp_removed.push(rel_beside(&rel, &old_name));
                        } else if !state.not_restored.contains(&rel) {
                            state.not_restored.push(rel);
                        }
                    }
                    Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                        self.normalize_t_and_o(&mut ctx, k, &mut state)?;
                    }
                    Err(_) => {
                        if !state.not_restored.contains(&rel) {
                            state.not_restored.push(rel);
                        }
                    }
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
                from_backup: state.from_backup,
                lost: state.lost,
                left: state.left,
            });
        }

        for k in (0..ctx.journal.ops.len()).rev() {
            let rel = ctx.journal.ops[k].path.clone();
            match self.class_of(&ctx, k) {
                _ if ctx.journal.ops[k].mark == Some(Mark::Lost) => state.lost.push(rel),
                TargetClass::Unreadable => {
                    if !state.not_restored.contains(&rel) {
                        state.not_restored.push(rel);
                    }
                }
                TargetClass::Old => {
                    ctx.journal.ops[k].status = OpStatus::RolledBack;
                    if ctx.journal.ops[k].mark == Some(Mark::FromBackup) {
                        state.from_backup.push(rel);
                    }
                }
                cls if cls == TargetClass::Other || twins.contains(&rel) => {
                    ctx.journal.ops[k].status = OpStatus::Kept;
                    if !state.kept_user.contains(&rel) {
                        state.kept_user.push(rel);
                    }
                }
                _ => match self.execute_op(&mut ctx, k, Direction::Restore)? {
                    StepResult::Done => {
                        state.restored.push(rel);
                    }
                    // Its folder went away since the look at it.
                    StepResult::Conflict if Writer::out_of_sight(&ctx, k) => state.not_restored.push(rel),
                    StepResult::Conflict => {
                        ctx.journal.ops[k].status = OpStatus::Kept;
                        if !state.kept_user.contains(&rel) {
                            state.kept_user.push(rel);
                        }
                    }
                    StepResult::Busy { putback_failed } => {
                        if !state.not_restored.contains(&rel) {
                            state.not_restored.push(rel);
                        }
                        if putback_failed {
                            for r in &ctx.journal.ops[k].rescued {
                                if !state.rescued.contains(r) {
                                    state.rescued.push(r.clone());
                                }
                            }
                            journal::write(ctx.jdir, ctx.journal).map_err(|e| io_err("write RollingBack in restore", e))?;
                            return Ok(Recovered {
                                id: ctx.journal.id.clone(),
                                forward: false,
                                completed: state.completed,
                                restored: state.restored,
                                kept_user: state.kept_user,
                                not_restored: state.not_restored,
                                tmp_removed: state.tmp_removed,
                                rescued: state.rescued,
                                from_backup: state.from_backup,
                                lost: state.lost,
                                left: state.left,
                            });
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

        if !Writer::still_there(&ctx) {
            return Err(WritebackError::Elsewhere(half_written(ctx.journal)));
        }
        collect_residual_temp_ops(ctx.journal, &mut state.not_restored);
        state.not_restored.retain(|p| !twins.contains(p));
        self.sync_renamed(ctx.journal, &mut state.not_restored);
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
            from_backup: state.from_backup,
            lost: state.lost,
            left: state.left,
        })
    }

    /// A power cut in the middle of a rename can also leave a file on a FAT volume under neither name. On
    /// any volume another folder can be in the place of the one that has it.
    /// If the user's is lost that way, the one from before the write-back gets the name again, unless it
    /// is taken, and all of the write-back is undone (the journal is RollingBack then). Somebody may
    /// just as well have deleted it in that moment; a file too many does no harm. What became of it is
    /// in the mark of the op. Returns whether the op has been dealt with; it has not succeeded if the
    /// target is still absent and the mark is not `Lost`.
    fn make_anew_if_lost(&self, ctx: &mut JournalCtx<'_>, k: usize, target: &Path, registered: [&Path; 3]) -> Result<bool, WritebackError> {
        let [old_path, tmp_path, rtmp_path] = registered;
        let absent = |path: &Path| matches!(fs::symlink_metadata(path), Err(e) if is_absent(&e));
        if !absent(target) {
            // What was being put back is there, or somebody made a new one.
            if matches!(ctx.journal.ops[k].mark, Some(Mark::PuttingBack | Mark::Lost)) {
                ctx.journal.ops[k].mark = None;
            }
            return Ok(false);
        }
        let op = ctx.journal.ops[k].clone();
        // Between moving the target aside and the end of the op the user's file has a name for sure.
        let under_way = op.kind == OpKind::Modify && matches!(op.phase, Phase::M1 | Phase::M2 | Phase::M3 | Phase::M5);
        let folder_there =
            target.parent().is_some_and(Path::is_dir) && check_parents_live(&ctx.journal.root, ctx.real_root, &op.path).is_ok();
        if !(under_way || op.mark.is_some()) || !absent(old_path) || !folder_there {
            return Ok(false);
        }
        for path in [tmp_path, rtmp_path] {
            self.remove_registered_file(ctx, k, path)?;
        }
        let image = op.pre.as_ref().map(|rel| blob_id_file(&ctx.jdir.join(rel))).transpose();
        let image = image.map_err(|e| io_err("read the backup", e))?.flatten();
        let intact = image.is_some() && image == op.old_hash;
        ctx.journal.state = JournalState::RollingBack;
        ctx.journal.ops[k].mark = Some(if intact { Mark::FromBackup } else { Mark::Lost });
        journal::write(ctx.jdir, ctx.journal).map_err(|e| io_err("write lost file", e))?;
        let fields = serde_json::json!({ "target": target.to_string_lossy() });
        if !intact {
            crate::logging::error("LOCAL", "断电后文件不见了，备份也没有或坏了", fields);
            return Ok(true);
        }
        let img_rel = op.pre.as_deref().unwrap_or_default();
        self.stage_image(ctx, k, img_rel, rtmp_path, None, op.old_mode.unwrap_or(MODE_FILE), op.old_hash.as_deref())?;
        self.fire_place(k, target);
        let rel_dir = op.path.rsplit_once('/').map(|(p, _)| p).unwrap_or("");
        let placed = self.place_no_clobber(ctx, k, rel_dir, rtmp_path, target);
        // Only a rename that succeeded has taken it away. What stays is seen before the journal is closed.
        let _ = self.remove_registered_file(ctx, k, rtmp_path);
        match placed {
            Ok(()) => crate::logging::warn("LOCAL", "断电后文件不见了，已从备份恢复", fields),
            // Somebody made one meanwhile: that is the user's version.
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => ctx.journal.ops[k].mark = None,
            Err(_) => {}
        }
        Ok(true)
    }

    /// A power cut in the middle of a rename can leave a file on a FAT volume under both names, with
    /// one content on the disk for the two: deleting either then ruins the other, and nothing here can
    /// tell that from two files that are merely equal. So a registered file equal to the one at the
    /// target stays, and so does the target. The other registered files of the op go as usual, unknown
    /// content to `rescued/`. Returns the names of the twins. (Empty files share nothing.)
    fn keep_twins(&self, ctx: &mut JournalCtx<'_>, k: usize, registered: [&Path; 3]) -> Result<Vec<String>, WritebackError> {
        let target = join_rel(&ctx.journal.root, &ctx.journal.ops[k].path);
        let content = |path: &Path| match fs::symlink_metadata(path) {
            Ok(meta) if meta.is_file() && meta.len() > 0 => blob_id_file(path).map_err(|e| io_err("hash registered file", e)),
            _ => Ok(None),
        };
        let mut twins = Vec::new();
        for path in registered {
            // The target is read only when there is something to compare it with.
            if let Some(hash) = content(path)?
                && content(&target)?.as_ref() == Some(&hash)
            {
                twins.push(path);
            }
        }
        if twins.is_empty() {
            return Ok(Vec::new());
        }
        for path in registered {
            if !twins.contains(&path) {
                self.remove_registered_file(ctx, k, path)?;
            }
        }
        let left: Vec<_> = twins.iter().filter_map(|p| Some(p.file_name()?.to_string_lossy().into_owned())).collect();
        crate::logging::warn(
            "LOCAL",
            "断电后同一个文件有两个名字，都留着没删",
            serde_json::json!({ "target": target.to_string_lossy(), "left": left }),
        );
        Ok(left)
    }

    fn normalize_t_and_o(&self, ctx: &mut JournalCtx<'_>, k: usize, state: &mut RecoverLists) -> Result<(), WritebackError> {
        let rel = ctx.journal.ops[k].path.clone();
        let rel_dir = rel.rsplit_once('/').map(|(p, _)| p).unwrap_or("");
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
        // While T cannot be read nobody knows whose it is: O stays where it is until then.
        if dir_new.is_some() && self.is_still(&target, &dir_new).map_err(|e| io_err("read target in recover", e))? {
            // N3a: T == new (our placed content), O == user's version -> follow M5/M6 to restore O to T.
            let m5_path = if ctx.journal.ops[k].dir == Direction::Forward { &rtmp_path } else { &tmp_path };
            if fs::symlink_metadata(m5_path).is_ok() {
                let _ = self.remove_registered_file(ctx, k, m5_path)?;
            }
            self.move_aside(ctx, k, &target, m5_path).map_err(|e| io_err("N3a move T aside", e))?;
            let m5_hash = blob_id_file(m5_path).map_err(|e| io_err("N3a verify m5", e))?;
            if m5_hash == dir_new {
                let _ = self.remove_registered_file(ctx, k, m5_path)?;
                match self.place_no_clobber(ctx, k, rel_dir, &old_path, &target) {
                    Ok(()) => {
                        self.remove_placed(ctx, k, &old_path).map_err(|e| io_err("N3a remove old link", e))?;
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
                match self.place_no_clobber(ctx, k, rel_dir, m5_path, &target) {
                    Ok(()) => {
                        let _ = self.remove_placed(ctx, k, m5_path);
                    }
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
