use std::fs;
use std::io;
use std::path::Path;

use crate::local::journal::{self, blob_id_bytes, blob_id_file, copy_hashed, is_absent, sync_dir};
use crate::{fsutil, workspace_files};

use super::helpers::{io_err, is_busy_error, links_unsupported};
use super::{JournalCtx, Placed, WritebackError, Writer};

/// Where the content of a staged file came from.
pub(super) struct StagedImage<'a> {
    pub rel_dir: &'a str,
    /// In the journal directory.
    pub rel: &'a str,
    pub hash: Option<&'a str>,
    pub mode: u32,
}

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
                Err(err) => return Err(err),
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
                return Err(err);
            }
            match action() {
                Ok(()) => return Ok(()),
                Err(err) if is_busy_error(&err) && attempt < self.tuning.busy_retries => {
                    attempt += 1;
                    std::thread::sleep(self.tuning.busy_delay);
                }
                Err(err) => return Err(err),
            }
        }
    }

    /// Put `src` at `dst` without replacing anything already at `dst`: `hard_link(src, dst)`
    /// (atomic; fails with AlreadyExists when `dst` exists). `src` remains in place until the
    /// caller removes it. Never falls back to `fs::rename`; if hard links turn out unsupported,
    /// fails with `io::ErrorKind::Unsupported`. An op whose folder was found to have no hard links
    /// before the write-back began takes `place_exclusive` instead.
    pub(super) fn place_no_clobber(
        &self,
        ctx: &mut JournalCtx<'_>,
        op_idx: usize,
        rel_dir: &str,
        src: &Path,
        dst: &Path,
    ) -> Result<Placed, WritebackError> {
        if ctx.journal.ops[op_idx].exclusive {
            let name = src.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            return self.place_exclusive(ctx, op_idx, &name, None, None);
        }
        let link_res = if self.force_no_hard_links(rel_dir) {
            Err(io::Error::new(io::ErrorKind::Unsupported, "hard links disabled"))
        } else {
            self.retry_io(op_idx, || fs::hard_link(src, dst))
        };
        Ok(match link_res {
            Ok(()) => Placed::Done,
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => Placed::Taken,
            Err(err) if links_unsupported(&err) => Placed::Failed(io::Error::new(io::ErrorKind::Unsupported, err)),
            Err(err) => Placed::Failed(err),
        })
    }

    /// Put the new content of an op at its target: the staged file, or without hard links a copy of
    /// the image `img_rel` it was staged from. The staged file goes first then, which leaves room
    /// on a full volume for the copy, or for putting the old file back.
    pub(super) fn place_staged(
        &self,
        ctx: &mut JournalCtx<'_>,
        op_idx: usize,
        staged: &Path,
        target: &Path,
        image: &StagedImage<'_>,
    ) -> Result<Placed, WritebackError> {
        if !ctx.journal.ops[op_idx].exclusive {
            return self.place_no_clobber(ctx, op_idx, image.rel_dir, staged, target);
        }
        if let Err(e) = self.retry_io(op_idx, || fs::remove_file(staged)) {
            return Ok(Placed::Failed(e));
        }
        self.place_exclusive(ctx, op_idx, image.rel, Some(image.mode), image.hash)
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
            fsutil::ensure_private_dir(&rescued_dir).map_err(|e| io_err("create rescued dir", e))?;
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
            sync_dir(&rescued_dir).map_err(|e| io_err("sync rescued dir", e))?;
        }
        self.retry_io_raw(|| fs::remove_file(path)).map_err(|e| io_err("remove probe file", e))?;
        Ok(true)
    }

    /// Remove a registered temporary/old file according to the deletion rule:
    /// if its content matches neither old nor new hash, copy it into `rescued/` first.
    /// Returns `Ok(true)` if a file was removed.
    pub(super) fn remove_registered_file(&self, ctx: &mut JournalCtx<'_>, op_idx: usize, path: &Path) -> Result<bool, WritebackError> {
        let meta = match fs::symlink_metadata(path) {
            Err(e) if is_absent(&e) => return Ok(false),
            Err(e) => return Err(io_err("stat registered file", e)),
            Ok(m) => m,
        };
        if meta.file_type().is_symlink() || !meta.is_file() {
            return Ok(false);
        }
        let hash = blob_id_file(path).map_err(|e| io_err("hash registered file", e))?;
        let op = &ctx.journal.ops[op_idx];
        let is_known = hash.is_some() && (hash == op.old_hash || hash == op.new_hash);
        if !is_known {
            self.rescue_file(ctx, op_idx, path)?;
        }
        self.retry_io_raw(|| fs::remove_file(path)).map_err(|e| io_err("remove registered file", e))?;
        Ok(true)
    }

    /// Copy `path` into `<jdir>/rescued/<k>-<name>` (verifying hash and syncing) and record it.
    pub(super) fn rescue_file(&self, ctx: &mut JournalCtx<'_>, op_idx: usize, path: &Path) -> Result<String, WritebackError> {
        let rescued_dir = ctx.jdir.join("rescued");
        fsutil::ensure_private_dir(&rescued_dir).map_err(|e| io_err("create rescued dir", e))?;
        let base = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "file".into());
        let mut rel = format!("rescued/{op_idx}-{base}");
        let mut dst = ctx.jdir.join(&rel);
        let mut seq = 1u32;
        while dst.exists() {
            rel = format!("rescued/{op_idx}-{seq}-{base}");
            dst = ctx.jdir.join(&rel);
            seq += 1;
        }
        let (mut src, len) = workspace_files::open_regular(path)
            .ok_or_else(|| io_err("open file to rescue", io::Error::new(io::ErrorKind::InvalidInput, "not regular")))?;
        let copied_hash = copy_hashed(&mut src, len, &dst).map_err(|e| io_err("copy rescued file", e))?;
        let verify_hash = blob_id_file(&dst).map_err(|e| io_err("verify rescued file", e))?;
        if verify_hash.as_deref() != Some(copied_hash.as_str()) {
            return Err(WritebackError::Journal("rescued file hash verification failed".into()));
        }
        sync_dir(&rescued_dir).map_err(|e| io_err("sync rescued dir", e))?;
        ctx.journal.ops[op_idx].rescued.push(rel.clone());
        journal::write(ctx.jdir, ctx.journal).map_err(|e| io_err("write journal after rescue", e))?;
        Ok(rel)
    }

    pub(super) fn move_aside_to_old(&self, op_idx: usize, target: &Path, old_path: &Path) -> io::Result<()> {
        // Call 1/2 of fs::rename in this module (shared by M2 and D1): move target aside to O.
        self.retry_io(op_idx, || fs::rename(target, old_path))
    }

    pub(super) fn move_aside_to_m5(&self, op_idx: usize, target: &Path, m5_path: &Path) -> io::Result<()> {
        // Call 2/2 of fs::rename in this module: move target aside to rtmp/tmp in M5 / N3a.
        self.retry_io(op_idx, || fs::rename(target, m5_path))
    }
}
