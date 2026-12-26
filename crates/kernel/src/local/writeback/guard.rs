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

use crate::local::journal::{self, JournalOp, JournalState, OpKind, blob_id_file, is_absent};

use super::helpers::{check_parents_live, fresh_temp_names, io_err, join_rel, links_unsupported, rel_beside};
use super::{JournalCtx, WritebackError, Writer};

/// What is to happen to a file.
#[derive(Clone, Copy)]
pub(super) enum Act<'p> {
    /// The target gets one of our names, which is free.
    Aside(&'p Path, &'p Path),
    /// What is under one of our names gets the name of the target, replacing nothing.
    Place(&'p Path, &'p Path),
    /// One of our names goes. `counted`: a test may let it fail.
    Drop { path: &'p Path, counted: bool },
    /// The target can be run, or not (`0o100755`, `0o100644`). Where there are no hard links there are often no
    /// modes either: then it is as on Windows, nothing to do.
    #[cfg(unix)]
    Mode(&'p Path, u32),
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
        if !Writer::way_is_clear(ctx, k) {
            return Err(io::Error::other("the way to the file is not the one it was"));
        }
        let by_rename = ctx.journal.ops[k].by_rename;
        match act {
            #[cfg(unix)]
            Act::Mode(target, mode) => {
                use std::os::unix::fs::PermissionsExt;
                let now = fs::symlink_metadata(target)?.permissions().mode() & 0o777;
                let set = fs::set_permissions(target, fs::Permissions::from_mode(super::helpers::apply_exec_bit(now, mode)));
                if !by_rename {
                    set?;
                }
            }
            Act::Aside(target, aside) if by_rename => self.rename_synced(k, target, aside)?,
            // The only call of fs::rename for a file of the user's.
            Act::Aside(target, aside) => self.retry_io(k, || fs::rename(target, aside))?,
            Act::Place(src, target) if by_rename => self.rename_synced(k, src, target)?,
            Act::Place(src, target) => {
                let dir = ctx.journal.ops[k].path.rsplit_once('/').map_or("", |(dir, _)| dir);
                if self.force_no_hard_links(dir) {
                    return Err(io::Error::new(io::ErrorKind::Unsupported, "hard links disabled"));
                }
                self.retry_io(k, || fs::hard_link(src, target)).map_err(|e| {
                    let unsupported = e.kind() != io::ErrorKind::AlreadyExists && links_unsupported(&e);
                    if unsupported { io::Error::new(io::ErrorKind::Unsupported, e) } else { e }
                })?;
            }
            Act::Drop { path, counted } => {
                if !self.may_drop(ctx, k, path)? {
                    return Ok(false);
                }
                if counted { self.retry_io(k, || fs::remove_file(path))? } else { self.retry_io_raw(|| fs::remove_file(path))? }
            }
        }
        Ok(true)
    }

    /// Every folder from the root to the file is the one it was, as far as there are any.
    pub(super) fn way_is_clear(ctx: &JournalCtx<'_>, k: usize) -> bool {
        Writer::still_there(ctx) && check_parents_live(&ctx.journal.root, ctx.real_root, &ctx.journal.ops[k].path).is_ok()
    }

    /// The rule of [`Self::touch`] for removing. `Ok(false)`: there is nothing of ours to remove.
    fn may_drop(&self, ctx: &mut JournalCtx<'_>, k: usize, path: &Path) -> io::Result<bool> {
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        if is_apart(&ctx.journal.ops[k], &name) || !exists(path) {
            return Ok(false);
        }
        let Some(hash) = content(path)? else { return Ok(false) };
        if self.shares(ctx, k, path, &hash)? {
            let rel = rel_beside(&ctx.journal.ops[k].path, &name);
            ctx.journal.ops[k].left.push(rel);
            journal::write(ctx.jdir, ctx.journal)?;
            return Ok(false);
        }
        let op = &ctx.journal.ops[k];
        let target = join_rel(&ctx.journal.root, &op.path);
        if op.new_hash.as_ref() == Some(&hash) || same_file::is_same_file(&target, path).unwrap_or(false) {
            return Ok(true);
        }
        if op.old_hash.as_ref() == Some(&hash) {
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
        self.rescue_file(ctx, k, path).map_err(|e| match e {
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
        let op = &ctx.journal.ops[k];
        if op.old_hash.is_none() {
            return Ok(None);
        }
        let mut unread = None;
        for rel in op.pre.iter().chain(&op.rescued) {
            match content(&ctx.jdir.join(rel)) {
                Ok(found) if found == op.old_hash => return Ok(Some(rel.clone())),
                Ok(_) => {}
                Err(e) => unread = Some(e),
            }
        }
        unread.map_or(Ok(None), Err)
    }

    /// The path of one of the names of the op beside its target.
    pub(super) fn beside(ctx: &JournalCtx<'_>, k: usize, name: fn(&JournalOp) -> &String) -> PathBuf {
        let op = &ctx.journal.ops[k];
        join_rel(&ctx.journal.root, &op.path).with_file_name(name(op))
    }

    /// What has to stay under one of our names. A power cut in the middle of a rename can leave a file on a
    /// FAT volume under both names, with one content on the disk for the two: deleting either then ruins the
    /// other, and nothing here can tell that from two files that are merely equal. So (`after_a_cut`) one
    /// that is equal to the target stays. (Empty files share nothing.) So does a folder or a link, which
    /// nobody made here.
    pub(super) fn set_apart(&self, ctx: &mut JournalCtx<'_>, k: usize, after_a_cut: bool) -> Result<(), WritebackError> {
        let op = &ctx.journal.ops[k];
        let target = join_rel(&ctx.journal.root, &op.path);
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
