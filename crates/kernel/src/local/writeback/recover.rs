use std::fs;
use std::io;
use std::path::Path;

use crate::local::journal::{self, Away, Direction, Journal, JournalState, Mark, OpKind, OpStatus, Phase, blob_id_file};
use crate::local::recognize::{Recognized, Stranger};
use crate::orchestrator::git_run;

#[cfg(test)]
use super::CrashPoint;
use super::guard::{Dropped, exists, is_apart};
use super::helpers::{
    check_parents_live, discard_dir, io_err, is_busy_error, is_in_the_way, is_leftover_journal_dir, join_rel, marks_to_give, probe_rel,
    rel_beside, validate_journal_names,
};
use super::look::{Run, begun, cut_off};
use super::{JournalCtx, MODE_FILE, Recovered, StepResult, TargetClass, WritebackError, Writer, half_written};

/// What [`Writer::recover_each`] says of a journal nobody can read.
pub(crate) const UNREADABLE: &str = "unreadable journal";

impl Writer {
    /// Explicit rollback (never called from Drop). Populates `not_restored` with any path that
    /// could not be restored or still has residual temp files (if non-empty, journal stays
    /// `RollingBack` for `recover`). Returns the first error of the disk that kept something from being restored, and
    /// the number of the first one that was not of the disk.
    pub(super) fn rollback(
        &self,
        ctx: &mut JournalCtx<'_>,
        reason: &str,
        initial_unrestored: Option<String>,
        not_restored: &mut Vec<String>,
    ) -> Result<(Option<io::Error>, Option<i32>), WritebackError> {
        if !validate_journal_names(ctx.journal) {
            return Err(WritebackError::Journal("invalid registered names in journal".into()));
        }
        ctx.journal.state = JournalState::RollingBack;
        ctx.journal.outcome = Some(reason.to_string());
        self.write_journal_checked(ctx.jdir, ctx.journal).map_err(|e| io_err("write RollingBack", e))?;

        self.refused.set(None);
        let mut run = Run::default();
        run.stuck.extend(initial_unrestored);
        for k in (0..ctx.journal.ops.len()).rev() {
            let done = self.tidy(ctx, k, true, &mut run).and_then(|()| {
                let stuck = run.stuck.contains(&ctx.journal.ops[k].path);
                if stuck { Ok(()) } else { self.take_back(ctx, k, true, &mut run) }
            });
            match done {
                Ok(()) => {}
                Err(e @ (WritebackError::Io { .. } | WritebackError::Journal(_))) => Writer::sticks(ctx, k, e, &mut run),
                Err(other) => return Err(other),
            }
        }
        let (error, refused) = match self.conclude(ctx, &mut run, true, reason) {
            Ok(told) => {
                not_restored.extend(told.not_restored);
                (told.error, told.refused)
            }
            Err(WritebackError::Elsewhere(_)) => {
                not_restored.extend(ctx.journal.ops.iter().map(|op| op.path.clone()));
                return Ok((None, None));
            }
            Err(other) => return Err(other),
        };
        let mut last = Run { kept_from: error, ..Run::default() };
        if let Some(WritebackError::Io { error, .. }) = run.broke {
            last.kept_from(error);
        }
        Ok((last.kept_from, refused))
    }

    fn sticks(ctx: &JournalCtx<'_>, k: usize, why: WritebackError, run: &mut Run) {
        let rel = ctx.journal.ops[k].path.clone();
        crate::logging::warn("LOCAL", "写回没能理好这个文件", serde_json::json!({ "path": rel, "error": format!("{why:?}") }));
        run.broken(why.at(&rel));
        run.stuck.insert(rel);
    }

    /// `done` of a recovery, for the op number `k`. Whatever is in the way of this file, or of its backup or its
    /// folder, is told of this file and keeps nobody from seeing to the others. Only while the journal can be
    /// written: nothing is done that is not on record.
    fn or_stuck(ctx: &JournalCtx<'_>, k: usize, done: Result<(), WritebackError>, run: &mut Run) -> Result<(), WritebackError> {
        match done {
            Err(e @ WritebackError::Io { .. }) if journal::write(ctx.jdir, ctx.journal).is_ok() => {
                Writer::sticks(ctx, k, e, run);
                Ok(())
            }
            done => done,
        }
    }

    /// [`Self::conclude`] of a recovery. An error that is not one of a file in use is told as such, once the
    /// others are seen to.
    fn end(&self, ctx: &mut JournalCtx<'_>, mut run: Run, reason: &str) -> Result<Recovered, WritebackError> {
        let told = self.conclude(ctx, &mut run, false, reason)?;
        match run.broke {
            Some(why) if !told.not_restored.is_empty() => Err(why),
            _ => Ok(told),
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
    #[cfg(test)]
    #[allow(clippy::type_complexity)]
    pub(crate) fn recover_each(
        &self,
        journal_root: &Path,
        wanted: impl Fn(&str) -> bool,
    ) -> Result<Vec<(String, Result<Recovered, WritebackError>)>, WritebackError> {
        self.recover_each_unless(Ok(&Recognized::unasked()), journal_root, wanted, |_| false)
    }

    /// [`Self::recover_each`], skipping every journal whose id satisfies `skip`: its `journal.json`
    /// and the user's files are left completely untouched while all other journals are settled normally.
    /// `known`: the folder they are ended in; without it every open one stays as it is.
    #[allow(clippy::type_complexity)]
    pub(crate) fn recover_each_unless(
        &self,
        known: Result<&Recognized, Stranger>,
        journal_root: &Path,
        wanted: impl Fn(&str) -> bool,
        skip: impl Fn(&str) -> bool,
    ) -> Result<Vec<(String, Result<Recovered, WritebackError>)>, WritebackError> {
        let items = journal::list_unfinished(journal_root).map_err(|e| io_err("list unfinished journals", e))?;
        let mut results = Vec::new();

        for (jdir, loaded) in items {
            let id = jdir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            if skip(&id) {
                continue;
            }
            match loaded {
                Ok(journal) if !validate_journal_names(&journal) => results.push((id, Err(WritebackError::Journal(UNREADABLE.into())))),
                Ok(mut journal) => {
                    let result = self.recover_one(known, &jdir, &mut journal, wanted(&id));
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

    fn recover_one(
        &self,
        known: Result<&Recognized, Stranger>,
        jdir: &Path,
        journal: &mut Journal,
        wanted: bool,
    ) -> Result<Recovered, WritebackError> {
        let real_root = match git_run::realpath(&journal.root) {
            Ok(real) if self.is_home(&real) => real,
            Ok(_) => return Err(WritebackError::Elsewhere(half_written(journal))),
            Err(_) if fs::metadata(&journal.root).is_err_and(|e| journal::is_absent(&e)) => {
                return Err(WritebackError::Elsewhere(half_written(journal)));
            }
            Err(e) => return Err(WritebackError::Journal(format!("cannot resolve journal root: {e}"))),
        };
        match known {
            Err(Stranger::Away) => return Err(WritebackError::Elsewhere(half_written(journal))),
            Err(why) => return Err(WritebackError::Stranger(why, half_written(journal))),
            Ok(known) if !known.holds(&journal.root) => return Err(WritebackError::Elsewhere(half_written(journal))),
            // The user may have said since that another folder is their project now: it is ended there, by the same
            // comparison of every file, and every step from here on asks for that one.
            Ok(known) if journal.root_identity.as_deref() != known.identity() => {
                if journal.root_identity.is_some() {
                    journal::mark_recognized_anew(jdir).map_err(|e| io_err("mark recognized anew", e))?;
                }
                journal.root_identity = known.identity().map(str::to_string);
                journal::write(jdir, journal).map_err(|e| io_err("write the folder of the journal", e))?;
            }
            Ok(_) => {}
        }
        self.refused.set(None);
        let mut ctx = JournalCtx { jdir, real_root: &real_root, journal };
        let mut run = Run { found: Some(ctx.journal.state), ..Run::default() };
        // For all of them before anything is written: what is known of one depends on the state the journal was
        // found in, and with the first change for any file that is another one.
        for k in 0..ctx.journal.ops.len() {
            self.note_away(&mut ctx, k, false, &run);
        }

        // Step 0: Clean any registered pre-write hard-link probe files. There is nothing else before `Prepared`.
        let mut away = Vec::new();
        for probe in ctx.journal.probes.clone() {
            let clear =
                Writer::still_there(&ctx) && check_parents_live(&ctx.journal.root, ctx.real_root, &probe_rel(&probe.dir, "x")).is_ok();
            if !clear || !join_rel(&ctx.journal.root, &probe.dir).is_dir() {
                // They went with the folder, if they were made: that is told.
                away.push(probe);
                continue;
            }
            for name in [&probe.dst, &probe.src] {
                let rel = probe_rel(&probe.dir, name);
                if self.remove_probe_file(ctx.jdir, &join_rel(&ctx.journal.root, &rel))? {
                    run.tmp_removed.push(rel);
                }
            }
        }
        ctx.journal.probes = away;
        if ctx.journal.state == JournalState::Probing || !wanted {
            // From here on it is only taken back.
            ctx.journal.state = JournalState::RollingBack;
            journal::write(ctx.jdir, ctx.journal).map_err(|e| io_err("write RollingBack in recover", e))?;
        }

        // Step 1: Normalize on-disk state for every op (N1 / N2 / N3a / N3b / N4 + tmp/rtmp).
        for k in 0..ctx.journal.ops.len() {
            let done = self.tidy(&mut ctx, k, false, &mut run);
            Writer::or_stuck(&ctx, k, done, &mut run)?;
        }
        if !run.stuck.is_empty() && ctx.journal.state == JournalState::Prepared {
            // Which way it goes is not known yet. On the way back the others do not wait for these.
            return self.end(&mut ctx, run, "restored");
        }

        // Step 2: Classify every op by its forward definition.
        let mut classes: Vec<TargetClass> = Vec::with_capacity(ctx.journal.ops.len());
        for k in 0..ctx.journal.ops.len() {
            classes.push(self.class_of(&ctx, k));
        }

        // Step 3: Decide direction (forward vs restore).
        // A file with two names cannot be worked on: it goes along only if it is done already.
        let twin = |k: usize| ctx.journal.ops[k].left.iter().any(|rel| !rel.ends_with('/'));
        let twins_done = classes.iter().enumerate().all(|(k, class)| *class == TargetClass::New || !twin(k));
        if ctx.journal.state == JournalState::Prepared && !classes.contains(&TargetClass::Other) && twins_done {
            if classes.contains(&TargetClass::Unreadable) {
                // Whether it can go on is not known yet: everything stays as it is until the next look.
                let unread = ctx.journal.ops.iter().zip(&classes).filter(|(_, class)| **class == TargetClass::Unreadable);
                run.stuck.extend(unread.map(|(op, _)| op.path.clone()));
                return self.end(&mut ctx, run, "restored");
            }
            if self.go_on(&mut ctx, &classes, &mut run)? {
                return self.end(&mut ctx, run, "forward");
            }
            run.completed.clear();
        }

        // Restore direction.
        ctx.journal.state = JournalState::RollingBack;
        journal::write(ctx.jdir, ctx.journal).map_err(|e| io_err("write RollingBack in recover", e))?;
        for k in (0..ctx.journal.ops.len()).rev() {
            if !run.stuck.contains(&ctx.journal.ops[k].path) {
                let done = self.take_back(&mut ctx, k, false, &mut run);
                Writer::or_stuck(&ctx, k, done, &mut run)?;
            }
        }
        self.end(&mut ctx, run, "restored")
    }

    /// Carries the rest of the write-back through. `false`: something of the user's came in between, and all
    /// of it is to be taken back.
    fn go_on(&self, ctx: &mut JournalCtx<'_>, classes: &[TargetClass], run: &mut Run) -> Result<bool, WritebackError> {
        for (k, &class) in classes.iter().enumerate() {
            let rel = ctx.journal.ops[k].path.clone();
            if class == TargetClass::New {
                // Kept until it was sure that nothing is taken back.
                let old = Writer::beside(ctx, k, |op| &op.old);
                match self.drop_name(ctx, k, &old) {
                    Ok(_) => ctx.journal.ops[k].status = OpStatus::Done,
                    // A program goes on writing in it, so it gets its name again, and all is taken back.
                    Err(e) if is_busy_error(&e) => return Ok(false),
                    Err(e) => return Err(io_err("remove old of a written file", e)),
                }
                continue;
            }
            let place = ctx.journal.ops[k].place().to_string();
            self.ensure_planned_parents(ctx, &place)?;
            self.free_names(ctx, k)?;
            let step = match self.execute_op(ctx, k, Direction::Forward) {
                Ok(step) => step,
                Err(e) if matches!(&e, WritebackError::Io { error, .. } if is_in_the_way(error)) && Writer::has_residue(ctx, k) => {
                    Writer::or_stuck(ctx, k, Err(e), run)?;
                    return Ok(false);
                }
                // It goes on from here the next time, an undo as well: nothing is known that speaks against it.
                Err(e) => return Err(e),
            };
            match step {
                StepResult::Done => run.completed.push(rel),
                StepResult::Conflict | StepResult::Busy { putback_failed: false } => return Ok(false),
                StepResult::Busy { putback_failed: true } => {
                    // What it left stays as it is; the others go back.
                    run.stuck.insert(rel);
                    return Ok(false);
                }
            }
        }
        Ok(true)
    }

    /// Puts on record what the op had under our names, if none of it is to be seen. With one of them in its place
    /// the folder is the one it was, unless that name was given again since.
    fn note_away(&self, ctx: &mut JournalCtx<'_>, k: usize, live: bool, run: &Run) {
        let there = Writer::folder_there(ctx, k);
        let op = &ctx.journal.ops[k];
        let target = join_rel(&ctx.journal.root, op.place());
        let mut here: Vec<String> = [&op.old, &op.tmp, &op.rtmp].into_iter().cloned().collect();
        here.retain(|name| there && exists(&target.with_file_name(name)));
        if here.iter().any(|name| !op.away.anew.contains(name)) {
            ctx.journal.ops[k].away = Away::default();
            return;
        }
        let state = run.found.unwrap_or(ctx.journal.state);
        let mut may = cut_off(&ctx.journal.ops, k, state);
        let op = &ctx.journal.ops[k];
        if live {
            // It is known what is there: `drop_stage` has it.
            may.temps.clear();
            may.old = may.old.filter(|_| !matches!(op.phase, Phase::M1 | Phase::D0));
        } else if there && state == JournalState::Prepared && op.status == OpStatus::Pending && op.dir == Direction::Forward {
            // On record after it was made, and nothing was done with it before the next record.
            let absent = !exists(&join_rel(&ctx.journal.root, op.place()));
            may.sure = op.phase == Phase::M1 || matches!(op.phase, Phase::A1 | Phase::D0 | Phase::D1) && absent;
            // One that is there as it was has never been moved.
            let never =
                op.phase == Phase::D0 && self.is_still(&join_rel(&ctx.journal.root, op.place()), &op.old_hash).is_ok_and(|same| same);
            may.old = may.old.filter(|_| !never);
        } else if there && op.dir == Direction::Restore && op.phase == Phase::A1 {
            may.sure = !exists(&join_rel(&ctx.journal.root, op.place()));
        }
        // On its way out it was moved aside, in whatever state the journal is by now, and it is nowhere here. Made anew
        // from the backup it looks as if nothing had happened: so that is kept on record.
        let set_aside =
            op.kind == OpKind::Delete && op.dir == Direction::Forward && op.status == OpStatus::Pending && op.phase == Phase::D1;
        may.sure |= there && set_aside && !exists(&target);
        may.temps.retain(|name| !here.contains(name));
        may.old = may.old.filter(|name| !here.contains(name));
        may.gone = !live && !there && may != Away::default();
        let away = &mut ctx.journal.ops[k].away;
        away.old = away.old.take().or(may.old);
        away.sure |= may.sure;
        away.gone |= may.gone;
        let more: Vec<String> = may.temps.into_iter().filter(|name| !away.temps.contains(name)).collect();
        away.temps.extend(more);
    }

    /// Brings what a step that was cut off left under our names in order. The user's file gets its own name
    /// again if that is free; one that is nowhere is made anew. Nothing here takes the member's content away:
    /// with it in place, the file from before stays where it is until the direction is known. Without its
    /// folder, or behind a link, nothing is touched.
    fn tidy(&self, ctx: &mut JournalCtx<'_>, k: usize, live: bool, run: &mut Run) -> Result<(), WritebackError> {
        let rel = ctx.journal.ops[k].path.clone();
        if live {
            self.note_away(ctx, k, true, run);
        }
        if !Writer::folder_there(ctx, k) {
            if begun(&ctx.journal.ops, k, live) && Writer::out_of_sight(ctx, k) {
                run.stuck.insert(rel);
            }
            return Ok(());
        }
        if let Err(error) = self.set_apart(ctx, k, !live) {
            // Not readable now: nothing can be said about it, so nothing is deleted.
            if let WritebackError::Io { error, .. } = error {
                run.kept_from(error);
            }
            run.stuck.insert(rel);
            return Ok(());
        }
        let target = join_rel(&ctx.journal.root, ctx.journal.ops[k].place());
        let [old, tmp, rtmp] = Writer::names(ctx, k);
        let op = &ctx.journal.ops[k];
        let has_old = exists(&old) && !is_apart(op, &op.old);
        if live && op.kind == OpKind::Modify && op.status == OpStatus::Pending && op.phase == Phase::M1 && !has_old {
            // It got no further than the new content beside the file: the file itself was never moved.
            ctx.journal.ops[k].phase = Phase::M0;
        }
        if !has_old && self.make_anew_if_lost(ctx, k, live, &target, run)? {
            return Ok(());
        }
        if has_old {
            let mut put = false;
            if !exists(&target) {
                // N1: T absent, O present -> put O back to T without clobbering.
                let op = &ctx.journal.ops[k];
                let placed = op.phase == Phase::M3 || op.phase == Phase::M2 && !exists(&tmp);
                if op.kind == OpKind::Modify && op.status == OpStatus::Pending && op.dir == Direction::Forward && placed {
                    // The new content had this name already, and somebody took it away: as in `make_anew_if_lost`
                    // the file is there again, all is undone, and they are told.
                    ctx.journal.state = JournalState::RollingBack;
                    ctx.journal.ops[k].mark = Some(Mark::FromBackup);
                    journal::write(ctx.jdir, ctx.journal).map_err(|e| io_err("write deleted file", e))?;
                }
                self.fire_place(k, &target);
                match self.put_back(ctx, k, &old, &target) {
                    Ok(()) => {
                        put = true;
                        if let Err(error) = self.remove_placed(ctx, k, &old) {
                            run.kept_from(error);
                            run.stuck.insert(rel.clone());
                        }
                    }
                    // T appeared concurrently -> handle as N2 / N3.
                    Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
                    Err(error) => {
                        // P2: leave O in place.
                        run.kept_from(error);
                        run.stuck.insert(rel.clone());
                        put = true;
                    }
                }
            }
            if !put {
                self.normalize_t_and_o(ctx, k, &target, &old, run)?;
            }
            if !exists(&old) {
                run.tmp_removed.push(rel_beside(&rel, &ctx.journal.ops[k].old));
            }
        }
        // Remove registered tmp and rtmp by exact name only.
        for path in [tmp, rtmp] {
            if self.remove_registered_file(ctx, k, &path)? {
                let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                run.tmp_removed.push(rel_beside(&rel, &name));
            }
        }
        Ok(())
    }

    /// Gives one file its content from before the write-back again, if it has the member's.
    fn take_back(&self, ctx: &mut JournalCtx<'_>, k: usize, live: bool, run: &mut Run) -> Result<(), WritebackError> {
        if live && !begun(&ctx.journal.ops, k, true) {
            return Ok(());
        }
        let rel = ctx.journal.ops[k].path.clone();
        match self.class_of(ctx, k) {
            TargetClass::Unreadable => {
                run.stuck.insert(rel);
                return Ok(());
            }
            TargetClass::New if begun(&ctx.journal.ops, k, live) && ctx.journal.ops[k].mark != Some(Mark::Lost) => {}
            _ => return Ok(()),
        }
        let kind = ctx.journal.ops[k].kind;
        if !matches!(kind, OpKind::Chmod | OpKind::Add) {
            if !Writer::folder_there(ctx, k) {
                run.stuck.insert(rel);
                return Ok(());
            }
            let old = Writer::beside(ctx, k, |op| &op.old);
            if exists(&old) && !is_apart(&ctx.journal.ops[k], &ctx.journal.ops[k].old) {
                // Its own file is still there: not a copy, but that one.
                let target = join_rel(&ctx.journal.root, ctx.journal.ops[k].place());
                self.swap_back(ctx, k, &target, &old, run)?;
                run.restored.push(rel);
                return Ok(());
            }
            if self.original(ctx, k).map_err(|e| io_err("read the backup", e))?.is_none() {
                crate::logging::error("LOCAL", "原来的文件没有了，备份也没有或坏了", serde_json::json!({ "path": rel }));
                ctx.journal.ops[k].mark = Some(Mark::Lost);
                return journal::write(ctx.jdir, ctx.journal).map_err(|e| io_err("write lost file", e));
            }
        }
        self.free_names(ctx, k)?;
        match self.execute_op(ctx, k, Direction::Restore)? {
            StepResult::Done => {
                run.restored.push(rel);
                #[cfg(test)]
                if live {
                    self.maybe_crash(CrashPoint::InRollbackAfter(k))?;
                }
            }
            // The user came first, or its folder went away: the last look tells.
            StepResult::Conflict => {}
            StepResult::Busy { .. } => {
                run.stuck.insert(rel);
            }
        }
        Ok(())
    }

    /// The file of the user is nowhere: a power cut in the middle of a rename can leave it on a FAT volume
    /// under neither name, on any volume another folder can be in the place of the one that has it, and
    /// somebody may have deleted it. Whatever it was, the write-back had it in hands, so the one from before
    /// it gets the name again, unless that is taken, and all of the write-back is undone (the journal is
    /// RollingBack then): a file too many does no harm. What became of it is in the mark of the op.
    /// Returns whether the op has been dealt with; it has not succeeded if the target is still absent and
    /// the mark is not `Lost`.
    fn make_anew_if_lost(
        &self,
        ctx: &mut JournalCtx<'_>,
        k: usize,
        live: bool,
        target: &Path,
        run: &mut Run,
    ) -> Result<bool, WritebackError> {
        if exists(target) {
            // What was being put back is there, or somebody made a new one.
            if matches!(ctx.journal.ops[k].mark, Some(Mark::PuttingBack | Mark::Lost)) {
                ctx.journal.ops[k].mark = None;
            }
            return Ok(false);
        }
        let in_hands = ctx.journal.ops[k].kind == OpKind::Modify && begun(&ctx.journal.ops, k, live);
        // Right in the middle of it the folder with the file may only be away for a moment.
        if !(in_hands || ctx.journal.ops[k].mark.is_some()) || live && Writer::is_nowhere(ctx, k) {
            return Ok(false);
        }
        self.free_names(ctx, k)?;
        let [_, tmp, rtmp] = Writer::names(ctx, k);
        for path in [&tmp, &rtmp] {
            self.remove_registered_file(ctx, k, path)?;
        }
        let image = self.original(ctx, k).map_err(|e| io_err("read the backup", e))?;
        ctx.journal.state = JournalState::RollingBack;
        ctx.journal.ops[k].mark = Some(if image.is_some() { Mark::FromBackup } else { Mark::Lost });
        journal::write(ctx.jdir, ctx.journal).map_err(|e| io_err("write lost file", e))?;
        let fields = serde_json::json!({ "target": target.to_string_lossy() });
        let Some(image) = image else {
            crate::logging::error("LOCAL", "文件不见了，备份也没有或坏了", fields);
            return Ok(true);
        };
        let (mode, hash) = (ctx.journal.ops[k].old_mode.unwrap_or(MODE_FILE), ctx.journal.ops[k].old_hash.clone());
        let marks = marks_to_give(&ctx.journal.ops[k].traits, Direction::Restore, None, Some(mode));
        self.stage_image(ctx, k, &image, &rtmp, marks, mode, hash.as_deref())?;
        self.fire_place(k, target);
        let placed = self.place_no_clobber(ctx, k, &rtmp, target);
        // Only a rename that succeeded has taken it away. What stays is seen before the journal is closed.
        let _ = self.drop_stage(ctx, k, &rtmp, placed.is_ok());
        match placed {
            Ok(()) => crate::logging::warn("LOCAL", "文件不见了，已从备份恢复", fields),
            // Somebody made one meanwhile: that is the user's version.
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => ctx.journal.ops[k].mark = None,
            Err(e) => run.kept_from(e),
        }
        Ok(true)
    }

    /// Something is at the target, and something under the name O.
    fn normalize_t_and_o(
        &self,
        ctx: &mut JournalCtx<'_>,
        k: usize,
        target: &Path,
        old: &Path,
        run: &mut Run,
    ) -> Result<(), WritebackError> {
        let op = &ctx.journal.ops[k];
        // While T cannot be read nobody knows whose it is: O stays where it is until then.
        if !same_file::is_same_file(target, old).unwrap_or(false) {
            let o_hash = blob_id_file(old).map_err(|e| io_err("hash old in recover", e))?;
            let known = o_hash == op.old_hash || o_hash == op.new_hash;
            let member = op.new_hash.is_some() && self.is_still(target, &op.new_hash).map_err(|e| io_err("read target in recover", e))?;
            if member && o_hash == op.old_hash {
                // The write-back of this file is all but done. Which way it goes is decided later.
                return Ok(());
            }
            let ours = if op.dir == Direction::Forward { &op.new_hash } else { &op.old_hash };
            if !known && ours.is_some() && self.is_still(target, ours).map_err(|e| io_err("read target in recover", e))? {
                // N3a: T == what we placed, O == user's version -> follow M5/M6 to restore O to T.
                return self.swap_back(ctx, k, target, old, run);
            }
        }
        // P1 N3b special case: O and T are the same file (M6/D3 crashed after hard_link, before removing O).
        // N2: O is old or new -> remove O. N3b: O is a version of the user's -> rescue O and remove it.
        self.drop_name(ctx, k, old).map_err(|e| io_err("remove old in recover", e))?;
        Ok(())
    }

    /// N3a: takes what we placed at the target away again, and gives the file under the name O its own name.
    fn swap_back(&self, ctx: &mut JournalCtx<'_>, k: usize, target: &Path, old: &Path, run: &mut Run) -> Result<(), WritebackError> {
        self.free_names(ctx, k)?;
        let [_, tmp, rtmp] = Writer::names(ctx, k);
        let aside = if ctx.journal.ops[k].dir == Direction::Forward { rtmp } else { tmp };
        self.remove_registered_file(ctx, k, &aside)?;
        self.move_aside(ctx, k, target, &aside).map_err(|e| io_err("N3a move T aside", e))?;
        let op = &ctx.journal.ops[k];
        let restored = if op.dir == Direction::Restore { op.old_hash.clone() } else { None };
        let (dropped, still_open) = match self.drop_if(ctx, k, &aside, &[&op.new_hash.clone(), &restored], false) {
            Ok(dropped) => (dropped, None),
            Err(e) if e.kind() == io::ErrorKind::InvalidInput => (Dropped::Changed, None),
            // It is ours, but not to be removed now. The user's file goes first; then this is told.
            Err(e) if is_busy_error(&e) => (Dropped::Stays, Some(e)),
            Err(e) => return Err(io_err("N3a remove m5", e)),
        };
        if matches!(dropped, Dropped::Gone | Dropped::Stays) {
            match self.place_no_clobber(ctx, k, old, target) {
                Ok(()) => self.remove_placed(ctx, k, old).map_err(|e| io_err("N3a remove old link", e))?,
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                    self.drop_name(ctx, k, old).map_err(|e| io_err("N3a remove old", e))?;
                }
                // Seen before the journal is closed.
                Err(e) => run.kept_from(e),
            }
            return still_open.map_or(Ok(()), |e| Err(io_err("N3a remove m5", e)));
        }
        // T changed before N3a moved it aside: put it back, rescue O.
        match self.place_no_clobber(ctx, k, &aside, target) {
            Ok(()) => {
                let _ = self.remove_placed(ctx, k, &aside);
            }
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                let _ = self.drop_name(ctx, k, &aside);
            }
            Err(e) => return Err(io_err("N3a restore m5", e)),
        }
        self.drop_name(ctx, k, old).map_err(|e| io_err("N3a remove old", e))?;
        Ok(())
    }
}
