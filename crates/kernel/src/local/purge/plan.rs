//! Read-only inventory of what old content would be cleared from a local folder project's internal
//! copy, where it is currently stored, what unmerged work exists across the mirror and member
//! worktrees, and which write-back undos would be invalidated (LK3-1).
//!
//! Invariants:
//! - Strictly read-only: no filesystem writes, renames, or deletions; only read-only Git queries
//!   through `super::super::unmerged`.
//! - Unknown counts as present (`Presence::Unclear`): never conflate an unreadable directory,
//!   symlink escape, silent Git failure, or parse error with `Presence::Absent`.
//! - User folder is only read and checked with `registry::in_place` and `drift::behind_a_link`.
//! - Paths with non-ASCII / Chinese characters, spaces, quotes, or newlines are read with `-z`
//!   (or `-c core.quotepath=false`).

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::super::journal;
use super::super::registry;
use super::super::rules::Rules;
use super::super::scan::ScanReport;
use super::super::unmerged;
use super::git_dir::{
    inspect_rescued_and_replaced, inspect_worktree_checkouts, inspect_writeback_history, is_hex_oid, scan_other_git_entries,
};
use super::scan_places::{
    build_dangling_and_staged, build_unmerged_work, check_not_symlink, collect_staged_entries, discover_worktrees, err_to_reason,
    hash_included_files, inspect_branches, inspect_main_history, inspect_pack_files, inspect_reflogs, inspect_stash,
    read_all_history_blobs, read_all_refs, read_commit_parents, read_single_commit_blobs, read_unreachable_objects, scan_lost_found,
};
use crate::util;

const PLAN_DIGEST_DOMAIN: &str = "local-purge-plan-v1";
pub(super) const MAIN_REF: &str = "refs/heads/main";
pub(super) const STASH_REF: &str = "refs/stash";

/// Tri-state presence used across the entire purge plan.
/// Callers MUST distinguish `Unclear` from `Absent` ("查不出算有").
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "camelCase")]
pub enum Presence<T> {
    Absent,
    Present { items: Vec<T> },
    Unclear { partial: Vec<T>, reasons: Vec<UnclearReason> },
}

impl<T> Presence<T> {
    pub fn from_parts(items: Vec<T>, mut reasons: Vec<UnclearReason>) -> Self {
        reasons.sort();
        reasons.dedup();
        if !reasons.is_empty() {
            Presence::Unclear { partial: items, reasons }
        } else if items.is_empty() {
            Presence::Absent
        } else {
            Presence::Present { items }
        }
    }

    pub fn is_clear_absent(&self) -> bool {
        matches!(self, Presence::Absent)
    }

    pub fn is_unclear(&self) -> bool {
        matches!(self, Presence::Unclear { .. })
    }

    pub fn has_or_unclear(&self) -> bool {
        !self.is_clear_absent()
    }

    pub fn items(&self) -> &[T] {
        match self {
            Presence::Absent => &[],
            Presence::Present { items } => items,
            Presence::Unclear { partial, .. } => partial,
        }
    }

    pub fn reasons(&self) -> &[UnclearReason] {
        match self {
            Presence::Unclear { reasons, .. } => reasons,
            _ => &[],
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UnclearReason {
    pub where_at: String,
    pub why: String,
}

impl UnclearReason {
    pub fn new(where_at: impl Into<String>, why: impl Into<String>) -> Self {
        Self { where_at: where_at.into(), why: why.into() }
    }
}

/// A run that is still waiting for the user's decision (its candidate can still be written back).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UndecidedRun {
    pub run_id: String,
    pub goal: String,
    pub branch: Option<String>,
    pub candidate_sha: Option<String>,
}

/// Read-only input for [`build_plan`].
#[derive(Debug, Clone)]
pub struct PlanInput<'a> {
    pub project_id: &'a str,
    pub user_root: &'a Path,
    pub project_data_dir: &'a Path,
    pub mirror_path: &'a Path,
    pub rules: &'a Rules,
    pub scan: &'a ScanReport,
    pub undecided_runs: &'a [UndecidedRun],
    pub extra_worktrees: &'a [PathBuf],
}

/// Content whose bytes are identical to a still-included file; rebuilding cannot remove this blob.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SharedContent {
    pub blob_oid: String,
    pub still_included_at: Vec<String>,
}

/// One historical path that is no longer in the current scan/rules and will be cleared.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PurgeTarget {
    pub path: String,
    /// All historical blob OIDs observed for this path (sorted, deduplicated).
    pub blob_oids: Vec<String>,
    /// Subset of `blob_oids` whose identical content still lives in a currently included file.
    pub shared_content: Vec<SharedContent>,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MainHistoryEntry {
    pub commit_oid: String,
    pub path: String,
    pub blob_oid: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BranchHidingEntry {
    pub ref_name: String,
    pub tip_oid: String,
    pub matched_paths: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StashHidingEntry {
    pub commit_oid: String,
    pub selector: String,
    pub message: String,
    pub matched_paths: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReflogHidingEntry {
    pub source: String,
    pub commit_oid: String,
    pub selector: String,
    pub matched_paths: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum DanglingOrStagedEntry {
    DanglingObject { object_type: String, oid: String, matched_paths: Vec<String> },
    StagedEntry { where_at: String, path: String, blob_oid: String },
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LostFoundEntry {
    pub rel_path: String,
    pub oid: Option<String>,
    pub bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PackFileEntry {
    pub pack_name: String,
    pub has_keep: bool,
    pub bytes: u64,
    pub matched_oids: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorktreeCheckoutEntry {
    pub worktree_path: String,
    pub matched_paths: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WritebackHistoryEntry {
    pub record_id: String,
    pub created_at_ms: i64,
    pub matched_paths: Vec<String>,
    pub has_pre: bool,
    pub has_new: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum UserBackupKind {
    Rescued,
    Replaced,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UserBackupEntry {
    pub kind: UserBackupKind,
    pub record_id: Option<String>,
    pub rel_path: String,
}

/// An unrecognized file inside `.git/` that is not owned by any dedicated hiding category
/// (Invariant 2). Listed by relative path and byte size without reading its contents.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OtherGitEntry {
    pub rel_path: String,
    pub bytes: u64,
}

/// Every place where old content can hide (plan section 2 rows 1-8, 10, 11, plus unrecognized
/// `.git/` entries).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HidingPlaces {
    pub main_history: Presence<MainHistoryEntry>,
    pub branches: Presence<BranchHidingEntry>,
    pub stash: Presence<StashHidingEntry>,
    pub reflogs: Presence<ReflogHidingEntry>,
    pub dangling_and_staged: Presence<DanglingOrStagedEntry>,
    pub lost_found: Presence<LostFoundEntry>,
    pub pack_files: Presence<PackFileEntry>,
    pub worktree_checkouts: Presence<WorktreeCheckoutEntry>,
    pub writeback_history: Presence<WritebackHistoryEntry>,
    pub rescued_and_replaced: Presence<UserBackupEntry>,
    pub other_git_entries: Presence<OtherGitEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MirrorFinding {
    pub kind: String,
    pub text: String,
    pub detail: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorktreeUnmerged {
    pub worktree_path: String,
    pub uncommitted: Vec<String>,
    pub untracked: Vec<String>,
    pub ignored: Vec<String>,
    pub can_write_back: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum UnmergedItemKind {
    CandidateBranch,
    Stash,
    DanglingCommit,
    WorktreeFile,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UnmergedItem {
    pub kind: UnmergedItemKind,
    pub label: String,
    pub detail: String,
    pub can_write_back: bool,
}

/// All unmerged work across the mirror and every member worktree (plan 5.1 #5, 5.3).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UnmergedWork {
    pub mirror_findings: Presence<MirrorFinding>,
    pub worktrees: Presence<WorktreeUnmerged>,
    pub items: Presence<UnmergedItem>,
}

/// A write-back record whose entire undo capability will be lost because it contains a target path.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LostUndo {
    pub record_id: String,
    pub created_at_ms: i64,
    pub matched_paths: Vec<String>,
}

/// Full read-only purge inventory and its stable length-prefixed SHA-256 digest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PurgePlan {
    pub project_id: String,
    pub user_root: String,
    pub mirror_path: String,
    pub user_folder_in_place: bool,
    pub targets: Presence<PurgeTarget>,
    /// Extra OIDs to verify absent (e.g. plaintext blobs found only in `.git/lost-found/other/`).
    pub extra_purge_oids: Vec<String>,
    /// All old commit SHAs observed in the mirror before rebuild (for post-swap verification).
    pub old_commits: Vec<String>,
    pub hiding: HidingPlaces,
    pub unmerged: UnmergedWork,
    pub lost_undos: Presence<LostUndo>,
    pub digest: String,
}

impl PurgePlan {
    /// True if any section of the plan could not be fully determined.
    pub fn has_unclear(&self) -> bool {
        self.targets.is_unclear()
            || self.hiding.main_history.is_unclear()
            || self.hiding.branches.is_unclear()
            || self.hiding.stash.is_unclear()
            || self.hiding.reflogs.is_unclear()
            || self.hiding.dangling_and_staged.is_unclear()
            || self.hiding.lost_found.is_unclear()
            || self.hiding.pack_files.is_unclear()
            || self.hiding.worktree_checkouts.is_unclear()
            || self.hiding.writeback_history.is_unclear()
            || self.hiding.rescued_and_replaced.is_unclear()
            || self.hiding.other_git_entries.is_unclear()
            || self.unmerged.mirror_findings.is_unclear()
            || self.unmerged.worktrees.is_unclear()
            || self.unmerged.items.is_unclear()
            || self.lost_undos.is_unclear()
    }

    /// Recomputes the canonical SHA-256 digest of this plan (domain-tagged, length-prefixed).
    pub fn compute_digest(&self) -> String {
        let mut h = Sha256::new();
        push_field(&mut h, PLAN_DIGEST_DOMAIN.as_bytes());
        push_field(&mut h, self.project_id.as_bytes());
        push_field(&mut h, self.user_root.as_bytes());
        push_field(&mut h, self.mirror_path.as_bytes());
        push_bool(&mut h, self.user_folder_in_place);

        push_presence(&mut h, "targets", &self.targets, |h, t| {
            push_field(h, t.path.as_bytes());
            push_str_slice(h, &t.blob_oids);
            push_len(h, t.shared_content.len());
            for sc in &t.shared_content {
                push_field(h, sc.blob_oid.as_bytes());
                push_str_slice(h, &sc.still_included_at);
            }
        });
        push_str_slice(&mut h, &self.extra_purge_oids);
        push_str_slice(&mut h, &self.old_commits);

        push_presence(&mut h, "hiding.main_history", &self.hiding.main_history, |h, e| {
            push_field(h, e.commit_oid.as_bytes());
            push_field(h, e.path.as_bytes());
            push_opt_str(h, e.blob_oid.as_deref());
        });
        push_presence(&mut h, "hiding.branches", &self.hiding.branches, |h, e| {
            push_field(h, e.ref_name.as_bytes());
            push_field(h, e.tip_oid.as_bytes());
            push_str_slice(h, &e.matched_paths);
        });
        push_presence(&mut h, "hiding.stash", &self.hiding.stash, |h, e| {
            push_field(h, e.commit_oid.as_bytes());
            push_field(h, e.selector.as_bytes());
            push_field(h, e.message.as_bytes());
            push_str_slice(h, &e.matched_paths);
        });
        push_presence(&mut h, "hiding.reflogs", &self.hiding.reflogs, |h, e| {
            push_field(h, e.source.as_bytes());
            push_field(h, e.commit_oid.as_bytes());
            push_field(h, e.selector.as_bytes());
            push_str_slice(h, &e.matched_paths);
        });
        push_presence(&mut h, "hiding.dangling_and_staged", &self.hiding.dangling_and_staged, |h, e| match e {
            DanglingOrStagedEntry::DanglingObject { object_type, oid, matched_paths } => {
                push_field(h, b"dangling");
                push_field(h, object_type.as_bytes());
                push_field(h, oid.as_bytes());
                push_str_slice(h, matched_paths);
            }
            DanglingOrStagedEntry::StagedEntry { where_at, path, blob_oid } => {
                push_field(h, b"staged");
                push_field(h, where_at.as_bytes());
                push_field(h, path.as_bytes());
                push_field(h, blob_oid.as_bytes());
            }
        });
        push_presence(&mut h, "hiding.lost_found", &self.hiding.lost_found, |h, e| {
            push_field(h, e.rel_path.as_bytes());
            push_opt_str(h, e.oid.as_deref());
            h.update(e.bytes.to_le_bytes());
        });
        push_presence(&mut h, "hiding.pack_files", &self.hiding.pack_files, |h, e| {
            push_field(h, e.pack_name.as_bytes());
            push_bool(h, e.has_keep);
            h.update(e.bytes.to_le_bytes());
            push_str_slice(h, &e.matched_oids);
        });
        push_presence(&mut h, "hiding.worktree_checkouts", &self.hiding.worktree_checkouts, |h, e| {
            push_field(h, e.worktree_path.as_bytes());
            push_str_slice(h, &e.matched_paths);
        });
        push_presence(&mut h, "hiding.writeback_history", &self.hiding.writeback_history, |h, e| {
            push_field(h, e.record_id.as_bytes());
            h.update(e.created_at_ms.to_le_bytes());
            push_str_slice(h, &e.matched_paths);
            push_bool(h, e.has_pre);
            push_bool(h, e.has_new);
        });
        push_presence(&mut h, "hiding.rescued_and_replaced", &self.hiding.rescued_and_replaced, |h, e| {
            push_field(
                h,
                match e.kind {
                    UserBackupKind::Rescued => b"rescued",
                    UserBackupKind::Replaced => b"replaced",
                },
            );
            push_opt_str(h, e.record_id.as_deref());
            push_field(h, e.rel_path.as_bytes());
        });
        push_presence(&mut h, "hiding.other_git_entries", &self.hiding.other_git_entries, |h, e| {
            push_field(h, e.rel_path.as_bytes());
            h.update(e.bytes.to_le_bytes());
        });

        push_presence(&mut h, "unmerged.mirror_findings", &self.unmerged.mirror_findings, |h, e| {
            push_field(h, e.kind.as_bytes());
            push_field(h, e.text.as_bytes());
            push_opt_str(h, e.detail.as_deref());
        });
        push_presence(&mut h, "unmerged.worktrees", &self.unmerged.worktrees, |h, e| {
            push_field(h, e.worktree_path.as_bytes());
            push_str_slice(h, &e.uncommitted);
            push_str_slice(h, &e.untracked);
            push_str_slice(h, &e.ignored);
            push_bool(h, e.can_write_back);
        });
        push_presence(&mut h, "unmerged.items", &self.unmerged.items, |h, e| {
            push_field(
                h,
                match e.kind {
                    UnmergedItemKind::CandidateBranch => b"candidate_branch",
                    UnmergedItemKind::Stash => b"stash",
                    UnmergedItemKind::DanglingCommit => b"dangling_commit",
                    UnmergedItemKind::WorktreeFile => b"worktree_file",
                },
            );
            push_field(h, e.label.as_bytes());
            push_field(h, e.detail.as_bytes());
            push_bool(h, e.can_write_back);
        });

        push_presence(&mut h, "lost_undos", &self.lost_undos, |h, e| {
            push_field(h, e.record_id.as_bytes());
            h.update(e.created_at_ms.to_le_bytes());
            push_str_slice(h, &e.matched_paths);
        });

        util::hex(&h.finalize())
    }
}

fn push_field(h: &mut Sha256, bytes: &[u8]) {
    h.update((bytes.len() as u64).to_le_bytes());
    h.update(bytes);
}

fn push_len(h: &mut Sha256, len: usize) {
    h.update((len as u64).to_le_bytes());
}

fn push_bool(h: &mut Sha256, value: bool) {
    h.update([u8::from(value)]);
}

fn push_opt_str(h: &mut Sha256, value: Option<&str>) {
    match value {
        Some(s) => {
            push_bool(h, true);
            push_field(h, s.as_bytes());
        }
        None => push_bool(h, false),
    }
}

fn push_str_slice(h: &mut Sha256, items: &[String]) {
    push_len(h, items.len());
    for item in items {
        push_field(h, item.as_bytes());
    }
}

fn push_presence<T>(h: &mut Sha256, label: &str, p: &Presence<T>, mut write_item: impl FnMut(&mut Sha256, &T)) {
    push_field(h, label.as_bytes());
    match p {
        Presence::Absent => push_field(h, b"absent"),
        Presence::Present { items } => {
            push_field(h, b"present");
            push_len(h, items.len());
            for item in items {
                write_item(h, item);
            }
        }
        Presence::Unclear { partial, reasons } => {
            push_field(h, b"unclear");
            push_len(h, partial.len());
            for item in partial {
                write_item(h, item);
            }
            push_len(h, reasons.len());
            for r in reasons {
                push_field(h, r.where_at.as_bytes());
                push_field(h, r.why.as_bytes());
            }
        }
    }
}

#[derive(Debug, Clone)]
pub(super) struct WorktreeInfo {
    pub(super) id: String,
    pub(super) git_dir: Option<PathBuf>,
    pub(super) checkout_dir: Option<PathBuf>,
}

/// Builds the complete read-only purge plan for a local folder project.
pub async fn build_plan(input: &PlanInput<'_>) -> PurgePlan {
    // Keep `rules` referenced cleanly for future callers and ensure its scan rules are well-formed.
    let _ = input.rules.single_file_bytes;
    let user_folder_in_place = registry::in_place(input.user_root);
    let git_dir = input.mirror_path.join(".git");

    let scan_paths: BTreeSet<String> = input.scan.files.iter().map(|e| e.rel.clone()).collect();
    let (included_blobs, mut target_reasons) = hash_included_files(input.user_root, input.scan, user_folder_in_place);

    // Check mirror folder safety (do not follow symlinks out of the internal copy).
    let mirror_link_err = check_not_symlink(input.mirror_path, "mirror").err().or_else(|| check_not_symlink(&git_dir, "mirror/.git").err());

    // 1. Discover worktrees (registered under .git/worktrees + extra_worktrees).
    let (worktrees, wt_discover_reasons) = discover_worktrees(&git_dir, input.mirror_path, input.extra_worktrees).await;

    // 2. Collect all refs via for-each-ref.
    let refs_res = if let Some(err) = &mirror_link_err { Err(err.clone()) } else { read_all_refs(&git_dir).await };

    // 3. Collect unreachable objects via read-only fsck (NO --lost-found).
    let fsck_res = if let Some(err) = &mirror_link_err { Err(err.clone()) } else { read_unreachable_objects(&git_dir).await };

    // 3b. Collect full commit parent graph once so branch/main history inspection avoids spawning
    //     `git log` per branch.
    let commit_parents_res = if let Some(err) = &mirror_link_err { Err(err.clone()) } else { read_commit_parents(&git_dir).await };

    // 4. Collect all historical (commit -> (path -> blobs)) across --all --reflog + unreachable commits.
    let mut history_map: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut commit_paths: BTreeMap<String, BTreeMap<String, BTreeSet<String>>> = BTreeMap::new();
    let mut all_history_commits: BTreeSet<String> = BTreeSet::new();
    let mut old_commits: BTreeSet<String> = BTreeSet::new();

    if let Some(err) = &mirror_link_err {
        target_reasons.push(err.clone());
    } else {
        match read_all_history_blobs(&git_dir).await {
            Ok((commits, by_commit)) => {
                all_history_commits.extend(commits.iter().cloned());
                old_commits.extend(commits);
                for (cid, path_blobs) in by_commit {
                    for (p, oids) in &path_blobs {
                        history_map.entry(p.clone()).or_default().extend(oids.iter().cloned());
                    }
                    commit_paths.insert(cid, path_blobs);
                }
            }
            Err(reason) => target_reasons.push(reason),
        }
        if let Ok(unreach) = &fsck_res {
            for (kind, oid) in unreach {
                if kind == "commit" {
                    old_commits.insert(oid.clone());
                    match read_single_commit_blobs(&git_dir, oid).await {
                        Ok(path_blobs) => {
                            for (p, oids) in &path_blobs {
                                history_map.entry(p.clone()).or_default().extend(oids.iter().cloned());
                            }
                            commit_paths.entry(oid.clone()).or_default().extend(path_blobs);
                        }
                        Err(reason) => target_reasons.push(reason),
                    }
                }
            }
        }
        // Also collect commits reachable only from a member worktree's own HEAD reflog.
        for wt in &worktrees {
            let Some(wt_git_dir) = &wt.git_dir else { continue };
            if matches!(fs::symlink_metadata(wt_git_dir.join("logs")), Err(e) if journal::is_absent(&e)) {
                continue;
            }
            match unmerged::ask(wt_git_dir, &["log", "-g", "HEAD", "--format=%H"]).await {
                Ok(out) => {
                    for line in out.lines().filter(|l| !l.is_empty()) {
                        let cid = line.trim();
                        if !is_hex_oid(cid) {
                            target_reasons.push(UnclearReason::new(format!("worktree:{}:reflog", wt.id), format!("非法提交号：{line}")));
                            continue;
                        }
                        old_commits.insert(cid.to_string());
                        if !commit_paths.contains_key(cid) {
                            match read_single_commit_blobs(&git_dir, cid).await {
                                Ok(path_blobs) => {
                                    for (p, oids) in &path_blobs {
                                        history_map.entry(p.clone()).or_default().extend(oids.iter().cloned());
                                    }
                                    commit_paths.insert(cid.to_string(), path_blobs);
                                }
                                Err(reason) => target_reasons.push(reason),
                            }
                        }
                    }
                }
                Err(e) => target_reasons.push(err_to_reason(format!("worktree:{}:reflog", wt.id), e)),
            }
        }
    }

    // 5. Collect staged entries in main mirror + every member worktree (P4: staged but never committed).
    let (staged_entries, staged_reasons) =
        if let Some(err) = &mirror_link_err { (Vec::new(), vec![err.clone()]) } else { collect_staged_entries(&git_dir, &worktrees).await };
    for st in &staged_entries {
        if let DanglingOrStagedEntry::StagedEntry { path, blob_oid, .. } = st {
            history_map.entry(path.clone()).or_default().insert(blob_oid.clone());
        }
    }

    // 6. Inspect `.git/lost-found/` (P5: plaintext files left by prior `fsck --lost-found`).
    let (lost_found, extra_purge_oids) = scan_lost_found(&git_dir, &included_blobs);

    // 7. Build PurgeTargets: paths seen in history/index that are NOT in current `scan_paths`.
    let mut target_items: Vec<PurgeTarget> = Vec::new();
    for (path, oids) in &history_map {
        if !scan_paths.contains(path) {
            let mut sorted_oids: Vec<String> = oids.iter().cloned().collect();
            sorted_oids.sort();
            let mut shared_content = Vec::new();
            for oid in &sorted_oids {
                if let Some(where_included) = included_blobs.get(oid) {
                    shared_content
                        .push(SharedContent { blob_oid: oid.clone(), still_included_at: where_included.iter().cloned().collect() });
                }
            }
            target_items.push(PurgeTarget { path: path.clone(), blob_oids: sorted_oids, shared_content });
        }
    }
    target_items.sort();
    let targets = Presence::from_parts(target_items, target_reasons);

    // 8. Hiding place #1: main history (receives whole `Presence<PurgeTarget>`, Invariant 3).
    let main_history = inspect_main_history(&git_dir, &refs_res, &targets, &commit_parents_res, &all_history_commits, &commit_paths).await;

    // 9. Hiding place #2: candidate / member branches (and other non-main, non-stash refs).
    let (branches, branch_unmerged_items) =
        inspect_branches(&git_dir, &refs_res, &targets, &commit_parents_res, &all_history_commits, &commit_paths, input.undecided_runs)
            .await;

    // 10. Hiding place #3: stash (shared across all worktrees).
    let (stash, stash_unmerged_items) = inspect_stash(&git_dir, &refs_res, &targets, &commit_paths).await;

    // 11. Hiding place #4: reflogs (main + every member worktree).
    let reflogs = inspect_reflogs(&git_dir, &worktrees, &targets, &commit_paths, &mirror_link_err, &wt_discover_reasons).await;

    // 12. Hiding place #5: dangling objects + staged-but-uncommitted.
    let (dangling_and_staged, dangling_unmerged_items) =
        build_dangling_and_staged(&fsck_res, staged_entries, staged_reasons, &targets, &commit_paths);

    // 13. Hiding place #7: pack files (including `.keep`).
    let pack_files = inspect_pack_files(&git_dir, &targets, &extra_purge_oids, &commit_paths, &mirror_link_err).await;

    // 14. Hiding place #8: member worktree checkouts.
    let worktree_checkouts = inspect_worktree_checkouts(&worktrees, &targets, &wt_discover_reasons);

    // 15. Hiding place #10 & Lost undos: write-back history (`history/<id>/pre`, `new`/`post`).
    let (writeback_history, lost_undos) = inspect_writeback_history(input.project_data_dir, &targets);

    // 16. Hiding place #11: `rescued` and `replaced`.
    let rescued_and_replaced = inspect_rescued_and_replaced(input.project_data_dir);

    // 16b. Invariant 2: unrecognized entries inside `.git/`.
    let other_git_entries = if let Some(err) = &mirror_link_err {
        Presence::from_parts(Vec::new(), vec![err.clone()])
    } else {
        scan_other_git_entries(&git_dir)
    };

    // 17. Unmerged work: `unmerged::look` on mirror + per-worktree uncommitted/untracked/ignored + unified items.
    let unmerged = build_unmerged_work(
        input.mirror_path,
        &worktrees,
        &mirror_link_err,
        &wt_discover_reasons,
        branch_unmerged_items,
        stash_unmerged_items,
        dangling_unmerged_items,
    )
    .await;

    let mut plan = PurgePlan {
        project_id: input.project_id.to_string(),
        user_root: input.user_root.to_string_lossy().into_owned(),
        mirror_path: input.mirror_path.to_string_lossy().into_owned(),
        user_folder_in_place,
        targets,
        extra_purge_oids,
        old_commits: old_commits.into_iter().collect(),
        hiding: HidingPlaces {
            main_history,
            branches,
            stash,
            reflogs,
            dangling_and_staged,
            lost_found,
            pack_files,
            worktree_checkouts,
            writeback_history,
            rescued_and_replaced,
            other_git_entries,
        },
        unmerged,
        lost_undos,
        digest: String::new(),
    };
    plan.digest = plan.compute_digest();
    plan
}
