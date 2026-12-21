use std::fs;
use std::io;
use std::path::Path;

use crate::local::journal::{self, Direction, Journal, JournalState, OpStatus, blob_id_file};
use crate::orchestrator::git_run;

#[cfg(test)]
use super::CrashPoint;
use super::helpers::{classify_target, io_err, join_rel, prune_empty_dirs, rel_beside};
use super::{JournalCtx, Placed, RecoverLists, Recovered, StepResult, TargetClass, WritebackError, Writer};

impl Writer {
    /// Explicit rollback (never called from Drop). Returns the list of paths that could not be
    /// restored (if non-empty, journal stays `RollingBack` for `recover`).
    pub(super) fn rollback(
        &self,
        ctx: &mut JournalCtx<'_>,
        reason: &str,
        initial_unrestored: Option<String>,
    ) -> Result<Vec<String>, WritebackError> {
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
