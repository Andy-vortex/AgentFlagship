use std::fs::{self, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};

use contain::volume::Held;

use crate::local::journal::{self, Journal, Mark, OpKind, OpStatus, Phase, blob_id_bytes, blob_id_file, copy_hashed, is_absent, sync_dir};
use crate::{fsutil, workspace_files};

use super::guard::{Act, exists};
use super::helpers::{check_parents_live, classify_target, in_the_way, io_err, is_begun, is_busy_error, join_rel, parent_rels, stage_file};
use super::look::Run;
use super::{JournalCtx, TargetClass, WritebackError, Writer};

impl Writer {
    pub(super) fn retry_io_raw<F>(&self, mut action: F) -> io::Result<()>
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
                Err(err) => {
                    self.note(&err);
                    return Err(err);
                }
            }
        }
    }

    pub(super) fn retry_io<F>(&self, op_idx: usize, mut action: F) -> io::Result<()>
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
                self.note(&err);
                return Err(err);
            }
            match action() {
                Ok(()) => return Ok(()),
                Err(err) if is_busy_error(&err) && attempt < self.tuning.busy_retries => {
                    attempt += 1;
                    std::thread::sleep(self.tuning.busy_delay);
                }
                Err(err) => {
                    self.note(&err);
                    return Err(err);
                }
            }
        }
    }

    /// `error` stays, however often it was tried: see [`Self::refused`].
    pub(super) fn note(&self, error: &io::Error) {
        self.refused.set(self.refused.get().or_else(|| in_the_way(error)));
    }

    /// The user's file at `path`, once nobody keeps it from being read any more; `None` when it is no
    /// regular file.
    pub(super) fn open_target(&self, path: &Path) -> io::Result<Option<(fs::File, u64)>> {
        let mut found = None;
        self.retry_io_raw(|| {
            found = workspace_files::try_open_regular(path)?;
            Ok(())
        })?;
        Ok(found)
    }

    /// Whether the user's file at `path` has the content `expected` (`None`: is not there). An error: it
    /// cannot be read now.
    pub(super) fn is_still(&self, path: &Path, expected: &Option<String>) -> io::Result<bool> {
        let mut same = false;
        self.retry_io_raw(|| {
            same = match blob_id_file(path) {
                Ok(hash) => hash == *expected,
                Err(e) if e.kind() == io::ErrorKind::InvalidInput => false,
                Err(e) => return Err(e),
            };
            Ok(())
        })?;
        Ok(same)
    }

    /// The folder of the op is where it was: there, and reached through no link.
    pub(super) fn folder_there(ctx: &JournalCtx<'_>, k: usize) -> bool {
        let (root, rel) = (&ctx.journal.root, ctx.journal.ops[k].place());
        Writer::still_there(ctx)
            && join_rel(root, rel).parent().is_some_and(Path::is_dir)
            && check_parents_live(root, ctx.real_root, rel).is_ok()
    }

    /// The write-back has something in a folder that is not where it was: the user's file under one of our
    /// names, or our content. Where the folder used to be nothing can be seen of it, and nothing done.
    pub(super) fn out_of_sight(ctx: &JournalCtx<'_>, k: usize) -> bool {
        let op = &ctx.journal.ops[k];
        if matches!(op.status, OpStatus::RolledBack | OpStatus::Kept) || !is_begun(&ctx.journal.ops, k) || Writer::folder_there(ctx, k) {
            return false;
        }
        // Nothing of the user's was in a folder that was made for the file, and nothing is left of a file
        // whose deletion is done: whoever deleted the folder since took nothing away.
        let absent = |rel: &String| fs::symlink_metadata(join_rel(&ctx.journal.root, rel)).is_err_and(|e| is_absent(&e));
        let parents = parent_rels(op.place());
        let ours = op.kind == OpKind::Add && parents.iter().any(|dir| ctx.journal.created_dirs.contains(dir) && absent(dir));
        let deleted = op.kind == OpKind::Delete && op.status == OpStatus::Done && parents.iter().any(absent);
        !(ours || deleted)
    }

    /// The user's file was moved aside, and is neither there nor under its own name. They cannot have
    /// deleted it: another folder is in the place of the one it is in.
    pub(super) fn is_nowhere(ctx: &JournalCtx<'_>, k: usize) -> bool {
        let op = &ctx.journal.ops[k];
        let target = join_rel(&ctx.journal.root, op.place());
        let absent = |path: &Path| fs::symlink_metadata(path).is_err_and(|e| is_absent(&e));
        op.kind == OpKind::Modify
            && op.status == OpStatus::Pending
            && matches!(op.phase, Phase::M2 | Phase::M3 | Phase::M5)
            && absent(&target)
            && absent(&target.with_file_name(&op.old))
    }

    /// What is at the target of the op now.
    pub(super) fn class_of(&self, ctx: &JournalCtx<'_>, k: usize) -> TargetClass {
        #[cfg(test)]
        if let Some(look) = &self.hooks.before_look {
            look(k, &ctx.journal.root);
        }
        // Without its folder every file looks deleted.
        if !Writer::still_there(ctx) || Writer::out_of_sight(ctx, k) {
            return TargetClass::Unreadable;
        }
        let op = &ctx.journal.ops[k];
        if check_parents_live(&ctx.journal.root, ctx.real_root, op.place()).is_err() {
            // Nothing of ours is there, and nobody looks where a link leads.
            return TargetClass::Other;
        }
        let target = join_rel(&ctx.journal.root, op.place());
        let mut class = TargetClass::Unreadable;
        let read = self.retry_io_raw(|| {
            class = classify_target(op, &target)?;
            Ok(())
        });
        if let Err(error) = read {
            let fields = serde_json::json!({ "target": target.to_string_lossy(), "error": error.to_string() });
            crate::logging::warn("LOCAL", "写回要核对的文件现在读不了", fields);
        }
        class
    }

    /// Write the image `img_rel` of an op beside its target, with `marks` (see `helpers::marks_to_give`).
    /// Before a staged file gets the
    /// user's name it is read back and must be `expect`.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn stage_image(
        &self,
        ctx: &mut JournalCtx<'_>,
        op_idx: usize,
        img_rel: &str,
        staged: &Path,
        marks: Option<u32>,
        target_mode: u32,
        expect: Option<&str>,
    ) -> Result<(), WritebackError> {
        Writer::note_anew(ctx, op_idx, staged).map_err(|e| io_err("record a name given again", e))?;
        if !Writer::way_is_clear(ctx, op_idx) {
            return Err(io_err("create staged file", io::Error::other("the way to the file is not the one it was")));
        }
        stage_file(&ctx.jdir.join(img_rel), staged, marks, target_mode, ctx.journal.ops[op_idx].by_rename)?;
        let found = blob_id_file(staged).map_err(|e| io_err("read back staged file", e))?;
        if found.as_deref() != expect {
            let _ = fs::remove_file(staged);
            if found.is_none() {
                Writer::went_away(ctx, op_idx, staged);
            }
            let error = io::Error::new(io::ErrorKind::InvalidData, "the staged file is not the saved image");
            return Err(io_err("read back staged file", error));
        }
        Ok(())
    }

    /// Put `src` at `dst` without replacing anything already at `dst` (atomic; fails with
    /// AlreadyExists when `dst` exists). Two ways, chosen for the folder of the op before the
    /// write-back began:
    /// - `hard_link(src, dst)`: `src` remains in place until the caller removes it.
    /// - Where there are no hard links, a rename that replaces nothing: `src` is gone then.
    ///
    /// Either way `dst` is the very file `src` was, also for a program that has it open, so
    /// `remove_placed` has to follow. Never falls back to `fs::rename`; if the way chosen turns out
    /// unsupported, returns `Err(io::ErrorKind::Unsupported)`.
    pub(super) fn place_no_clobber(&self, ctx: &mut JournalCtx<'_>, op_idx: usize, src: &Path, dst: &Path) -> Result<(), io::Error> {
        self.touch(ctx, op_idx, Act::Place(src, dst)).map(|_| ())
    }

    /// Remove the name `src` after `place_no_clobber` succeeded; a rename has done that already.
    pub(super) fn remove_placed(&self, ctx: &mut JournalCtx<'_>, op_idx: usize, src: &Path) -> io::Result<()> {
        if ctx.journal.ops[op_idx].by_rename { Ok(()) } else { self.drop_name(ctx, op_idx, src).map(|_| ()) }
    }

    /// Removes one of our names, unknown content to `rescued/`. `Ok(false)`: there was nothing of ours.
    pub(super) fn drop_name(&self, ctx: &mut JournalCtx<'_>, op_idx: usize, path: &Path) -> io::Result<bool> {
        self.touch(ctx, op_idx, Act::Drop { path, counted: true })
    }

    /// The paths O, S and the other temporary one of the op.
    pub(super) fn names(ctx: &JournalCtx<'_>, k: usize) -> [PathBuf; 3] {
        let op = &ctx.journal.ops[k];
        let target = join_rel(&ctx.journal.root, op.place());
        [&op.old, &op.tmp, &op.rtmp].map(|name| target.with_file_name(name))
    }

    /// Before the journal is closed: the new names are on the disk. Volumes without hard links have
    /// no journal of their own to see to it.
    pub(super) fn sync_renamed(&self, journal: &Journal, run: &mut Run) {
        for op in journal.ops.iter().filter(|op| op.by_rename) {
            let target = join_rel(&journal.root, op.place());
            // A folder that is not there (any more) has no names to keep.
            let synced = target.parent().filter(|p| p.is_dir()).map_or(Ok(()), |p| self.sync_dir_checked(p));
            if let Err(error) = synced {
                run.stuck.insert(op.path.clone());
                run.kept_from(error);
            }
        }
    }

    /// Whether files in the folder of `src` can be placed with `rename_no_replace`: a name that is
    /// taken is refused, and a free one is given. `src` is a probe file of ours, `dst` the registered
    /// name for the other one; `src` may be gone afterwards, `dst` is. `Err`: `dst` could not be
    /// removed.
    pub(super) fn probe_rename(&self, idx: usize, src: &Path, dst: &Path) -> Result<bool, WritebackError> {
        if OpenOptions::new().write(true).create_new(true).open(dst).is_err() {
            // Somebody else's file is not to be tried on.
            return Ok(false);
        }
        #[cfg(test)]
        self.maybe_crash(super::CrashPoint::AfterProbeLinked(idx))?;
        #[cfg(not(test))]
        let _ = idx;
        let rename = || self.retry_io_raw(|| self.rename_no_replace(src, dst));
        let refused = matches!(rename(), Err(e) if e.kind() == io::ErrorKind::AlreadyExists) && src.is_file();
        self.remove_probe_path(dst).map_err(|e| io_err("remove rename probe", e))?;
        if !refused || rename().is_err() || src.exists() {
            return Ok(false);
        }
        self.remove_probe_path(dst).map_err(|e| io_err("remove rename probe", e))?;
        Ok(true)
    }

    /// Remove a registered probe file (created empty during the pre-write hard-link probe).
    /// If its content is unexpectedly non-empty, rescue it into `rescued/` before removing.
    pub(super) fn remove_probe_file(&self, jdir: &Path, path: &Path) -> Result<bool, WritebackError> {
        let meta = match fs::symlink_metadata(path) {
            Err(e) if is_absent(&e) => return Ok(false),
            Err(e) => return Err(io_err("stat probe file", e)),
            Ok(m) => m,
        };
        if meta.file_type().is_symlink() || !meta.is_file() {
            return Ok(false);
        }
        let hash = blob_id_file(path).map_err(|e| io_err("hash probe file", e))?;
        if hash.as_deref() != Some(blob_id_bytes(b"").as_str()) {
            let rescued_dir = jdir.join("rescued");
            fsutil::ensure_private_dir(&rescued_dir).map_err(|e| io_err("create rescued dir", journal::own(e)))?;
            let base = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "probe".into());
            let mut dst = rescued_dir.join(format!("probe-{base}"));
            let mut seq = 1u32;
            while dst.exists() {
                dst = rescued_dir.join(format!("probe-{seq}-{base}"));
                seq += 1;
            }
            let (mut src, len) = workspace_files::open_regular(path)
                .ok_or_else(|| io_err("open probe to rescue", io::Error::new(io::ErrorKind::InvalidInput, "not regular")))?;
            let copied_hash = copy_hashed(&mut src, len, &dst).map_err(|e| io_err("copy rescued probe", e))?;
            let verify_hash = blob_id_file(&dst).map_err(|e| io_err("verify rescued probe", e))?;
            if verify_hash.as_deref() != Some(copied_hash.as_str()) {
                return Err(WritebackError::Journal("rescued probe hash verification failed".into()));
            }
            sync_dir(&rescued_dir).map_err(|e| io_err("sync rescued dir", journal::own(e)))?;
        }
        self.retry_io_raw(|| fs::remove_file(path)).map_err(|e| io_err("remove probe file", e))?;
        Ok(true)
    }

    /// Remove a registered temporary/old file according to the rule of `touch`.
    /// Returns `Ok(true)` if a file was removed.
    pub(super) fn remove_registered_file(&self, ctx: &mut JournalCtx<'_>, op_idx: usize, path: &Path) -> Result<bool, WritebackError> {
        self.touch(ctx, op_idx, Act::Drop { path, counted: false }).map_err(|e| io_err("remove registered file", e))
    }

    /// Removes the staged file of a step that did not come to an end. One that is not there although nobody has
    /// used it is in the folder that was in this place before. `placed`: it had the name of the target already.
    pub(super) fn drop_stage(&self, ctx: &mut JournalCtx<'_>, op_idx: usize, path: &Path, placed: bool) -> Result<(), WritebackError> {
        let dropped = self.remove_registered_file(ctx, op_idx, path);
        let used = placed && ctx.journal.ops[op_idx].by_rename;
        if !matches!(dropped, Ok(true)) && !used && !(Writer::folder_there(ctx, op_idx) && exists(path)) {
            Writer::went_away(ctx, op_idx, path);
        }
        dropped.map(|_| ())
    }

    /// Before one of our names is given again, while what had it may be in another folder: that is on record first,
    /// so that a recovery after the next power cut does not take the one here for that one (`note_away`).
    pub(super) fn note_anew(ctx: &mut JournalCtx<'_>, op_idx: usize, path: &Path) -> io::Result<()> {
        let away = &mut ctx.journal.ops[op_idx].away;
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        if away.is_nothing() || away.anew.contains(&name) {
            return Ok(());
        }
        away.anew.push(name);
        journal::write(ctx.jdir, ctx.journal)
    }

    /// Our file `path` was there, and is not any more. In the journal with the next change.
    fn went_away(ctx: &mut JournalCtx<'_>, op_idx: usize, path: &Path) {
        let away = &mut ctx.journal.ops[op_idx].away;
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        away.sure = true;
        if !away.temps.contains(&name) {
            away.temps.push(name);
        }
    }

    /// Copy `path` (what is `held`, if it is) into `<jdir>/rescued/<k>-<name>` (verifying hash and syncing) and
    /// record it.
    pub(super) fn rescue_file(
        &self,
        ctx: &mut JournalCtx<'_>,
        op_idx: usize,
        path: &Path,
        held: Option<&mut Held>,
    ) -> Result<String, WritebackError> {
        let rescued_dir = ctx.jdir.join("rescued");
        fsutil::ensure_private_dir(&rescued_dir).map_err(|e| io_err("create rescued dir", journal::own(e)))?;
        let base = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "file".into());
        let mut rel = format!("rescued/{op_idx}-{base}");
        let mut dst = ctx.jdir.join(&rel);
        let mut seq = 1u32;
        while dst.exists() {
            rel = format!("rescued/{op_idx}-{seq}-{base}");
            dst = ctx.jdir.join(&rel);
            seq += 1;
        }
        let copied_hash = match held {
            Some(held) => held.content().and_then(|(src, len)| copy_hashed(src, len, &dst)),
            None => {
                let (mut src, len) = workspace_files::open_regular(path)
                    .ok_or_else(|| io_err("open file to rescue", io::Error::new(io::ErrorKind::InvalidInput, "not regular")))?;
                copy_hashed(&mut src, len, &dst)
            }
        }
        .map_err(|e| io_err("copy rescued file", e))?;
        let verify_hash = blob_id_file(&dst).map_err(|e| io_err("verify rescued file", journal::own(e)))?;
        if verify_hash.as_deref() != Some(copied_hash.as_str()) {
            return Err(WritebackError::Journal("rescued file hash verification failed".into()));
        }
        sync_dir(&rescued_dir).map_err(|e| io_err("sync rescued dir", journal::own(e)))?;
        ctx.journal.ops[op_idx].rescued.push(rel.clone());
        journal::write(ctx.jdir, ctx.journal).map_err(|e| io_err("write journal after rescue", e))?;
        Ok(rel)
    }

    /// Move the target aside, to the name O (M2, D1) or the other temporary name (M5, N3a). The name is
    /// ours and free; where there are no hard links the rename makes sure of it, and of the disk.
    pub(super) fn move_aside(&self, ctx: &mut JournalCtx<'_>, op_idx: usize, target: &Path, aside: &Path) -> io::Result<()> {
        self.touch(ctx, op_idx, Act::Aside(target, aside)).map(|_| ())
    }

    /// `rename_no_replace`, on the disk when it returns: on Windows by itself, elsewhere with the folder.
    pub(super) fn rename_synced(&self, ctx: &JournalCtx<'_>, op_idx: usize, src: &Path, dst: &Path) -> io::Result<()> {
        self.retry_io(op_idx, || {
            Writer::check_way(ctx, op_idx)?;
            self.rename_no_replace(src, dst)
        })?;
        // `sync_renamed` does it again before the journal is closed, and reports a failure.
        if let Some(parent) = dst.parent() {
            let _ = self.sync_dir_checked(parent);
        }
        Ok(())
    }

    /// `place_no_clobber` for the user's own file. A deletion that lost it on the way back would look
    /// finished, so the journal says before what is going on.
    pub(super) fn put_back(&self, ctx: &mut JournalCtx<'_>, op_idx: usize, old_path: &Path, target: &Path) -> Result<(), io::Error> {
        let known = ctx.journal.ops[op_idx].mark;
        if ctx.journal.ops[op_idx].by_rename && known != Some(Mark::FromBackup) {
            ctx.journal.ops[op_idx].mark = Some(Mark::PuttingBack);
            journal::write(ctx.jdir, ctx.journal)?;
        }
        let placed = self.place_no_clobber(ctx, op_idx, old_path, target);
        if placed.is_ok() || matches!(&placed, Err(e) if e.kind() == io::ErrorKind::AlreadyExists) {
            // Written with the next change; until then the target is there and tells the same.
            ctx.journal.ops[op_idx].mark = known.filter(|mark| *mark == Mark::FromBackup);
        }
        placed
    }
}
