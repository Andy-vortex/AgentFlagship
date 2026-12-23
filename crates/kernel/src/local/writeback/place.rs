use std::fs;
use std::io;
use std::path::Path;

use crate::local::journal::{self, blob_id_bytes, blob_id_file, copy_hashed, is_absent, sync_dir};
use crate::{fsutil, workspace_files};

use super::helpers::{classify_target, io_err, is_busy_error, join_rel, links_unsupported};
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

    /// What is at the target of the op now.
    pub(super) fn class_of(&self, ctx: &JournalCtx<'_>, k: usize) -> TargetClass {
        #[cfg(test)]
        if let Some(look) = &self.hooks.before_look {
            look(k, &ctx.journal.root);
        }
        // Without its folder every file looks deleted.
        if !Writer::still_there(ctx) {
            return TargetClass::Unreadable;
        }
        let op = &ctx.journal.ops[k];
        let target = join_rel(&ctx.journal.root, &op.path);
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

    /// Put `src` at `dst` without replacing anything already at `dst`: `hard_link(src, dst)`
    /// (atomic; fails with AlreadyExists when `dst` exists). `src` remains in place until the
    /// caller removes it. Never falls back to `fs::rename`; if hard links are unsupported,
    /// returns `Err(io::ErrorKind::Unsupported)`.
    pub(super) fn place_no_clobber(&self, op_idx: usize, rel_dir: &str, src: &Path, dst: &Path) -> Result<(), io::Error> {
        let link_res = if self.force_no_hard_links(rel_dir) {
            Err(io::Error::new(io::ErrorKind::Unsupported, "hard links disabled"))
        } else {
            self.retry_io(op_idx, || fs::hard_link(src, dst))
        };
        match link_res {
            Ok(()) => Ok(()),
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => Err(err),
            Err(err) if links_unsupported(&err) => Err(io::Error::new(io::ErrorKind::Unsupported, err)),
            Err(err) => Err(err),
        }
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
