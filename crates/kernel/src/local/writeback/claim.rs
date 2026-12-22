//! Placing a file on a volume without hard links (exFAT, FAT32, some network shares).
//!
//! There is no way in std to give a finished file its name there without replacing what may have
//! just been put under it, so the name is taken with an exclusive create and the content is written
//! into that handle. What the hard link gives for free is made up for:
//! - Nobody's file is replaced: only the exclusive create ever brings a target into being. Writes
//!   only append, and stop when the length is not what was written so far, so not a byte another
//!   program put into the file is overwritten; on Windows it cannot be opened for writing meanwhile.
//! - A copy cut short is recognised: the op's `claim` is on disk before the name is taken, and says
//!   so again before the first byte. `settle_claim` takes such a copy away under a name of ours.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use crate::local::journal::{JournalClaim, blob_id_file, is_absent};
use crate::workspace_files;

#[cfg(test)]
use super::CrashPoint;
use super::helpers::{fresh_probe_names, io_err, join_rel};
use super::{JournalCtx, Placed, WritebackError, Writer};

const COPY_BYTES: usize = 64 * 1024;
/// The smallest piece a disk writes at once; a power cut leaves whole ones.
const SECTOR: usize = 512;

/// Which files of ours `end_claim` takes away again.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Unplaced {
    Incomplete,
    EvenComplete,
}

/// Opens `path` as a new file, or fails with `AlreadyExists`.
pub(super) fn create_exclusive(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.append(true).create_new(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_SHARE_READ: u32 = 1;
        options.share_mode(FILE_SHARE_READ);
    }
    options.open(path)
}

/// Whether `file` is what a cut-short copy of `source` leaves: not longer, and each sector either
/// that of `source` or never written (zeros).
fn is_partial_copy(file: &Path, source: &Path) -> io::Result<bool> {
    let not_regular = || io::Error::new(io::ErrorKind::InvalidInput, "not a regular file");
    let (mut file, len) = workspace_files::open_regular(file).ok_or_else(not_regular)?;
    let (mut source, source_len) = workspace_files::open_regular(source).ok_or_else(not_regular)?;
    if len > source_len {
        return Ok(false);
    }
    let (mut left, mut a, mut b) = (len, [0u8; COPY_BYTES], [0u8; COPY_BYTES]);
    while left > 0 {
        let n = left.min(COPY_BYTES as u64) as usize;
        file.read_exact(&mut a[..n])?;
        source.read_exact(&mut b[..n])?;
        if a[..n].chunks(SECTOR).zip(b[..n].chunks(SECTOR)).any(|(x, y)| x != y && x.iter().any(|byte| *byte != 0)) {
            return Ok(false);
        }
        left -= n as u64;
    }
    Ok(true)
}

/// A failure to place a file, for the caller to act on; an injected crash goes straight up.
fn failed(error: WritebackError) -> Result<Placed, WritebackError> {
    match error {
        #[cfg(test)]
        WritebackError::InjectedCrash(_) => Err(error),
        WritebackError::Io { error, .. } => Ok(Placed::Failed(error)),
        other => Ok(Placed::Failed(io::Error::other(format!("{other:?}")))),
    }
}

impl Writer {
    /// Puts a copy of `source` at the target of op `k` unless something is there. `source` is as in
    /// `JournalClaim::source`; `mode` is what a POSIX volume should store (that of the source if
    /// `None`); `expect` is the blob id the source must have.
    /// After `Placed::Done` the copy is complete, read back and synced.
    pub(super) fn place_exclusive(
        &self,
        ctx: &mut JournalCtx<'_>,
        k: usize,
        source: &str,
        mode: Option<u32>,
        expect: Option<&str>,
    ) -> Result<Placed, WritebackError> {
        // A claim still open is that of a placement that failed: its file has to go first.
        if let Err(e) = self.end_claim(ctx, k, Unplaced::EvenComplete) {
            return failed(e);
        }
        let target = join_rel(&ctx.journal.root, &ctx.journal.ops[k].path);
        if fs::symlink_metadata(&target).is_ok() {
            return Ok(Placed::Taken);
        }
        let source_path = claim_source_path(ctx, &target, source);
        let hash = match blob_id_file(&source_path) {
            Ok(Some(hash)) if expect.is_none_or(|e| e == hash) => hash,
            Ok(Some(_)) => return Ok(Placed::Failed(io::Error::new(io::ErrorKind::InvalidData, "the saved image is damaged"))),
            Ok(None) => return Ok(Placed::Failed(io::ErrorKind::NotFound.into())),
            Err(e) => return Ok(Placed::Failed(e)),
        };
        // What was moved aside keeps its new name before the old one is taken again.
        if let Some(parent) = target.parent()
            && let Err(e) = self.sync_dir_checked(parent)
        {
            return Ok(Placed::Failed(e));
        }

        ctx.journal.ops[k].claim = Some(JournalClaim { source: source.to_string(), hash, part: fresh_probe_names().0, made: false });
        if let Err(e) = self.write_journal_checked(ctx.jdir, ctx.journal) {
            ctx.journal.ops[k].claim = None;
            return Ok(Placed::Failed(e));
        }
        let mut made: Option<File> = None;
        let created = self.retry_io(k, || {
            made = Some(create_exclusive(&target)?);
            Ok(())
        });
        let file = match (created, made) {
            (Ok(()), Some(file)) => file,
            (created, _) => {
                // Not ours, whatever is there: forget the claim before anything else happens.
                ctx.journal.ops[k].claim = None;
                let written = self.write_journal_checked(ctx.jdir, ctx.journal);
                return Ok(match (created, written) {
                    (Err(e), _) if e.kind() != io::ErrorKind::AlreadyExists => Placed::Failed(e),
                    (_, Err(e)) => Placed::Failed(e),
                    _ => Placed::Taken,
                });
            }
        };
        #[cfg(test)]
        self.maybe_crash(CrashPoint::AfterClaimed(k))?;

        match self.fill_claimed(ctx, k, file, &source_path, &target, mode) {
            Ok(true) => {
                // Forgotten on disk with the caller's next journal write; until then `settle_claim`
                // finds the target complete.
                ctx.journal.ops[k].claim = None;
                Ok(Placed::Done)
            }
            Ok(false) => {
                ctx.journal.ops[k].claim = None;
                Ok(match self.write_journal_checked(ctx.jdir, ctx.journal) {
                    Ok(()) => Placed::Taken,
                    Err(e) => Placed::Failed(e),
                })
            }
            Err(WritebackError::Io { error, .. }) => {
                // Complete or not, it must not stand in the way of what the caller does about the
                // failure. If it cannot go, the claim stays, and with it the journal unfinished.
                if let Err(e) = self.end_claim(ctx, k, Unplaced::EvenComplete) {
                    failed(e)?;
                }
                Ok(Placed::Failed(error))
            }
            Err(e) => failed(e),
        }
    }

    /// Writes `source` into the file just created at `target`. `Ok(false)`: another program changed
    /// or replaced that file meanwhile, and it is theirs now.
    fn fill_claimed(
        &self,
        ctx: &mut JournalCtx<'_>,
        k: usize,
        mut file: File,
        source: &Path,
        target: &Path,
        mode: Option<u32>,
    ) -> Result<bool, WritebackError> {
        if let Some(claim) = ctx.journal.ops[k].claim.as_mut() {
            claim.made = true;
        }
        self.write_journal_checked(ctx.jdir, ctx.journal).map_err(|e| io_err("record the claimed name", e))?;

        let copy = |e| io_err("copy to the claimed name", e);
        let mut from = File::open(source).map_err(copy)?;
        let from_meta = from.metadata().map_err(copy)?;
        #[cfg(unix)]
        {
            // Such a volume often has no modes of its own and refuses to change them.
            use std::os::unix::fs::PermissionsExt;
            let mode = mode.unwrap_or_else(|| super::helpers::unix_mode(&from_meta));
            let _ = file.set_permissions(fs::Permissions::from_mode(mode));
        }
        #[cfg(not(unix))]
        let _ = mode;

        let mut buf = vec![0u8; COPY_BYTES];
        let mut written = 0u64;
        loop {
            self.fire_during_place(k, target);
            if let Some(e) = self.injected_attempt_error(k, 0) {
                return Err(copy(e));
            }
            if file.metadata().map_err(copy)?.len() != written {
                return Ok(false);
            }
            let step = self.copy_step(k, from_meta.len());
            let n = from.read(&mut buf[..step]).map_err(copy)?;
            if n == 0 {
                break;
            }
            file.write_all(&buf[..n]).map_err(copy)?;
            written += n as u64;
            #[cfg(test)]
            if written < from_meta.len() {
                self.maybe_crash(CrashPoint::AfterHalfWritten(k))?;
            }
        }
        #[cfg(test)]
        self.maybe_crash(CrashPoint::AfterWritten(k))?;
        // The user's own file, put back: it was not changed now.
        if source.parent() == target.parent()
            && let Ok(modified) = from_meta.modified()
        {
            let _ = file.set_modified(modified);
        }
        self.injected_attempt_error(k, 0).map_or_else(|| file.sync_all(), Err).map_err(copy)?;

        // Read back by name, still holding the handle: this is what everybody sees from now on.
        let claimed = ctx.journal.ops[k].claim.as_ref().map(|c| c.hash.clone());
        let found = self.hash_there(target).map_err(copy)?;
        if found != claimed {
            if blob_id_file(source).map_err(copy)? != claimed {
                return Err(copy(io::Error::other("the source changed while it was copied")));
            }
            return Ok(false);
        }
        drop(file);
        if let Some(parent) = target.parent() {
            self.sync_dir_checked(parent).map_err(copy)?;
        }
        Ok(true)
    }

    /// Ends an unfinished `place_exclusive` of op `k`: afterwards its target is complete, absent or
    /// somebody else's, and the claim is gone from the journal.
    pub(super) fn settle_claim(&self, ctx: &mut JournalCtx<'_>, k: usize) -> Result<(), WritebackError> {
        self.end_claim(ctx, k, Unplaced::Incomplete)
    }

    fn end_claim(&self, ctx: &mut JournalCtx<'_>, k: usize, unplaced: Unplaced) -> Result<(), WritebackError> {
        let Some(claim) = ctx.journal.ops[k].claim.clone() else { return Ok(()) };
        let target = join_rel(&ctx.journal.root, &ctx.journal.ops[k].path);
        let source = claim_source_path(ctx, &target, &claim.source);
        let part = target.with_file_name(&claim.part);

        // With the part there the target was dealt with before: what is there now came later.
        if fs::symlink_metadata(&part).is_err() && self.is_unplaced(ctx, k, &claim, unplaced, &target, &source)? {
            self.fire_unclaim(k, &target);
            match self.retry_io(k, || fs::rename(&target, &part)) {
                Err(e) if !is_absent(&e) => return Err(io_err("move an unfinished copy aside", e)),
                _ => {}
            }
            #[cfg(test)]
            self.maybe_crash(CrashPoint::InUnclaim(k))?;
        }
        match fs::symlink_metadata(&part) {
            // Anything but an empty file is kept in `rescued/`: it may have been saved over just now.
            Ok(meta) if meta.len() > 0 => {
                self.remove_registered_file(ctx, k, &part)?;
            }
            Ok(_) => self.retry_io(k, || fs::remove_file(&part)).map_err(|e| io_err("remove an unfinished copy", e))?,
            Err(e) if is_absent(&e) => {}
            Err(e) => return Err(io_err("stat an unfinished copy", e)),
        }

        ctx.journal.ops[k].claim = None;
        if let Err(e) = self.write_journal_checked(ctx.jdir, ctx.journal) {
            ctx.journal.ops[k].claim = Some(claim);
            return Err(io_err("forget the claimed name", e));
        }
        Ok(())
    }

    /// The blob id of the file at `target`; `None` when nothing is there, or a folder or a link,
    /// which this never makes. A file that cannot be read is an error: it may be ours.
    fn hash_there(&self, target: &Path) -> io::Result<Option<String>> {
        match fs::symlink_metadata(target) {
            Ok(meta) if meta.is_file() => {}
            Ok(_) => return Ok(None),
            Err(e) if is_absent(&e) => return Ok(None),
            Err(e) => return Err(e),
        }
        self.retry_io_raw(|| File::open(target).map(drop))?;
        blob_id_file(target)
    }

    /// Whether the file at `target` is ours and has to go. In doubt it is the user's.
    fn is_unplaced(
        &self,
        ctx: &JournalCtx<'_>,
        k: usize,
        claim: &JournalClaim,
        unplaced: Unplaced,
        target: &Path,
        source: &Path,
    ) -> Result<bool, WritebackError> {
        let Some(hash) = self.hash_there(target).map_err(|e| io_err("hash the claimed file", e))? else {
            return Ok(false);
        };
        if hash == claim.hash && unplaced == Unplaced::EvenComplete {
            return Ok(true);
        }
        if hash == claim.hash {
            // Complete, but maybe not on the disk yet.
            if let Ok(file) = OpenOptions::new().append(true).open(target) {
                let _ = file.sync_all();
            }
            return Ok(false);
        }
        let op = &ctx.journal.ops[k];
        let from_image = claim.source.contains('/');
        if from_image && (Some(&hash) == op.old_hash.as_ref() || Some(&hash) == op.new_hash.as_ref()) {
            return Ok(false);
        }
        if !claim.made {
            // Not a byte is written before `made` is on disk.
            return Ok(fs::symlink_metadata(target).is_ok_and(|m| m.len() == 0));
        }
        if fs::symlink_metadata(source).is_err() {
            // The source goes only after the copy is complete: what is there now came later.
            return Ok(false);
        }
        is_partial_copy(target, source).map_err(|e| io_err("compare the claimed file", e))
    }

    /// Removes `source` after it was put back at `target`. A copy, unlike a link, does not follow
    /// what a program still holding `source` writes into it: that is kept in `rescued/`.
    pub(super) fn remove_put_back(&self, ctx: &mut JournalCtx<'_>, k: usize, source: &Path, target: &Path) -> io::Result<()> {
        if ctx.journal.ops[k].exclusive {
            let hash = blob_id_file(source)?;
            let op = &ctx.journal.ops[k];
            if hash != op.old_hash && hash != op.new_hash && hash != blob_id_file(target).ok().flatten() {
                self.rescue_file(ctx, k, source).map_err(|e| match e {
                    WritebackError::Io { error, .. } => error,
                    other => io::Error::other(format!("{other:?}")),
                })?;
            }
        }
        self.retry_io(k, || fs::remove_file(source))
    }
}

fn claim_source_path(ctx: &JournalCtx<'_>, target: &Path, source: &str) -> PathBuf {
    if source.contains('/') { join_rel(ctx.jdir, source) } else { target.with_file_name(source) }
}
