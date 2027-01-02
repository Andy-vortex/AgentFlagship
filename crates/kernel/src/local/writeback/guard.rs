//! The one way out for everything that moves, replaces, removes or changes a file of the user's folder:
//! [`Writer::touch`]. Nothing else in the write-back calls `rename`, `hard_link`, `remove_file` or
//! `set_permissions` on a target or on a file beside one, but for these (`tests/touch_only.rs` counts them):
//! - `helpers::stage_file` makes the temporary file, sets its mode, and removes it when it could not be written
//!   whole; `Writer::stage_image` removes it when it does not read back as it should. The name is new and random,
//!   `create_new` replaces nothing and follows no link at the end, and `stage_image` looks at the folders on the
//!   way right before: no file of the user's can be meant.
//! - `Writer::ensure_planned_parents` and `helpers::prune_empty_dirs` make the folders of new files, and remove
//!   them empty. `remove_dir` leaves everything alone that has something in it; both look for links before.
//! - The probe files, empty and with random names of their own, before anything of the user's is touched
//!   (`Writer::probe_hard_links`, `probe_rename`, `remove_probe_file`).

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use contain::volume::Held;

use crate::local::journal::{self, JournalOp, JournalState, OpKind, blob_id_file, blob_id_reader, is_absent};

use super::helpers::{check_parents_live, fresh_temp_names, io_err, is_busy_error, is_in_the_way, join_rel, links_unsupported, rel_beside};
use super::{Change, JournalCtx, Request, WritebackError, Writer};

/// What is to happen to a file.
#[derive(Clone, Copy)]
pub(super) enum Act<'p> {
    /// The target gets one of our names, which is free.
    Aside(&'p Path, &'p Path),
    /// What is under one of our names gets the name of the target, replacing nothing.
    Place(&'p Path, &'p Path),
    /// One of our names goes. `counted`: a test may let it fail.
    Drop { path: &'p Path, counted: bool },
    /// The target gets these permission bits. Where there are no hard links there are often no
    /// modes either: then it is as on Windows, nothing to do.
    #[cfg(unix)]
    Mode(&'p Path, u32),
}

/// What became of a name of ours that was to go.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Dropped {
    Gone,
    /// It stays, see [`Writer::set_apart`], or is nothing of ours.
    Stays,
    Missing,
    /// It has other content than it was to have, and is as it was.
    Changed,
}

/// What `op` has under `name` beside it is not to be touched: the second name of a file, or no file of ours.
pub(super) fn is_apart(op: &JournalOp, name: &str) -> bool {
    let rel = rel_beside(&op.path, name);
    op.left.iter().any(|left| left.trim_end_matches('/') == rel)
}

/// The content of the regular file at `path`; `None` when there is none, or it is something else.
pub(super) fn content(path: &Path) -> io::Result<Option<String>> {
    match blob_id_file(path) {
        Err(e) if e.kind() == io::ErrorKind::InvalidInput => Ok(None),
        found => found,
    }
}

pub(super) fn exists(path: &Path) -> bool {
    !fs::symlink_metadata(path).is_err_and(|e| is_absent(&e))
}

impl Writer {
    /// Does `act` for the op number `k`, or nothing at all. First every folder from the root down has to be
    /// one, reached through no link and inside the root. The user's file from before the write-back is
    /// removed only when
    /// - it is under its own name again, or
    /// - the write-back of this file is done, and is what the user wants, or
    /// - the user has content of their own there, and the backup, compared now, has the old one.
    ///
    /// Any other content that is not the member's is copied to `rescued/` first.
    pub(super) fn touch(&self, ctx: &mut JournalCtx<'_>, k: usize, act: Act<'_>) -> io::Result<bool> {
        // Before the look at the way, which has to be the last thing before the act.
        if let Act::Aside(_, aside) = act {
            Writer::note_anew(ctx, k, aside)?;
        }
        Writer::check_way(ctx, k)?;
        let by_rename = ctx.journal.ops[k].by_rename;
        match act {
            #[cfg(unix)]
            Act::Mode(target, bits) => {
                use std::os::unix::fs::PermissionsExt;
                let set = fs::set_permissions(target, fs::Permissions::from_mode(bits));
                if !by_rename {
                    set?;
                }
            }
            Act::Aside(target, aside) if by_rename => self.rename_synced(ctx, k, target, aside)?,
            // The only call of fs::rename for a file of the user's.
            Act::Aside(target, aside) => self.retry_io(k, || {
                Writer::check_way(ctx, k)?;
                fs::rename(target, aside)
            })?,
            Act::Place(src, target) if by_rename => self.rename_synced(ctx, k, src, target)?,
            Act::Place(src, target) => {
                let dir = ctx.journal.ops[k].path.rsplit_once('/').map_or("", |(dir, _)| dir);
                if self.force_no_hard_links(dir) {
                    return Err(io::Error::new(io::ErrorKind::Unsupported, "hard links disabled"));
                }
                self.retry_io(k, || {
                    Writer::check_way(ctx, k)?;
                    fs::hard_link(src, target)
                })
                .map_err(|e| {
                    let unsupported = e.kind() != io::ErrorKind::AlreadyExists && links_unsupported(&e);
                    if unsupported { io::Error::new(io::ErrorKind::Unsupported, e) } else { e }
                })?;
            }
            Act::Drop { path, counted } => return Ok(self.remove(ctx, k, path, counted, None)? == Dropped::Gone),
        }
        Ok(true)
    }

    /// [`Act::Drop`], if the file has one of the contents `expected`: the look and the removal are one. An error
    /// for which [`is_busy_error`] holds: it has that content, but somebody has it open and can still write in it.
    pub(super) fn drop_if(
        &self,
        ctx: &mut JournalCtx<'_>,
        k: usize,
        path: &Path,
        expected: &[&Option<String>],
        counted: bool,
    ) -> io::Result<Dropped> {
        Writer::check_way(ctx, k)?;
        let expects = |hash: &String| expected.iter().any(|one| one.as_ref() == Some(hash));
        let dropped = self.remove(ctx, k, path, counted, Some(&expects));
        if dropped.as_ref().is_err_and(is_busy_error) && content(path).is_ok_and(|now| now.is_some_and(|hash| !expects(&hash))) {
            return Ok(Dropped::Changed);
        }
        dropped
    }

    pub(super) fn check_way(ctx: &JournalCtx<'_>, k: usize) -> io::Result<()> {
        if Writer::way_is_clear(ctx, k) { Ok(()) } else { Err(io::Error::other("the way to the file is not the one it was")) }
    }

    /// Removes `path`, one of our names. On Windows what is looked at, copied and removed is one open file in which
    /// nobody else can write in the meantime; if somebody can already, nothing is removed. Elsewhere no system
    /// offers that: what a program that has had the file open all along writes after the look goes with the file.
    fn remove(
        &self,
        ctx: &mut JournalCtx<'_>,
        k: usize,
        path: &Path,
        counted: bool,
        expects: Option<&dyn Fn(&String) -> bool>,
    ) -> io::Result<Dropped> {
        if !exists(path) {
            return Ok(Dropped::Missing);
        }
        if expects.is_none() && path.file_name().is_some_and(|name| is_apart(&ctx.journal.ops[k], &name.to_string_lossy())) {
            return Ok(Dropped::Stays);
        }
        // The second name of the target can go whatever is written in the file: it stays under the first one. There are
        // none without hard links, where some network shares have one number for all files.
        let op = &ctx.journal.ops[k];
        let second = !op.by_rename && same_file::is_same_file(join_rel(&ctx.journal.root, op.place()), path).unwrap_or(false);
        let mut held = if second { None } else { self.hold(path)? };
        let hash = match &mut held {
            Some(held) => {
                let (file, len) = held.content()?;
                Some(blob_id_reader(file, len)?)
            }
            None => content(path)?,
        };
        let Some(hash) = hash else {
            return if expects.is_some() { Err(io::ErrorKind::InvalidInput.into()) } else { Ok(Dropped::Stays) };
        };
        if expects.is_some_and(|expects| !expects(&hash)) {
            return Ok(Dropped::Changed);
        }
        if !self.may_drop(ctx, k, path, &hash, held.as_mut())? {
            return Ok(Dropped::Stays);
        }
        self.fire_remove(k, path);
        let act = || {
            Writer::check_way(ctx, k)?;
            held.as_ref().map_or_else(|| fs::remove_file(path), Held::remove)
        };
        if counted {
            self.retry_io(k, act)?
        } else {
            self.retry_io_raw(act)?
        }
        Ok(Dropped::Gone)
    }

    /// `contain::volume::hold`, once nobody has the file in use any more. `None`: not on this system, or no
    /// regular file.
    fn hold(&self, path: &Path) -> io::Result<Option<Held>> {
        let mut held = None;
        self.retry_io_raw(|| {
            held = match contain::volume::hold(path) {
                Err(e) if e.kind() == io::ErrorKind::InvalidInput => None,
                found => found?,
            };
            Ok(())
        })?;
        Ok(held)
    }

    /// Somebody has the user's file open and can write in it: what they write once it is set aside would go with it.
    /// Never on Linux and macOS, where nothing tells.
    pub(super) fn is_written_in(&self, path: &Path) -> bool {
        self.hold(path).is_err_and(|e| is_busy_error(&e))
    }

    /// The files of `changes` that could not be set aside now: somebody has them open and lets nobody do that, or can
    /// write in them, or the user has no right to. All are tried together, as often as one alone would be. Nothing
    /// is changed. Always none on Linux and macOS, see [`Self::is_written_in`].
    pub(super) fn not_free(&self, root: &Path, changes: &[Change]) -> Vec<String> {
        let mut held: Vec<&Change> = changes.iter().filter(|ch| matches!(ch.kind, OpKind::Modify | OpKind::Delete)).collect();
        let mut attempt = 0u32;
        loop {
            let mut first = None;
            held.retain(|ch| {
                let refused = contain::volume::hold(&join_rel(root, ch.place())).err().filter(is_busy_error);
                first = first.take().or_else(|| refused.as_ref().and_then(io::Error::raw_os_error));
                refused.is_some()
            });
            if held.is_empty() || attempt >= self.tuning.busy_retries {
                self.refused.set(self.refused.get().or(first));
                return held.into_iter().map(|ch| ch.path.clone()).collect();
            }
            self.fire_wait(attempt as usize, root);
            attempt += 1;
            std::thread::sleep(self.tuning.busy_delay);
        }
    }

    /// `unread`, files of the request that could not be read, and those that are [`Self::not_free`], as the request has
    /// them. One that was in use for a moment only is left out, unless that goes for all of them.
    pub(crate) fn all_in_the_way(&self, req: &Request, unread: &[String]) -> Vec<String> {
        let held = self.not_free(&req.root, &req.changes);
        let still = |ch: &Change| {
            let unread = unread.contains(&ch.path).then(|| content(&join_rel(&req.root, ch.place())).err()).flatten();
            unread.inspect(|error| self.note(error)).is_some()
        };
        let all: Vec<String> = req.changes.iter().filter(|ch| held.contains(&ch.path) || still(ch)).map(|ch| ch.path.clone()).collect();
        if all.is_empty() { unread.to_vec() } else { all }
    }

    /// Every folder from the root to the file is the one it was, as far as there are any.
    pub(super) fn way_is_clear(ctx: &JournalCtx<'_>, k: usize) -> bool {
        Writer::still_there(ctx) && check_parents_live(&ctx.journal.root, ctx.real_root, ctx.journal.ops[k].place()).is_ok()
    }

    /// The rule of [`Self::touch`] for removing `path`, which has the content `hash`. `Ok(false)`: it is nothing
    /// of ours to remove.
    fn may_drop(&self, ctx: &mut JournalCtx<'_>, k: usize, path: &Path, hash: &String, held: Option<&mut Held>) -> io::Result<bool> {
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        if is_apart(&ctx.journal.ops[k], &name) {
            return Ok(false);
        }
        if self.shares(ctx, k, path, hash)? {
            let rel = rel_beside(&ctx.journal.ops[k].path, &name);
            ctx.journal.ops[k].left.push(rel);
            journal::write(ctx.jdir, ctx.journal)?;
            return Ok(false);
        }
        let op = &ctx.journal.ops[k];
        let target = join_rel(&ctx.journal.root, op.place());
        if op.new_hash.as_ref() == Some(hash) || same_file::is_same_file(&target, path).unwrap_or(false) {
            return Ok(true);
        }
        if op.old_hash.as_ref() == Some(hash) {
            let there = exists(&target);
            let mut now = None;
            self.retry_io_raw(|| {
                now = content(&target)?;
                Ok(())
            })?;
            let back = now == op.old_hash;
            let wanted = ctx.journal.state == JournalState::Prepared;
            let done = wanted && if op.kind == OpKind::Delete { !there } else { now.is_some() && now == op.new_hash };
            if back || done {
                return Ok(true);
            }
            let users = there && !(now.is_some() && now == op.new_hash);
            if name == op.old && !users {
                return Err(io::Error::other("the file from before the write-back has no other place"));
            }
            if self.original(ctx, k)?.is_some() {
                return Ok(true);
            }
        }
        self.rescue_file(ctx, k, path, held).map_err(|e| match e {
            WritebackError::Io { error, .. } => error,
            other => io::Error::other(format!("{other:?}")),
        })?;
        Ok(true)
    }

    /// `path` may have its content in common with a file that stays (see [`Self::set_apart`]).
    fn shares(&self, ctx: &JournalCtx<'_>, k: usize, path: &Path, hash: &str) -> io::Result<bool> {
        let op = &ctx.journal.ops[k];
        if !op.by_rename || op.left.is_empty() || fs::symlink_metadata(path)?.len() == 0 {
            return Ok(false);
        }
        for left in op.left.iter().filter(|left| !left.ends_with('/')) {
            if content(&join_rel(&ctx.journal.root, left))?.as_deref() == Some(hash) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Where in the folder of the journal the file from before the write-back is, compared now: the backup,
    /// or a copy that was set aside.
    pub(super) fn original(&self, ctx: &JournalCtx<'_>, k: usize) -> io::Result<Option<String>> {
        let of_the_disk = |e: io::Error| if is_in_the_way(&e) { e } else { journal::own(e) };
        self.find_original(ctx, k).map_err(|(_, e)| of_the_disk(e))
    }

    /// The same. With an error: which copy is there and cannot be read now.
    pub(super) fn find_original(&self, ctx: &JournalCtx<'_>, k: usize) -> Result<Option<String>, (String, io::Error)> {
        let op = &ctx.journal.ops[k];
        if op.old_hash.is_none() {
            return Ok(None);
        }
        let mut unread = None;
        for rel in op.pre.iter().chain(&op.rescued) {
            match content(&ctx.jdir.join(rel)) {
                Ok(found) if found == op.old_hash => return Ok(Some(rel.clone())),
                Ok(_) => {}
                Err(e) => unread = Some((rel.clone(), e)),
            }
        }
        unread.map_or(Ok(None), Err)
    }

    /// The path of one of the names of the op beside its target.
    pub(super) fn beside(ctx: &JournalCtx<'_>, k: usize, name: fn(&JournalOp) -> &String) -> PathBuf {
        let op = &ctx.journal.ops[k];
        join_rel(&ctx.journal.root, op.place()).with_file_name(name(op))
    }

    /// What has to stay under one of our names. A power cut in the middle of a rename can leave a file on a
    /// FAT volume under both names, with one content on the disk for the two: deleting either then ruins the
    /// other, and nothing here can tell that from two files that are merely equal. So (`after_a_cut`) one
    /// that is equal to the target stays. (Empty files share nothing.) So does a folder or a link, which
    /// nobody made here.
    pub(super) fn set_apart(&self, ctx: &mut JournalCtx<'_>, k: usize, after_a_cut: bool) -> Result<(), WritebackError> {
        let op = &ctx.journal.ops[k];
        let target = join_rel(&ctx.journal.root, op.place());
        // One that the user has deleted meanwhile is nothing to tell of any more.
        let mut left: Vec<String> =
            op.left.iter().filter(|rel| exists(&join_rel(&ctx.journal.root, rel.trim_end_matches('/')))).cloned().collect();
        for name in [&op.old, &op.tmp, &op.rtmp] {
            let (path, rel) = (target.with_file_name(name), rel_beside(&op.path, name));
            let Ok(meta) = fs::symlink_metadata(&path) else { continue };
            if left.iter().any(|known| known.trim_end_matches('/') == rel) {
                continue;
            }
            if !meta.is_file() {
                left.push(format!("{rel}/"));
            } else if after_a_cut && op.by_rename && meta.len() > 0 {
                let hash = blob_id_file(&path).map_err(|e| io_err("hash registered file", e))?;
                if content(&target).map_err(|e| io_err("hash target", e))? == hash {
                    crate::logging::warn(
                        "LOCAL",
                        "断电后同一个文件有两个名字，都留着没删",
                        serde_json::json!({ "target": target.to_string_lossy(), "left": rel }),
                    );
                    left.push(rel);
                }
            }
        }
        ctx.journal.ops[k].left = left;
        Ok(())
    }

    /// Other names for the op in place of those that have to stay as they are, on record before they are used.
    pub(super) fn free_names(&self, ctx: &mut JournalCtx<'_>, k: usize) -> Result<(), WritebackError> {
        let op = &mut ctx.journal.ops[k];
        let taken = [&op.tmp, &op.old, &op.rtmp].map(|name| is_apart(op, name));
        if taken == [false; 3] {
            return Ok(());
        }
        let (tmp, old, rtmp) = fresh_temp_names();
        for (name, (fresh, taken)) in [&mut op.tmp, &mut op.old, &mut op.rtmp].into_iter().zip([tmp, old, rtmp].into_iter().zip(taken)) {
            if taken {
                *name = fresh;
            }
        }
        journal::write(ctx.jdir, ctx.journal).map_err(|e| io_err("write new names", e))
    }
}
