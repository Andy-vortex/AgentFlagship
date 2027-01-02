//! Purge-specific mirror rebuild and temporary post-swap worktree helpers.
//!
//! Separated from `local/mirror.rs` to stay within the module size budget while reusing all
//! `Area`, `git`, `configure`, and `copy_all` primitives from the parent module.

use std::collections::BTreeSet;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use super::super::scan::{ScanOptions, ScanReport, Skipped, UserApproval};
use super::{
    Area, IMPORT_GIT_LIMIT, MirrorError, Phase, SMALL_GIT_LIMIT, SYNC_GIT_LIMIT, Source, configure, copy_all, git, head, out, recorded,
    run_git, scan_and_admit, screen, under, verify,
};

/// Result of building a fresh single-commit mirror in `staging` for `local::purge` (plan 5.2 step 3).
#[derive(Debug, Clone)]
pub(crate) struct PurgeBuild {
    pub head: String,
    pub expected_files: Vec<String>,
    pub carried_over: Vec<String>,
    pub skipped: Vec<Skipped>,
    pub config_bytes: Vec<u8>,
    pub exclude_bytes: Vec<u8>,
    pub report: ScanReport,
}

/// Builds a fresh 1-commit mirror at `staging` (using `--template=`) from the user's folder,
/// carrying over any unreadable / cloud-only files that are still within the included scope from
/// `old_mirror`'s `main` (never carrying over any path excluded by `options`).
#[allow(clippy::too_many_arguments)]
pub(crate) async fn build_for_purge(
    area: &Area,
    staging: &Path,
    old_mirror: &Path,
    options: &ScanOptions<'_>,
    source: &dyn Source,
    approval: Option<&UserApproval>,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(Phase, u64, u64),
) -> Result<PurgeBuild, MirrorError> {
    let report = scan_and_admit(area, options, source, approval, cancel, progress)?;
    area.prepare()?;
    area.make_dir(staging)?;
    run_git(staging, &["init", "--quiet", "--template=", "--object-format=sha1", "--initial-branch=main", "."], SMALL_GIT_LIMIT).await?;
    let (config_bytes, exclude_bytes) = configure(area, staging, &area.mirror(), options).await?;
    let (files, mut skipped) = screen(&report.files);
    let mut copying = copy_all(area, staging, options.single_file_bytes, &files, &|_, _| false, source, cancel, progress)?;

    // Carry over unreadable / cloud-only files that are still within the included scope from
    // `old_mirror`'s `main` (plan 5.2: "读不到或只在云端、但仍在纳入范围的文件：从旧副本 main 的当前版本带过来，
    // 并列出来。被规则排除的绝不带。").
    let mut carried_over = Vec::new();
    let unreadable: Vec<String> = report.unreadable.iter().map(|s| s.rel.clone()).chain(report.cloud_only.iter().cloned()).collect();
    let copy_skipped_rels: BTreeSet<String> = copying.skipped.iter().map(|s| s.rel.clone()).collect();
    if (!unreadable.is_empty() || !copy_skipped_rels.is_empty()) && old_mirror.join(".git").is_dir() {
        let old_tracked = recorded(old_mirror, SYNC_GIT_LIMIT).await?;
        let held = |rel: &str| {
            copy_skipped_rels.contains(rel) || unreadable.iter().any(|u| u == rel || (u.ends_with('/') && rel.starts_with(u.as_str())))
        };
        for rel in &old_tracked {
            if copying.placed.contains(rel) || !held(rel) {
                continue;
            }
            if cancel.load(Ordering::Relaxed) {
                return Err(MirrorError::Cancelled);
            }
            let spec = format!("refs/heads/main:{rel}");
            let limit = usize::try_from(options.single_file_bytes).unwrap_or(usize::MAX);
            let (size, bytes) = out::preview_blob(old_mirror, &spec, limit).await?;
            if size <= options.single_file_bytes && bytes.len() as u64 == size {
                let dest = under(staging, rel);
                if let Some(parent) = dest.parent() {
                    area.make_dir(parent)?;
                }
                area.put(&dest, &bytes)?;
                copying.placed.insert(rel.clone());
                carried_over.push(rel.clone());
            }
        }
    }

    skipped.extend(copying.skipped);
    progress(Phase::Recording, copying.copied, copying.bytes);
    git(staging, &["add", "--all", "--force", "--", "."], IMPORT_GIT_LIMIT).await?;
    git(staging, &["commit", "--quiet", "--no-verify", "--allow-empty", "-m", "导入本地文件夹"], IMPORT_GIT_LIMIT).await?;
    verify(staging, &copying.placed, IMPORT_GIT_LIMIT).await?;
    skipped.sort_by(|a, b| a.rel.cmp(&b.rel));
    carried_over.sort();
    carried_over.dedup();
    let expected_files: Vec<String> = copying.placed.into_iter().collect();
    Ok(PurgeBuild { head: head(staging).await?, expected_files, carried_over, skipped, config_bytes, exclude_bytes, report })
}

/// Creates a detached temporary worktree of `mirror` at `wt_dir` for post-swap verification.
pub(crate) async fn add_detached_worktree(mirror: &Path, wt_dir: &Path, rev: &str) -> Result<(), MirrorError> {
    let wt_str = wt_dir.to_string_lossy().into_owned();
    git(mirror, &["worktree", "add", "--detach", &wt_str, rev], SMALL_GIT_LIMIT).await?;
    Ok(())
}

/// Removes a temporary worktree of `mirror` and prunes its metadata.
pub(crate) async fn remove_worktree(mirror: &Path, wt_dir: &Path) -> Result<(), MirrorError> {
    let wt_str = wt_dir.to_string_lossy().into_owned();
    let rm = git(mirror, &["worktree", "remove", "--force", &wt_str], SMALL_GIT_LIMIT).await;
    let prune = git(mirror, &["worktree", "prune"], SMALL_GIT_LIMIT).await;
    rm?;
    prune?;
    Ok(())
}
