use std::fs;
use std::io;

use crate::local::journal::{self, Direction, OpKind, OpStatus, Phase, blob_id_file};

#[cfg(test)]
use super::CrashPoint;
#[cfg(unix)]
use super::helpers::apply_exec_bit;
use super::helpers::{check_parents_live, io_err, is_busy_error, join_rel, parent_rels, unix_mode};
use super::{JournalCtx, MODE_FILE, StepResult, WritebackError, Writer};

impl Writer {
    pub(super) fn ensure_planned_parents(&self, ctx: &mut JournalCtx<'_>, rel: &str) -> Result<(), WritebackError> {
        // Nothing is made where a link leads that took the place of a folder: `execute_op` refuses the op.
        if !Writer::still_there(ctx) || check_parents_live(&ctx.journal.root, ctx.real_root, rel).is_err() {
            return Ok(());
        }
        for pr in parent_rels(rel) {
            if !ctx.journal.planned_dirs.iter().any(|d| d == &pr) {
                continue;
            }
            let dir_path = join_rel(&ctx.journal.root, &pr);
            if dir_path.exists() {
                continue;
            }
            // On record already and not there: cut off right before it was made, or it is gone again.
            if !ctx.journal.created_dirs.iter().any(|d| d == &pr) {
                ctx.journal.created_dirs.push(pr.clone());
                journal::write(ctx.jdir, ctx.journal).map_err(|e| io_err("record created_dir", e))?;
                #[cfg(test)]
                self.maybe_crash(CrashPoint::AfterDirRecorded)?;
            }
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

    pub(super) fn execute_op(&self, ctx: &mut JournalCtx<'_>, k: usize, dir: Direction) -> Result<StepResult, WritebackError> {
        #[cfg(test)]
        if let Some(act) = &self.hooks.before_op {
            act(k, &ctx.journal.root);
        }
        if !Writer::still_there(ctx) {
            return Err(io_err("find the folder", io::Error::other("the folder is not where it was")));
        }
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

        // As in `exec_add`: never stage through a swapped parent link.
        if check_parents_live(&ctx.journal.root, ctx.real_root, &rel).is_err() {
            return Ok(StepResult::Conflict);
        }

        // M1: Stage new content beside target.
        let orig_mode = fs::symlink_metadata(&target).ok().map(|m| unix_mode(&m));
        self.stage_image(ctx, k, &img_rel, &stage_path, orig_mode, target_mode, exp_new.as_deref())?;
        #[cfg(test)]
        self.maybe_crash(CrashPoint::AfterStaged(k))?;
        ctx.journal.ops[k].phase = Phase::M1;
        journal::write(ctx.jdir, ctx.journal).map_err(|e| io_err("write M1", e))?;

        // M2: Early check (parents + target hash == exp_old) then move target aside to O.
        if check_parents_live(&ctx.journal.root, ctx.real_root, &rel).is_err() {
            let _ = self.remove_registered_file(ctx, k, &stage_path);
            return Ok(StepResult::Conflict);
        }
        match self.is_still(&target, &exp_old) {
            Ok(true) => {}
            changed => {
                let _ = self.remove_registered_file(ctx, k, &stage_path);
                // Not readable is not changed.
                return Ok(if changed.is_ok() { StepResult::Conflict } else { StepResult::Busy { putback_failed: false } });
            }
        }
        self.fire_move_aside(k, &target);
        if old_path.exists() {
            let _ = self.remove_registered_file(ctx, k, &stage_path);
            return Err(io_err("old path unexpectedly exists", io::Error::new(io::ErrorKind::AlreadyExists, "old exists")));
        }
        if let Err(err) = self.move_aside(ctx, k, &target, &old_path) {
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
        let rel_dir = rel.rsplit_once('/').map(|(p, _)| p).unwrap_or("");
        self.fire_place(k, &target);
        match self.place_no_clobber(ctx, k, rel_dir, &stage_path, &target) {
            Ok(()) => {}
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
                let putback_failed = match self.place_no_clobber(ctx, k, rel_dir, &old_path, &target) {
                    Ok(()) => self.remove_placed(ctx, k, &old_path).is_err(),
                    Err(e2) if e2.kind() == io::ErrorKind::AlreadyExists => self.remove_registered_file(ctx, k, &old_path).is_err(),
                    Err(_) => true,
                };
                let _ = self.remove_registered_file(ctx, k, &stage_path);
                if busy {
                    return Ok(StepResult::Busy { putback_failed });
                }
                return Err(io_err("place staged file", err));
            }
        }
        #[cfg(test)]
        self.maybe_crash(CrashPoint::AfterPlaced(k))?;
        ctx.journal.ops[k].phase = Phase::M3;
        journal::write(ctx.jdir, ctx.journal).map_err(|e| io_err("write M3", e))?;

        // M4: Verify O == exp_old.
        self.fire_verify(k, &old_path);
        let o_hash = blob_id_file(&old_path).map_err(|e| io_err("verify old file", e))?;
        if o_hash == exp_old {
            self.retry_io(k, || fs::remove_file(&old_path)).map_err(|e| io_err("remove verified old", e))?;
            let _ = self.remove_registered_file(ctx, k, &stage_path)?;
            #[cfg(test)]
            self.maybe_crash(CrashPoint::AfterOp(k))?;
            ctx.journal.ops[k].phase = Phase::M4;
            ctx.journal.ops[k].status = if dir == Direction::Forward { OpStatus::Done } else { OpStatus::RolledBack };
            journal::write(ctx.jdir, ctx.journal).map_err(|e| io_err("write M4", e))?;
            return Ok(StepResult::Done);
        }
        if o_hash.is_none() {
            // Gone is not changed: nobody knows what was in it, or whether this is still the same folder.
            // The file stays as it is, and is told, until the next look.
            let _ = self.remove_registered_file(ctx, k, &stage_path);
            return Ok(StepResult::Busy { putback_failed: true });
        }

        // M5: O != exp_old -> user saved right before move-aside; move T aside to m5_path and verify.
        self.fire_revert_move(k, &target);
        self.move_aside(ctx, k, &target, &m5_path).map_err(|e| io_err("M5 move target aside", e))?;
        let m5_hash = blob_id_file(&m5_path).map_err(|e| io_err("M5 verify", e))?;
        if m5_hash == exp_new {
            let _ = self.remove_registered_file(ctx, k, &m5_path)?;
            #[cfg(test)]
            self.maybe_crash(CrashPoint::InRevert(k))?;
            ctx.journal.ops[k].phase = Phase::M5;
            journal::write(ctx.jdir, ctx.journal).map_err(|e| io_err("write M5", e))?;

            #[cfg(test)]
            self.maybe_crash(CrashPoint::BeforePutBack(k))?;

            // M6: Put user's version O back to T without clobbering.
            self.fire_place(k, &target);
            match self.place_no_clobber(ctx, k, rel_dir, &old_path, &target) {
                Ok(()) => {
                    self.remove_placed(ctx, k, &old_path).map_err(|e| io_err("M6 remove old link", e))?;
                }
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
            match self.place_no_clobber(ctx, k, rel_dir, &m5_path, &target) {
                Ok(()) => {
                    let _ = self.remove_placed(ctx, k, &m5_path);
                }
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                    self.rescue_file(ctx, k, &m5_path)?;
                    let _ = self.retry_io(k, || fs::remove_file(&m5_path));
                }
                Err(e) => return Err(io_err("M5 restore newer user T", e)),
            }
            self.rescue_file(ctx, k, &old_path)?;
            self.retry_io(k, || fs::remove_file(&old_path)).map_err(|e| io_err("M5 remove rescued old", e))?;
        }

        let _ = self.remove_registered_file(ctx, k, &stage_path)?;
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
        match self.is_still(&target, &exp_old) {
            Ok(true) => {}
            Ok(false) => return Ok(StepResult::Conflict),
            Err(_) => return Ok(StepResult::Busy { putback_failed: false }),
        }
        self.fire_move_aside(k, &target);
        if old_path.exists() {
            return Err(io_err("old path exists before delete", io::Error::new(io::ErrorKind::AlreadyExists, "old exists")));
        }
        if let Err(err) = self.move_aside(ctx, k, &target, &old_path) {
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
        let rel_dir = rel.rsplit_once('/').map(|(p, _)| p).unwrap_or("");
        #[cfg(test)]
        self.maybe_crash(CrashPoint::InRevert(k))?;
        self.fire_place(k, &target);
        match self.put_back(ctx, k, rel_dir, &old_path, &target) {
            Ok(()) => {
                self.remove_placed(ctx, k, &old_path).map_err(|e| io_err("D3 remove old link", e))?;
            }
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
        let (img_rel, img_hash, stage_name, target_mode) = match dir {
            Direction::Forward => (
                ctx.journal.ops[k].post.clone().expect("add post image"),
                ctx.journal.ops[k].new_hash.clone(),
                ctx.journal.ops[k].tmp.clone(),
                ctx.journal.ops[k].new_mode.unwrap_or(MODE_FILE),
            ),
            Direction::Restore => (
                ctx.journal.ops[k].pre.clone().expect("delete pre image"),
                ctx.journal.ops[k].old_hash.clone(),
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
        self.stage_image(ctx, k, &img_rel, &stage_path, None, target_mode, img_hash.as_deref())?;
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
        let rel_dir = rel.rsplit_once('/').map(|(p, _)| p).unwrap_or("");
        self.fire_place(k, &target);
        match self.place_no_clobber(ctx, k, rel_dir, &stage_path, &target) {
            Ok(()) => {}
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
        }
        #[cfg(test)]
        self.maybe_crash(CrashPoint::AfterPlaced(k))?;
        ctx.journal.ops[k].phase = Phase::A2;
        journal::write(ctx.jdir, ctx.journal).map_err(|e| io_err("write A2", e))?;

        // A3: Remove staged link name S if still present.
        if fs::symlink_metadata(&stage_path).is_ok() {
            let s_hash = blob_id_file(&stage_path).map_err(|e| io_err("A3 hash staged file", e))?;
            let op = &ctx.journal.ops[k];
            let is_known = s_hash.is_some() && (s_hash == op.old_hash || s_hash == op.new_hash);
            if !is_known {
                self.rescue_file(ctx, k, &stage_path)?;
            }
            self.retry_io(k, || fs::remove_file(&stage_path)).map_err(|e| io_err("A3 remove staged file", e))?;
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
            match self.is_still(&target, &exp_hash) {
                Ok(true) => {}
                Ok(false) => return Ok(StepResult::Conflict),
                Err(_) => return Ok(StepResult::Busy { putback_failed: false }),
            }
            let meta = fs::symlink_metadata(&target).map_err(|e| io_err("chmod stat", e))?;
            let orig = meta.permissions().mode() & 0o777;
            let next = apply_exec_bit(orig, target_mode);
            match fs::set_permissions(&target, fs::Permissions::from_mode(next)) {
                // A volume without hard links often has no modes either: as on Windows, nothing to do.
                Err(e) if !ctx.journal.ops[k].by_rename => return Err(io_err("chmod set", e)),
                _ => {}
            }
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
}
