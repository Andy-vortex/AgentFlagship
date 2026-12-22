use std::fs;
use std::path::Path;

use crate::local::journal::{self, Direction, Journal, JournalState, OpStatus, blob_id_file};
use crate::orchestrator::git_run;

#[cfg(test)]
use super::CrashPoint;
use super::helpers::{
    classify_target, collect_residual_temp_ops, discard_dir, io_err, is_initial_phase, is_leftover_journal_dir, join_rel, prune_empty_dirs,
    rel_beside, validate_journal_names,
};
use super::{JournalCtx, Placed, RecoverLists, Recovered, StepResult, TargetClass, WritebackError, Writer};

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
        self.cleanup_registered_in_rollback(ctx, &mut norm_state, not_restored)?;

        for k in (0..ctx.journal.ops.len()).rev() {
            let rel = ctx.journal.ops[k].path.clone();
            if not_restored.contains(&rel) {
                continue;
            }
            if ctx.journal.ops[k].status != OpStatus::Done && is_initial_phase(ctx.journal.ops[k].phase) {
                continue;
            }
            let target = join_rel(&ctx.journal.root, &rel);
            let cls = classify_target(&ctx.journal.ops[k], &target);
            match cls {
                TargetClass::Old => {
                    if ctx.journal.ops[k].status == OpStatus::Done {
                        ctx.journal.ops[k].status = OpStatus::Kept;
                        self.write_journal_checked(ctx.jdir, ctx.journal).map_err(|e| io_err("write Kept in rollback", e))?;
                    }
                    continue;
                }
                TargetClass::Other => {
                    ctx.journal.ops[k].status = OpStatus::Kept;
                    self.write_journal_checked(ctx.jdir, ctx.journal).map_err(|e| io_err("write Kept in rollback", e))?;
                    continue;
                }
                TargetClass::New => {}
            }
            match self.execute_op(ctx, k, Direction::Restore) {
                Ok(StepResult::Done) => {
                    #[cfg(test)]
                    self.maybe_crash(CrashPoint::InRollbackAfter(k))?;
                }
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
        self.cleanup_registered_in_rollback(ctx, &mut norm_state, not_restored)?;

        // Verify no registered tmp/rtmp/old remains on disk before writing a terminal state.
        collect_residual_temp_ops(ctx.journal, not_restored);

        if not_restored.is_empty() {
            let created = ctx.journal.created_dirs.clone();
            prune_empty_dirs(&ctx.journal.root, &created);
            ctx.journal.state = JournalState::RolledBack;
            ctx.journal.outcome = Some(reason.to_string());
            self.write_journal_checked(ctx.jdir, ctx.journal).map_err(|e| io_err("write RolledBack", e))?;
        }
        Ok(())
    }

    /// Fails only at an injected crash: what cannot be cleaned up goes to `not_restored`.
    fn cleanup_registered_in_rollback(
        &self,
        ctx: &mut JournalCtx<'_>,
        state: &mut RecoverLists,
        not_restored: &mut Vec<String>,
    ) -> Result<(), WritebackError> {
        for k in 0..ctx.journal.ops.len() {
            let rel = ctx.journal.ops[k].path.clone();
            let rel_dir = rel.rsplit_once('/').map(|(p, _)| p).unwrap_or("");
            let target = join_rel(&ctx.journal.root, &rel);
            let parent = target.parent().unwrap_or(&ctx.journal.root).to_path_buf();
            let tmp_path = parent.join(&ctx.journal.ops[k].tmp);
            let rtmp_path = parent.join(&ctx.journal.ops[k].rtmp);
            let old_path = parent.join(&ctx.journal.ops[k].old);

            // First of all: with a claim open, what is at the target may be half a file.
            match self.settle_claim(ctx, k) {
                Ok(()) => {}
                #[cfg(test)]
                Err(e @ WritebackError::InjectedCrash(_)) => return Err(e),
                Err(_) => {
                    if !not_restored.contains(&rel) {
                        not_restored.push(rel);
                    }
                    continue;
                }
            }

            if fs::symlink_metadata(&old_path).is_ok() {
                if fs::symlink_metadata(&target).is_ok() {
                    if self.normalize_t_and_o(ctx, k, state).is_err() && !not_restored.contains(&rel) {
                        not_restored.push(rel.clone());
                    }
                } else {
                    // P2: T absent, O present -> must put back, never delete.
                    self.fire_place(k, &target);
                    match self.place_no_clobber(ctx, k, rel_dir, &old_path, &target)? {
                        Placed::Done => {
                            if self.remove_put_back(ctx, k, &old_path, &target).is_err() && !not_restored.contains(&rel) {
                                not_restored.push(rel.clone());
                            }
                        }
                        Placed::Taken => {
                            if self.normalize_t_and_o(ctx, k, state).is_err() && !not_restored.contains(&rel) {
                                not_restored.push(rel.clone());
                            }
                        }
                        Placed::Failed(_) => {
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
        Ok(())
    }

    pub(crate) fn recover(&self, journal_root: &Path) -> Result<Vec<Recovered>, WritebackError> {
        let items = journal::list_unfinished(journal_root).map_err(|e| io_err("list unfinished journals", e))?;
        let mut results = Vec::new();
        let mut unreadable = Vec::new();

        for (jdir, loaded) in items {
            match loaded {
                Ok(mut journal) => {
                    if !validate_journal_names(&journal) {
                        let name = jdir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                        unreadable.push(name);
                        continue;
                    }
                    let rec = self.recover_one(&jdir, &mut journal)?;
                    results.push(rec);
                }
                Err(_) => {
                    if is_leftover_journal_dir(&jdir) && discard_dir(&jdir).is_ok() {
                        crate::logging::info("LOCAL", "清掉一个没开始写回的日志目录", serde_json::json!({ "dir": jdir.to_string_lossy() }));
                        continue;
                    }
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
            });
        }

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

            // First of all: with a claim open, what is at the target may be half a file.
            match self.settle_claim(&mut ctx, k) {
                Ok(()) => {}
                Err(WritebackError::Io { .. }) => {
                    if !state.not_restored.contains(&rel) {
                        state.not_restored.push(rel);
                    }
                    continue;
                }
                Err(other) => return Err(other),
            }

            let o_exists = fs::symlink_metadata(&old_path).is_ok();
            if o_exists {
                let t_exists = fs::symlink_metadata(&target).is_ok();
                if !t_exists {
                    // N1: T absent, O present -> put O back to T without clobbering.
                    self.fire_place(k, &target);
                    match self.place_no_clobber(&mut ctx, k, rel_dir, &old_path, &target)? {
                        Placed::Done => {
                            if self.remove_put_back(&mut ctx, k, &old_path, &target).is_ok() {
                                state.tmp_removed.push(rel_beside(&rel, &old_name));
                            } else if !state.not_restored.contains(&rel) {
                                state.not_restored.push(rel.clone());
                            }
                        }
                        Placed::Taken => {
                            // T appeared concurrently -> handle as N2 / N3.
                            self.normalize_t_and_o(&mut ctx, k, &mut state)?;
                        }
                        Placed::Failed(_) => {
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
        let should_forward = ctx.journal.state == JournalState::Prepared && !classes.contains(&TargetClass::Other);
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
                        });
                    }
                }
            }

            if !switched_to_restore {
                collect_residual_temp_ops(ctx.journal, &mut state.not_restored);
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
                match self.place_no_clobber(&mut ctx, k, rel_dir, &old_path, &target)? {
                    Placed::Done => {
                        if self.remove_put_back(&mut ctx, k, &old_path, &target).is_ok() {
                            state.tmp_removed.push(rel_beside(&rel, &old_name));
                        } else if !state.not_restored.contains(&rel) {
                            state.not_restored.push(rel);
                        }
                    }
                    Placed::Taken => {
                        self.normalize_t_and_o(&mut ctx, k, &mut state)?;
                    }
                    Placed::Failed(_) => {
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
            });
        }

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

        collect_residual_temp_ops(ctx.journal, &mut state.not_restored);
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
        // The same without hard links: O was copied to T, and not removed yet.
        let put_back = ctx.journal.ops[k].exclusive && o_hash.is_some() && o_hash == blob_id_file(&target).ok().flatten();
        let o_is_known = put_back || o_hash.is_some() && (o_hash == dir_old || o_hash == dir_new);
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
                match self.place_no_clobber(ctx, k, rel_dir, &old_path, &target)? {
                    Placed::Done => {
                        self.remove_put_back(ctx, k, &old_path, &target).map_err(|e| io_err("N3a remove old link", e))?;
                        state.tmp_removed.push(rel_beside(&rel, &old_name));
                    }
                    Placed::Taken => {
                        let r = self.rescue_file(ctx, k, &old_path)?;
                        state.rescued.push(r);
                        self.retry_io(k, || fs::remove_file(&old_path)).map_err(|e| io_err("N3a remove rescued old", e))?;
                        state.tmp_removed.push(rel_beside(&rel, &old_name));
                    }
                    Placed::Failed(_) => {
                        if !state.not_restored.contains(&rel) {
                            state.not_restored.push(rel);
                        }
                    }
                }
            } else {
                // T changed before N3a moved it aside: put m5 back, rescue O.
                match self.place_no_clobber(ctx, k, rel_dir, m5_path, &target)? {
                    Placed::Done => {
                        let _ = self.remove_put_back(ctx, k, m5_path, &target);
                    }
                    Placed::Taken => {
                        let r = self.rescue_file(ctx, k, m5_path)?;
                        state.rescued.push(r);
                        let _ = self.retry_io(k, || fs::remove_file(m5_path));
                    }
                    Placed::Failed(e) => return Err(io_err("N3a restore m5", e)),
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
