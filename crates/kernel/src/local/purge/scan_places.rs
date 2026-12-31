//! Read-only Git and disk inspectors for [`super::plan::build_plan`].
//!
//! Strictly read-only: no filesystem writes, renames, or deletions; all Git queries run through
//! `super::super::unmerged`. Guarded by `purge_module_has_no_way_to_write_or_delete`.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use super::super::drift::{self, Now};
use super::super::files;
use super::super::journal;
use super::super::registry;
use super::super::scan::ScanReport;
use super::super::unmerged::{self, UnmergedError};
use super::super::watch::Watch;
use super::git_dir::is_hex_oid;
use super::plan::{
    BranchHidingEntry, DanglingOrStagedEntry, LostFoundEntry, MAIN_REF, MainHistoryEntry, MirrorFinding, PackFileEntry, Presence,
    PurgeTarget, ReflogHidingEntry, STASH_REF, StashHidingEntry, UnclearReason, UndecidedRun, UnmergedItem, UnmergedItemKind, UnmergedWork,
    WorktreeInfo, WorktreeUnmerged,
};

pub(super) type CommitPathBlobs = BTreeMap<String, BTreeMap<String, BTreeSet<String>>>;

#[derive(Debug, Clone)]
pub(super) struct RefInfo {
    pub(super) kind: String,
    pub(super) oid: String,
    pub(super) peeled_kind: String,
    pub(super) peeled_oid: String,
    pub(super) name: String,
}

fn target_path_set(targets: &Presence<PurgeTarget>) -> BTreeSet<String> {
    targets.items().iter().map(|t| t.path.clone()).collect()
}

fn target_blob_set(targets: &Presence<PurgeTarget>) -> BTreeSet<String> {
    let mut oids = BTreeSet::new();
    for t in targets.items() {
        for oid in &t.blob_oids {
            oids.insert(oid.clone());
        }
    }
    oids
}

pub(super) fn check_not_symlink(path: &Path, label: &str) -> Result<(), UnclearReason> {
    match files::is_link(path) {
        Ok(false) => Ok(()),
        Ok(true) => Err(UnclearReason::new(label, format!("{} 是符号链接，不跟随", path.display()))),
        Err(e) => Err(UnclearReason::new(label, format!("无法检查 {}：{e}", path.display()))),
    }
}

pub(super) fn hash_included_files(
    user_root: &Path,
    scan: &ScanReport,
    in_place: bool,
) -> (BTreeMap<String, BTreeSet<String>>, Vec<UnclearReason>) {
    let mut by_blob: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut reasons = Vec::new();
    if !in_place {
        reasons.push(UnclearReason::new("user_folder", format!("用户文件夹不在原位或经过了链接：{}", user_root.display())));
        return (by_blob, reasons);
    }
    for entry in &scan.files {
        match drift::look(user_root, &entry.rel) {
            Now::Is(Some(blob)) => {
                by_blob.entry(blob).or_default().insert(entry.rel.clone());
            }
            Now::Is(None) => {
                reasons.push(UnclearReason::new(format!("user_folder:{}", entry.rel), "扫描时存在的文件现在已不在"));
            }
            Now::NoFile => {
                reasons.push(UnclearReason::new(format!("user_folder:{}", entry.rel), "路径不是普通文件或经过了链接"));
            }
            Now::Unreadable => {
                reasons.push(UnclearReason::new(format!("user_folder:{}", entry.rel), "文件当前无法读取或仅在云端"));
            }
        }
    }
    (by_blob, reasons)
}

pub(super) fn err_to_reason(where_at: impl Into<String>, err: UnmergedError) -> UnclearReason {
    UnclearReason::new(where_at, err.detail())
}

pub(super) async fn read_all_refs(git_dir: &Path) -> Result<Vec<RefInfo>, UnclearReason> {
    let out =
        unmerged::ask(git_dir, &["for-each-ref", "--format=%(objecttype)%09%(objectname)%09%(*objecttype)%09%(*objectname)%09%(refname)"])
            .await
            .map_err(|e| err_to_reason("git:for-each-ref", e))?;
    let mut refs = Vec::new();
    for line in out.lines().filter(|l| !l.is_empty()) {
        let parts: Vec<&str> = line.split('\t').collect();
        let [kind, oid, peeled_kind, peeled_oid, name] = parts.as_slice() else {
            return Err(UnclearReason::new("git:for-each-ref", format!("输出格式无法解析：{line}")));
        };
        if !is_hex_oid(oid) || !name.starts_with("refs/") {
            return Err(UnclearReason::new("git:for-each-ref", format!("非法的引用记录：{line}")));
        }
        if !peeled_oid.is_empty() && !is_hex_oid(peeled_oid) {
            return Err(UnclearReason::new("git:for-each-ref", format!("非法的解引用对象号：{line}")));
        }
        refs.push(RefInfo {
            kind: (*kind).to_string(),
            oid: (*oid).to_string(),
            peeled_kind: (*peeled_kind).to_string(),
            peeled_oid: (*peeled_oid).to_string(),
            name: (*name).to_string(),
        });
    }
    Ok(refs)
}

pub(super) async fn read_commit_parents(git_dir: &Path) -> Result<BTreeMap<String, Vec<String>>, UnclearReason> {
    let out = unmerged::ask(git_dir, &["rev-list", "--all", "--parents"]).await.map_err(|e| err_to_reason("git:rev-list-parents", e))?;
    let mut parents: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for line in out.lines().filter(|l| !l.is_empty()) {
        let mut iter = line.split_whitespace();
        let Some(cid) = iter.next() else { continue };
        if !is_hex_oid(cid) {
            return Err(UnclearReason::new("git:rev-list-parents", format!("非法提交号：{line}")));
        }
        let mut ps = Vec::new();
        for p in iter {
            if !is_hex_oid(p) {
                return Err(UnclearReason::new("git:rev-list-parents", format!("非法父提交号：{line}")));
            }
            ps.push(p.to_string());
        }
        parents.insert(cid.to_string(), ps);
    }
    Ok(parents)
}

pub(super) async fn read_unreachable_objects(git_dir: &Path) -> Result<Vec<(String, String)>, UnclearReason> {
    let out = unmerged::ask(git_dir, &["fsck", "--unreachable", "--no-reflogs", "--connectivity-only", "--no-progress"])
        .await
        .map_err(|e| err_to_reason("git:fsck", e))?;
    let mut items = Vec::new();
    for line in out.lines().filter(|l| !l.is_empty()) {
        let Some(rest) = line.strip_prefix("unreachable ") else {
            return Err(UnclearReason::new("git:fsck", format!("输出格式无法解析：{line}")));
        };
        let Some((kind, oid)) = rest.split_once(' ') else {
            return Err(UnclearReason::new("git:fsck", format!("输出格式无法解析：{line}")));
        };
        if !is_hex_oid(oid) {
            return Err(UnclearReason::new("git:fsck", format!("非法对象号：{line}")));
        }
        items.push((kind.to_string(), oid.to_string()));
    }
    items.sort();
    items.dedup();
    Ok(items)
}

pub(super) async fn read_all_history_blobs(git_dir: &Path) -> Result<(BTreeSet<String>, CommitPathBlobs), UnclearReason> {
    let out = unmerged::ask(
        git_dir,
        &["log", "--all", "--reflog", "--root", "-m", "--raw", "--no-abbrev", "--no-renames", "--format=COMMIT:%H", "-z"],
    )
    .await
    .map_err(|e| err_to_reason("git:log-all-history", e))?;
    parse_raw_commit_log(&out, "git:log-all-history")
}

pub(super) async fn read_single_commit_blobs(
    git_dir: &Path,
    commit_oid: &str,
) -> Result<BTreeMap<String, BTreeSet<String>>, UnclearReason> {
    let out = unmerged::ask(git_dir, &["diff-tree", "--root", "-m", "-r", "--no-abbrev", "--no-renames", "-z", commit_oid])
        .await
        .map_err(|e| err_to_reason(format!("git:diff-tree:{commit_oid}"), e))?;
    let mut map: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut tokens = out.split('\0');
    while let Some(tok) = tokens.next() {
        let trimmed = tok.trim_start_matches('\n');
        if trimmed.is_empty() || is_hex_oid(trimmed.trim_end_matches('\n')) {
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix(':') {
            let Some(path) = tokens.next() else {
                return Err(UnclearReason::new(format!("git:diff-tree:{commit_oid}"), format!("缺少路径字段：{trimmed}")));
            };
            record_raw_diff_entry(rest, path, &mut map, &format!("git:diff-tree:{commit_oid}"))?;
        }
    }
    Ok(map)
}

pub(super) fn parse_raw_commit_log(raw: &str, where_at: &str) -> Result<(BTreeSet<String>, CommitPathBlobs), UnclearReason> {
    let mut commits: BTreeSet<String> = BTreeSet::new();
    let mut by_commit: CommitPathBlobs = BTreeMap::new();
    let mut current: Option<String> = None;
    let mut tokens = raw.split('\0');
    while let Some(tok) = tokens.next() {
        if tok.is_empty() {
            continue;
        }
        let leading = tok.trim_start_matches('\n');
        if leading.is_empty() {
            continue;
        }
        if let Some(rest) = leading.strip_prefix("COMMIT:") {
            // `git log --format=COMMIT:%H --raw -z` may attach `\n:100644 ...` in the same NUL token.
            let mut lines = rest.splitn(2, '\n');
            let sha = lines.next().unwrap_or_default().trim();
            if !is_hex_oid(sha) {
                return Err(UnclearReason::new(where_at, format!("非法提交号：{tok}")));
            }
            commits.insert(sha.to_string());
            current = Some(sha.to_string());
            if let Some(after) = lines.next() {
                let after_trimmed = after.trim_start_matches('\n');
                if let Some(diff_head) = after_trimmed.strip_prefix(':') {
                    let Some(path) = tokens.next() else {
                        return Err(UnclearReason::new(where_at, format!("缺少路径字段：{after_trimmed}")));
                    };
                    let entry = by_commit.entry(sha.to_string()).or_default();
                    record_raw_diff_entry(diff_head, path, entry, where_at)?;
                }
            }
            continue;
        }
        if let Some(diff_head) = leading.strip_prefix(':') {
            let Some(path) = tokens.next() else {
                return Err(UnclearReason::new(where_at, format!("缺少路径字段：{leading}")));
            };
            let Some(cid) = current.as_ref() else {
                return Err(UnclearReason::new(where_at, format!("差异记录前缺少提交头：{leading}")));
            };
            let entry = by_commit.entry(cid.clone()).or_default();
            record_raw_diff_entry(diff_head, path, entry, where_at)?;
            continue;
        }
        return Err(UnclearReason::new(where_at, format!("无法解析的日志片段：{leading}")));
    }
    Ok((commits, by_commit))
}

fn record_raw_diff_entry(
    diff_head: &str,
    path: &str,
    map: &mut BTreeMap<String, BTreeSet<String>>,
    where_at: &str,
) -> Result<(), UnclearReason> {
    let parts: Vec<&str> = diff_head.split(' ').collect();
    let [old_mode, new_mode, old_oid, new_oid, _status] = parts.as_slice() else {
        return Err(UnclearReason::new(where_at, format!("无法解析的 raw 差异头：:{diff_head}")));
    };
    let slot = map.entry(path.to_string()).or_default();
    if *old_mode != "160000" && is_nonzero_oid(old_oid) {
        slot.insert((*old_oid).to_string());
    }
    if *new_mode != "160000" && is_nonzero_oid(new_oid) {
        slot.insert((*new_oid).to_string());
    }
    Ok(())
}

pub(super) async fn discover_worktrees(git_dir: &Path, mirror_path: &Path, extra: &[PathBuf]) -> (Vec<WorktreeInfo>, Vec<UnclearReason>) {
    let mut found: Vec<WorktreeInfo> = Vec::new();
    let mut reasons: Vec<UnclearReason> = Vec::new();
    let mut seen_checkouts: BTreeSet<PathBuf> = BTreeSet::new();
    let main_norm = registry::normalize(mirror_path);

    let wt_root = git_dir.join("worktrees");
    match files::is_link(&wt_root) {
        Ok(true) => reasons.push(UnclearReason::new("mirror/.git/worktrees", "worktrees 目录是链接，不跟随")),
        Err(e) => reasons.push(UnclearReason::new("mirror/.git/worktrees", format!("无法检查 worktrees 目录：{e}"))),
        Ok(false) => match fs::read_dir(&wt_root) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => reasons.push(UnclearReason::new("mirror/.git/worktrees", format!("无法读取 worktrees 目录：{e}"))),
            Ok(rd) => {
                let mut entries = Vec::new();
                for entry in rd {
                    match entry {
                        Ok(e) => entries.push(e),
                        Err(e) => reasons.push(UnclearReason::new("mirror/.git/worktrees", format!("枚举工作树失败：{e}"))),
                    }
                }
                entries.sort_by_key(|e| e.file_name());
                for entry in entries {
                    let id = entry.file_name().to_string_lossy().into_owned();
                    let dir = entry.path();
                    match files::is_link(&dir) {
                        Ok(true) => {
                            reasons.push(UnclearReason::new(format!("worktree:{id}"), "工作树元数据目录是链接，不跟随"));
                            continue;
                        }
                        Err(e) => {
                            reasons.push(UnclearReason::new(format!("worktree:{id}"), format!("无法检查工作树元数据：{e}")));
                            continue;
                        }
                        Ok(false) => {}
                    }
                    let checkout = match fs::read_to_string(dir.join("gitdir")) {
                        Ok(text) => {
                            let gitfile = dir.join(text.trim());
                            gitfile.parent().map(Path::to_path_buf)
                        }
                        Err(e) => {
                            reasons.push(UnclearReason::new(format!("worktree:{id}"), format!("无法读取 gitdir：{e}")));
                            None
                        }
                    };
                    if let Some(co) = &checkout {
                        seen_checkouts.insert(registry::normalize(co));
                    }
                    found.push(WorktreeInfo { id, git_dir: Some(dir), checkout_dir: checkout });
                }
            }
        },
    }

    for extra_path in extra {
        match files::is_link(extra_path) {
            Ok(true) => {
                reasons.push(UnclearReason::new(format!("worktree:{}", extra_path.display()), "附加工作树路径是符号链接，不跟随"));
                continue;
            }
            Err(e) => {
                reasons.push(UnclearReason::new(format!("worktree:{}", extra_path.display()), format!("无法检查附加工作树路径：{e}")));
                continue;
            }
            Ok(false) => {}
        }
        let norm = registry::normalize(extra_path);
        if norm == main_norm || seen_checkouts.contains(&norm) {
            continue;
        }
        seen_checkouts.insert(norm);
        found.push(WorktreeInfo {
            id: extra_path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "extra".into()),
            git_dir: None,
            checkout_dir: Some(extra_path.clone()),
        });
    }

    (found, reasons)
}

pub(super) async fn collect_staged_entries(git_dir: &Path, worktrees: &[WorktreeInfo]) -> (Vec<DanglingOrStagedEntry>, Vec<UnclearReason>) {
    let mut entries = Vec::new();
    let mut reasons = Vec::new();
    collect_staged_one(git_dir, "main", &mut entries, &mut reasons).await;
    for wt in worktrees {
        if let Some(wt_git_dir) = &wt.git_dir {
            collect_staged_one(wt_git_dir, &format!("worktree:{}", wt.id), &mut entries, &mut reasons).await;
        }
    }
    entries.sort();
    entries.dedup();
    (entries, reasons)
}

async fn collect_staged_one(git_dir: &Path, where_at: &str, entries: &mut Vec<DanglingOrStagedEntry>, reasons: &mut Vec<UnclearReason>) {
    let index_path = git_dir.join("index");
    let has_index = match fs::symlink_metadata(&index_path) {
        Ok(_) => true,
        Err(e) if journal::is_absent(&e) => false,
        Err(e) => {
            reasons.push(UnclearReason::new(format!("staged:{where_at}"), format!("无法读取索引：{e}")));
            return;
        }
    };
    if !has_index {
        return;
    }
    let head_check = unmerged::ask_fed(git_dir, &["cat-file", "--batch-check=%(objecttype)"], b"HEAD^{commit}\n").await;
    let head_exists = match head_check {
        Ok(out) => {
            let line = out.lines().next().unwrap_or_default().trim();
            if line == "commit" {
                true
            } else if line.ends_with(" missing") {
                false
            } else {
                reasons.push(UnclearReason::new(format!("staged:{where_at}"), format!("无法解析 HEAD 检查输出：{line}")));
                return;
            }
        }
        Err(e) => {
            reasons.push(err_to_reason(format!("staged:{where_at}"), e));
            return;
        }
    };

    if head_exists {
        let listed = match unmerged::ask(git_dir, &["diff-index", "--cached", "--raw", "--no-abbrev", "--no-renames", "-z", "HEAD"]).await {
            Ok(s) => s,
            Err(e) => {
                reasons.push(err_to_reason(format!("staged:{where_at}"), e));
                return;
            }
        };
        let mut parts = listed.split('\0').filter(|p| !p.is_empty());
        while let Some(head) = parts.next() {
            let Some(path) = parts.next() else {
                reasons.push(UnclearReason::new(format!("staged:{where_at}"), format!("diff-index 缺少路径：{head}")));
                return;
            };
            let fields: Vec<&str> = head.trim_start_matches(':').split(' ').collect();
            let [_, _, _, to_oid, status] = fields.as_slice() else {
                reasons.push(UnclearReason::new(format!("staged:{where_at}"), format!("diff-index 格式无法解析：{head}")));
                return;
            };
            if *status != "D" && is_nonzero_oid(to_oid) {
                entries.push(DanglingOrStagedEntry::StagedEntry {
                    where_at: where_at.to_string(),
                    path: path.to_string(),
                    blob_oid: (*to_oid).to_string(),
                });
            }
        }
    }

    // Invariant 6: always read `ls-files --stage -z` so conflict stages 1-3 are captured even when
    // HEAD exists (and stage 0 is captured when HEAD does not exist).
    let listed = match unmerged::ask(git_dir, &["ls-files", "--stage", "-z"]).await {
        Ok(s) => s,
        Err(e) => {
            reasons.push(err_to_reason(format!("staged:{where_at}"), e));
            return;
        }
    };
    for rec in listed.split('\0').filter(|p| !p.is_empty()) {
        let Some((meta, path)) = rec.split_once('\t') else {
            reasons.push(UnclearReason::new(format!("staged:{where_at}"), format!("ls-files 格式无法解析：{rec}")));
            return;
        };
        let fields: Vec<&str> = meta.split(' ').collect();
        let [mode, oid, stage] = fields.as_slice() else {
            reasons.push(UnclearReason::new(format!("staged:{where_at}"), format!("ls-files 元数据无法解析：{meta}")));
            return;
        };
        if !matches!(*stage, "0" | "1" | "2" | "3") {
            reasons.push(UnclearReason::new(format!("staged:{where_at}"), format!("ls-files 冲突阶段非法：{meta}")));
            return;
        }
        let include_stage = !head_exists || *stage != "0";
        if include_stage && *mode != "160000" && is_nonzero_oid(oid) {
            entries.push(DanglingOrStagedEntry::StagedEntry {
                where_at: where_at.to_string(),
                path: path.to_string(),
                blob_oid: (*oid).to_string(),
            });
        }
    }
}

pub(super) fn scan_lost_found(
    git_dir: &Path,
    included_blobs: &BTreeMap<String, BTreeSet<String>>,
) -> (Presence<LostFoundEntry>, Vec<String>) {
    let dir = git_dir.join("lost-found");
    let mut items = Vec::new();
    let mut reasons = Vec::new();
    let mut extra_oids = BTreeSet::new();

    match files::is_link(&dir) {
        Ok(true) => {
            reasons.push(UnclearReason::new("lost_found", "lost-found 是链接，不跟随"));
            return (Presence::from_parts(items, reasons), Vec::new());
        }
        Err(e) => {
            reasons.push(UnclearReason::new("lost_found", format!("无法检查 lost-found：{e}")));
            return (Presence::from_parts(items, reasons), Vec::new());
        }
        Ok(false) => {}
    }

    match fs::symlink_metadata(&dir) {
        Err(e) if journal::is_absent(&e) => return (Presence::Absent, Vec::new()),
        Err(e) => {
            reasons.push(UnclearReason::new("lost_found", format!("无法访问 lost-found：{e}")));
            return (Presence::from_parts(items, reasons), Vec::new());
        }
        Ok(m) if !m.is_dir() => {
            reasons.push(UnclearReason::new("lost_found", "lost-found 不是目录"));
            return (Presence::from_parts(items, reasons), Vec::new());
        }
        Ok(_) => {}
    }

    let mut stack = vec![(dir, String::new())];
    while let Some((cur, prefix)) = stack.pop() {
        let rd = match fs::read_dir(&cur) {
            Ok(rd) => rd,
            Err(e) => {
                reasons.push(UnclearReason::new(format!("lost_found:{prefix}"), format!("无法读取目录：{e}")));
                continue;
            }
        };
        for entry in rd {
            let entry = match entry {
                Ok(e) => e,
                Err(e) => {
                    reasons.push(UnclearReason::new(format!("lost_found:{prefix}"), format!("枚举目录项失败：{e}")));
                    continue;
                }
            };
            let name = entry.file_name().to_string_lossy().into_owned();
            let rel = if prefix.is_empty() { name.clone() } else { format!("{prefix}/{name}") };
            let path = entry.path();
            match fs::symlink_metadata(&path) {
                Ok(meta) if meta.file_type().is_symlink() => {
                    reasons.push(UnclearReason::new(format!("lost_found:{rel}"), "遇到符号链接，不跟随"));
                }
                Ok(meta) if meta.is_dir() => stack.push((path, rel)),
                Ok(meta) => {
                    let oid = is_hex_oid(&name).then(|| name.clone());
                    if let Some(id) = &oid
                        && !included_blobs.contains_key(id)
                    {
                        extra_oids.insert(id.clone());
                    }
                    items.push(LostFoundEntry { rel_path: rel, oid, bytes: meta.len() });
                }
                Err(e) => reasons.push(UnclearReason::new(format!("lost_found:{rel}"), format!("无法读取元数据：{e}"))),
            }
        }
    }
    items.sort();
    (Presence::from_parts(items, reasons), extra_oids.into_iter().collect())
}

fn collect_reachable_commits(tip_oid: &str, parents_map: &BTreeMap<String, Vec<String>>) -> Vec<String> {
    let mut visited = BTreeSet::new();
    let mut stack = vec![tip_oid.to_string()];
    while let Some(cid) = stack.pop() {
        if !visited.insert(cid.clone()) {
            continue;
        }
        if let Some(ps) = parents_map.get(&cid) {
            for p in ps {
                if !visited.contains(p) {
                    stack.push(p.clone());
                }
            }
        }
    }
    visited.into_iter().collect()
}

pub(super) async fn inspect_main_history(
    git_dir: &Path,
    refs_res: &Result<Vec<RefInfo>, UnclearReason>,
    targets: &Presence<PurgeTarget>,
    commit_parents_res: &Result<BTreeMap<String, Vec<String>>, UnclearReason>,
    all_history_commits: &BTreeSet<String>,
    commit_paths: &CommitPathBlobs,
) -> Presence<MainHistoryEntry> {
    let mut reasons: Vec<UnclearReason> = targets.reasons().to_vec();
    let refs = match refs_res {
        Ok(r) => r,
        Err(reason) => {
            reasons.push(reason.clone());
            return Presence::from_parts(Vec::new(), reasons);
        }
    };
    let Some(main_ref) = refs.iter().find(|r| r.name == MAIN_REF) else {
        return Presence::from_parts(Vec::new(), reasons);
    };
    let target_paths = target_path_set(targets);
    if target_paths.is_empty() {
        return Presence::from_parts(Vec::new(), reasons);
    }
    let parents_map = match commit_parents_res {
        Ok(m) => m,
        Err(reason) => {
            reasons.push(reason.clone());
            return Presence::from_parts(Vec::new(), reasons);
        }
    };

    let reachable = collect_reachable_commits(&main_ref.oid, parents_map);
    let mut items = Vec::new();
    for cid in reachable {
        let fetched;
        let path_blobs = if let Some(m) = commit_paths.get(&cid) {
            Some(m)
        } else if all_history_commits.contains(&cid) {
            None
        } else {
            match read_single_commit_blobs(git_dir, &cid).await {
                Ok(m) => {
                    fetched = m;
                    Some(&fetched)
                }
                Err(reason) => {
                    reasons.push(reason);
                    None
                }
            }
        };
        if let Some(pb) = path_blobs {
            for (path, oids) in pb {
                if !target_paths.contains(path) {
                    continue;
                }
                if oids.is_empty() {
                    items.push(MainHistoryEntry { commit_oid: cid.clone(), path: path.clone(), blob_oid: None });
                } else {
                    for oid in oids {
                        items.push(MainHistoryEntry { commit_oid: cid.clone(), path: path.clone(), blob_oid: Some(oid.clone()) });
                    }
                }
            }
        }
    }
    items.sort();
    items.dedup();
    Presence::from_parts(items, reasons)
}

/// Evaluates `can_write_back` strictly per Invariant 7: true ONLY when this ref is a `refs/heads/*`
/// commit branch, it is the sole non-main branch pointing at `tip_oid`, and an `UndecidedRun`
/// explicitly names BOTH this branch AND `tip_oid`.
fn evaluate_can_write_back(r: &RefInfo, short_name: &str, branches_at_tip: usize, undecided_runs: &[UndecidedRun]) -> (bool, String) {
    if !r.name.starts_with("refs/heads/") || r.kind != "commit" {
        return (false, format!("{} ({}) — 非分支引用，不能写回", r.name, r.oid));
    }
    if branches_at_tip > 1 {
        return (false, format!("{} ({}) — 同一提交上存在多条分支，无法唯一确认可写回", r.name, r.oid));
    }
    let mut saw_branch_name_mismatch_sha = false;
    let mut saw_branch_name_missing_sha = false;
    let mut saw_sha_only_without_branch = false;
    for run in undecided_runs {
        match (&run.branch, &run.candidate_sha) {
            (Some(b), Some(sha)) if (b == &r.name || b == short_name) && sha == &r.oid => {
                return (true, format!("{} ({}) — 匹配待决定轮次 {}", r.name, r.oid, run.run_id));
            }
            (Some(b), Some(_)) if b == &r.name || b == short_name => {
                saw_branch_name_mismatch_sha = true;
            }
            (Some(b), None) if b == &r.name || b == short_name => {
                saw_branch_name_missing_sha = true;
            }
            (None, Some(sha)) if sha == &r.oid => {
                saw_sha_only_without_branch = true;
            }
            _ => {}
        }
    }
    let reason = if saw_branch_name_mismatch_sha {
        "分支当前提交与轮次记录的候选提交不一致，不能写回"
    } else if saw_branch_name_missing_sha {
        "轮次未记录候选提交号，不能写回"
    } else if saw_sha_only_without_branch {
        "轮次未记录候选分支名，仅匹配提交号，不能写回"
    } else {
        "非待决定轮次的候选分支，不能写回"
    };
    (false, format!("{} ({}) — {reason}", r.name, r.oid))
}

pub(super) async fn inspect_branches(
    git_dir: &Path,
    refs_res: &Result<Vec<RefInfo>, UnclearReason>,
    targets: &Presence<PurgeTarget>,
    commit_parents_res: &Result<BTreeMap<String, Vec<String>>, UnclearReason>,
    all_history_commits: &BTreeSet<String>,
    commit_paths: &CommitPathBlobs,
    undecided_runs: &[UndecidedRun],
) -> (Presence<BranchHidingEntry>, (Vec<UnmergedItem>, Vec<UnclearReason>)) {
    let mut reasons: Vec<UnclearReason> = targets.reasons().to_vec();
    let refs = match refs_res {
        Ok(r) => r,
        Err(reason) => {
            reasons.push(reason.clone());
            return (Presence::from_parts(Vec::new(), reasons.clone()), (Vec::new(), reasons));
        }
    };
    let target_paths = target_path_set(targets);

    // Count how many non-main `refs/heads/*` branches point to each commit OID.
    let mut branch_tip_counts: BTreeMap<&str, usize> = BTreeMap::new();
    for r in refs {
        if r.name != MAIN_REF && r.name.starts_with("refs/heads/") && r.kind == "commit" {
            *branch_tip_counts.entry(r.oid.as_str()).or_insert(0) += 1;
        }
    }

    let mut hiding_items = Vec::new();
    let mut unmerged_items = Vec::new();

    for r in refs {
        if r.name == MAIN_REF || r.name == STASH_REF {
            continue;
        }
        let short_name = r.name.strip_prefix("refs/heads/").unwrap_or(&r.name);
        let at_tip = branch_tip_counts.get(r.oid.as_str()).copied().unwrap_or(0);
        let (can_write_back, detail) = evaluate_can_write_back(r, short_name, at_tip, undecided_runs);
        unmerged_items.push(UnmergedItem {
            kind: UnmergedItemKind::CandidateBranch,
            label: short_name.to_string(),
            detail,
            can_write_back,
        });

        let mut matched = BTreeSet::new();
        let commit_tip = if r.kind == "commit" {
            Some(r.oid.as_str())
        } else if r.kind == "tag" && r.peeled_kind == "commit" && !r.peeled_oid.is_empty() {
            Some(r.peeled_oid.as_str())
        } else {
            None
        };
        if let Some(tip) = commit_tip {
            match commit_parents_res {
                Ok(parents_map) => {
                    for cid in collect_reachable_commits(tip, parents_map) {
                        if let Some(pb) = commit_paths.get(&cid) {
                            for p in pb.keys() {
                                if target_paths.contains(p) {
                                    matched.insert(p.clone());
                                }
                            }
                        } else if !all_history_commits.contains(&cid) {
                            match read_single_commit_blobs(git_dir, &cid).await {
                                Ok(pb) => {
                                    for p in pb.keys() {
                                        if target_paths.contains(p) {
                                            matched.insert(p.clone());
                                        }
                                    }
                                }
                                Err(reason) => reasons.push(reason),
                            }
                        }
                    }
                }
                Err(reason) => reasons.push(reason.clone()),
            }
        }
        hiding_items.push(BranchHidingEntry {
            ref_name: r.name.clone(),
            tip_oid: r.oid.clone(),
            matched_paths: matched.into_iter().collect(),
        });
    }
    hiding_items.sort();
    unmerged_items.sort();
    (Presence::from_parts(hiding_items, reasons.clone()), (unmerged_items, reasons))
}

pub(super) async fn inspect_stash(
    git_dir: &Path,
    refs_res: &Result<Vec<RefInfo>, UnclearReason>,
    targets: &Presence<PurgeTarget>,
    commit_paths: &CommitPathBlobs,
) -> (Presence<StashHidingEntry>, (Vec<UnmergedItem>, Vec<UnclearReason>)) {
    let mut reasons: Vec<UnclearReason> = targets.reasons().to_vec();
    let refs = match refs_res {
        Ok(r) => r,
        Err(reason) => {
            reasons.push(reason.clone());
            return (Presence::from_parts(Vec::new(), reasons.clone()), (Vec::new(), reasons));
        }
    };
    let target_paths = target_path_set(targets);
    let mut items = Vec::new();
    let mut unmerged_items = Vec::new();
    let mut seen_oids: BTreeSet<String> = BTreeSet::new();

    match unmerged::ask(git_dir, &["stash", "list", "--format=%H%x1f%gd%x1f%gs"]).await {
        Ok(out) => {
            for line in out.lines().filter(|l| !l.is_empty()) {
                let parts: Vec<&str> = line.splitn(3, '\x1f').collect();
                let [oid, selector, msg] = parts.as_slice() else {
                    reasons.push(UnclearReason::new("hiding:stash", format!("stash list 输出无法解析：{line}")));
                    continue;
                };
                if !is_hex_oid(oid) {
                    reasons.push(UnclearReason::new("hiding:stash", format!("stash 提交号非法：{line}")));
                    continue;
                }
                seen_oids.insert((*oid).to_string());
                let matched = stash_matched_paths(git_dir, oid, &target_paths, commit_paths, &mut reasons).await;
                items.push(StashHidingEntry {
                    commit_oid: (*oid).to_string(),
                    selector: (*selector).to_string(),
                    message: (*msg).to_string(),
                    matched_paths: matched,
                });
                unmerged_items.push(UnmergedItem {
                    kind: UnmergedItemKind::Stash,
                    label: (*selector).to_string(),
                    detail: format!("{oid} {msg}"),
                    can_write_back: false,
                });
            }
        }
        Err(e) => reasons.push(err_to_reason("hiding:stash", e)),
    }

    if let Some(stash_ref) = refs.iter().find(|r| r.name == STASH_REF)
        && !seen_oids.contains(&stash_ref.oid)
    {
        let matched = stash_matched_paths(git_dir, &stash_ref.oid, &target_paths, commit_paths, &mut reasons).await;
        items.push(StashHidingEntry {
            commit_oid: stash_ref.oid.clone(),
            selector: STASH_REF.to_string(),
            message: "(refs/stash without reflog)".to_string(),
            matched_paths: matched,
        });
        unmerged_items.push(UnmergedItem {
            kind: UnmergedItemKind::Stash,
            label: STASH_REF.to_string(),
            detail: stash_ref.oid.clone(),
            can_write_back: false,
        });
    }

    items.sort();
    unmerged_items.sort();
    (Presence::from_parts(items, reasons.clone()), (unmerged_items, reasons))
}

async fn stash_matched_paths(
    git_dir: &Path,
    stash_oid: &str,
    target_paths: &BTreeSet<String>,
    commit_paths: &CommitPathBlobs,
    reasons: &mut Vec<UnclearReason>,
) -> Vec<String> {
    let mut matched = BTreeSet::new();
    if let Some(paths) = commit_paths.get(stash_oid) {
        for p in paths.keys() {
            if target_paths.contains(p) {
                matched.insert(p.clone());
            }
        }
    }
    match unmerged::ask(git_dir, &["ls-tree", "-r", "-z", "--name-only", stash_oid]).await {
        Ok(out) => {
            for p in out.split('\0').filter(|p| !p.is_empty()) {
                if target_paths.contains(p) {
                    matched.insert(p.to_string());
                }
            }
        }
        Err(e) => reasons.push(err_to_reason(format!("hiding:stash:ls-tree:{stash_oid}"), e)),
    }
    match unmerged::ask(git_dir, &["rev-list", "--parents", "-n", "1", stash_oid]).await {
        Ok(out) => {
            let parents: Vec<&str> = out.split_whitespace().skip(1).collect();
            if let Some(untracked_parent) = parents.get(2) {
                match unmerged::ask(git_dir, &["ls-tree", "-r", "-z", "--name-only", untracked_parent]).await {
                    Ok(tree_out) => {
                        for p in tree_out.split('\0').filter(|p| !p.is_empty()) {
                            if target_paths.contains(p) {
                                matched.insert(p.to_string());
                            }
                        }
                    }
                    Err(e) => reasons.push(err_to_reason(format!("hiding:stash:untracked:{untracked_parent}"), e)),
                }
            }
        }
        Err(e) => reasons.push(err_to_reason(format!("hiding:stash:parents:{stash_oid}"), e)),
    }
    matched.into_iter().collect()
}

pub(super) async fn inspect_reflogs(
    git_dir: &Path,
    worktrees: &[WorktreeInfo],
    targets: &Presence<PurgeTarget>,
    commit_paths: &CommitPathBlobs,
    mirror_link_err: &Option<UnclearReason>,
    wt_discover_reasons: &[UnclearReason],
) -> Presence<ReflogHidingEntry> {
    let mut reasons: Vec<UnclearReason> = targets.reasons().to_vec();
    if let Some(err) = mirror_link_err {
        reasons.push(err.clone());
        return Presence::from_parts(Vec::new(), reasons);
    }
    let target_paths = target_path_set(targets);
    let mut items = Vec::new();
    reasons.extend(wt_discover_reasons.iter().cloned());

    collect_reflog_from(git_dir, "main", "--all", &target_paths, commit_paths, &mut items, &mut reasons).await;
    collect_reflog_from(git_dir, "main:HEAD", "HEAD", &target_paths, commit_paths, &mut items, &mut reasons).await;

    for wt in worktrees {
        if let Some(wt_git_dir) = &wt.git_dir {
            let label = format!("worktree:{}:HEAD", wt.id);
            collect_reflog_from(wt_git_dir, &label, "HEAD", &target_paths, commit_paths, &mut items, &mut reasons).await;
        }
    }

    items.sort();
    items.dedup();
    Presence::from_parts(items, reasons)
}

async fn collect_reflog_from(
    git_dir: &Path,
    source: &str,
    scope: &str,
    target_paths: &BTreeSet<String>,
    commit_paths: &CommitPathBlobs,
    items: &mut Vec<ReflogHidingEntry>,
    reasons: &mut Vec<UnclearReason>,
) {
    let logs_dir = git_dir.join("logs");
    match files::is_link(&logs_dir) {
        Ok(true) => {
            reasons.push(UnclearReason::new(format!("reflog:{source}"), "logs 目录是链接，不跟随"));
            return;
        }
        Err(e) => {
            reasons.push(UnclearReason::new(format!("reflog:{source}"), format!("无法检查 logs 目录：{e}")));
            return;
        }
        Ok(false) => {}
    }
    if matches!(fs::symlink_metadata(&logs_dir), Err(e) if journal::is_absent(&e)) {
        return;
    }
    let out = match unmerged::ask(git_dir, &["log", "-g", scope, "--format=%H%x1f%gD"]).await {
        Ok(s) => s,
        Err(e) => {
            reasons.push(err_to_reason(format!("reflog:{source}"), e));
            return;
        }
    };
    for line in out.lines().filter(|l| !l.is_empty()) {
        let Some((oid, selector)) = line.split_once('\x1f') else {
            reasons.push(UnclearReason::new(format!("reflog:{source}"), format!("reflog 输出无法解析：{line}")));
            continue;
        };
        if !is_hex_oid(oid) {
            reasons.push(UnclearReason::new(format!("reflog:{source}"), format!("reflog 提交号非法：{line}")));
            continue;
        }
        let mut matched = BTreeSet::new();
        if let Some(paths) = commit_paths.get(oid) {
            for p in paths.keys() {
                if target_paths.contains(p) {
                    matched.insert(p.clone());
                }
            }
        }
        if matched.is_empty() && !target_paths.is_empty() {
            match unmerged::ask(git_dir, &["ls-tree", "-r", "-z", "--name-only", oid]).await {
                Ok(tree_out) => {
                    for p in tree_out.split('\0').filter(|p| !p.is_empty()) {
                        if target_paths.contains(p) {
                            matched.insert(p.to_string());
                        }
                    }
                }
                Err(e) => reasons.push(err_to_reason(format!("reflog:{source}:ls-tree:{oid}"), e)),
            }
        }
        if !matched.is_empty() {
            items.push(ReflogHidingEntry {
                source: source.to_string(),
                commit_oid: oid.to_string(),
                selector: selector.to_string(),
                matched_paths: matched.into_iter().collect(),
            });
        }
    }
}

pub(super) fn build_dangling_and_staged(
    fsck_res: &Result<Vec<(String, String)>, UnclearReason>,
    staged_entries: Vec<DanglingOrStagedEntry>,
    mut reasons: Vec<UnclearReason>,
    targets: &Presence<PurgeTarget>,
    commit_paths: &CommitPathBlobs,
) -> (Presence<DanglingOrStagedEntry>, (Vec<UnmergedItem>, Vec<UnclearReason>)) {
    reasons.extend(targets.reasons().iter().cloned());
    let target_paths = target_path_set(targets);
    let mut items = staged_entries;
    let mut unmerged_items = Vec::new();
    let mut unmerged_reasons = Vec::new();

    match fsck_res {
        Ok(unreach) => {
            for (kind, oid) in unreach {
                if kind == "tree" {
                    continue;
                }
                let matched: Vec<String> = if kind == "commit" {
                    unmerged_items.push(UnmergedItem {
                        kind: UnmergedItemKind::DanglingCommit,
                        label: oid.clone(),
                        detail: "悬空提交（没有分支指向）".to_string(),
                        can_write_back: false,
                    });
                    commit_paths.get(oid).map(|m| m.keys().filter(|p| target_paths.contains(*p)).cloned().collect()).unwrap_or_default()
                } else {
                    Vec::new()
                };
                items.push(DanglingOrStagedEntry::DanglingObject { object_type: kind.clone(), oid: oid.clone(), matched_paths: matched });
            }
        }
        Err(reason) => {
            reasons.push(reason.clone());
            unmerged_reasons.push(reason.clone());
        }
    }

    items.sort();
    items.dedup();
    unmerged_items.sort();
    (Presence::from_parts(items, reasons), (unmerged_items, unmerged_reasons))
}

pub(super) async fn inspect_pack_files(
    git_dir: &Path,
    targets: &Presence<PurgeTarget>,
    extra_purge_oids: &[String],
    commit_paths: &CommitPathBlobs,
    mirror_link_err: &Option<UnclearReason>,
) -> Presence<PackFileEntry> {
    let mut reasons: Vec<UnclearReason> = targets.reasons().to_vec();
    if let Some(err) = mirror_link_err {
        reasons.push(err.clone());
        return Presence::from_parts(Vec::new(), reasons);
    }
    let target_paths = target_path_set(targets);
    let mut all_target_oids = target_blob_set(targets);
    all_target_oids.extend(extra_purge_oids.iter().cloned());
    for (cid, path_blobs) in commit_paths {
        if path_blobs.keys().any(|p| target_paths.contains(p)) {
            all_target_oids.insert(cid.clone());
        }
    }

    let pack_dir = git_dir.join("objects").join("pack");
    match files::is_link(&pack_dir) {
        Ok(true) => {
            reasons.push(UnclearReason::new("pack_files", "objects/pack 是链接，不跟随"));
            return Presence::from_parts(Vec::new(), reasons);
        }
        Err(e) => {
            reasons.push(UnclearReason::new("pack_files", format!("无法检查 objects/pack：{e}")));
            return Presence::from_parts(Vec::new(), reasons);
        }
        Ok(false) => {}
    }
    let rd = match fs::read_dir(&pack_dir) {
        Err(e) if journal::is_absent(&e) => return Presence::from_parts(Vec::new(), reasons),
        Err(e) => {
            reasons.push(UnclearReason::new("pack_files", format!("无法读取 objects/pack：{e}")));
            return Presence::from_parts(Vec::new(), reasons);
        }
        Ok(rd) => rd,
    };

    let mut packs: Vec<(String, PathBuf, u64)> = Vec::new();
    for entry in rd {
        let entry = match entry {
            Ok(e) => e,
            Err(e) => {
                reasons.push(UnclearReason::new("pack_files", format!("枚举 pack 目录失败：{e}")));
                continue;
            }
        };
        let name = entry.file_name().to_string_lossy().into_owned();
        if !name.ends_with(".pack") {
            continue;
        }
        let path = entry.path();
        match fs::symlink_metadata(&path) {
            Ok(m) if m.file_type().is_symlink() => {
                reasons.push(UnclearReason::new(format!("pack_files:{name}"), "pack 文件是链接，不跟随"));
            }
            Ok(m) => packs.push((name, path, m.len())),
            Err(e) => reasons.push(UnclearReason::new(format!("pack_files:{name}"), format!("无法读取 pack 元数据：{e}"))),
        }
    }
    packs.sort_by(|a, b| a.0.cmp(&b.0));

    let mut items = Vec::new();
    for (name, path, bytes) in packs {
        let keep_path = path.with_extension("keep");
        let has_keep = match fs::symlink_metadata(&keep_path) {
            Ok(_) => true,
            Err(e) if journal::is_absent(&e) => false,
            Err(e) => {
                reasons.push(UnclearReason::new(format!("pack_files:{name}"), format!("无法检查 .keep 文件：{e}")));
                false
            }
        };
        let pack_arg = path.to_string_lossy().into_owned();
        let mut matched_oids = Vec::new();
        match unmerged::ask(git_dir, &["verify-pack", "-v", &pack_arg]).await {
            Ok(out) => {
                for line in out.lines() {
                    let Some(oid) = line.split_whitespace().next() else { continue };
                    if is_hex_oid(oid) && all_target_oids.contains(oid) {
                        matched_oids.push(oid.to_string());
                    }
                }
            }
            Err(e) => reasons.push(err_to_reason(format!("pack_files:{name}"), e)),
        }
        matched_oids.sort();
        matched_oids.dedup();
        if has_keep || !matched_oids.is_empty() {
            items.push(PackFileEntry { pack_name: name, has_keep, bytes, matched_oids });
        }
    }
    items.sort();
    Presence::from_parts(items, reasons)
}

pub(super) async fn build_unmerged_work(
    mirror_path: &Path,
    worktrees: &[WorktreeInfo],
    mirror_link_err: &Option<UnclearReason>,
    wt_discover_reasons: &[UnclearReason],
    (branch_items, branch_reasons): (Vec<UnmergedItem>, Vec<UnclearReason>),
    (stash_items, stash_reasons): (Vec<UnmergedItem>, Vec<UnclearReason>),
    (dangling_items, dangling_reasons): (Vec<UnmergedItem>, Vec<UnclearReason>),
) -> UnmergedWork {
    let mirror_findings = if let Some(err) = mirror_link_err {
        Presence::Unclear { partial: Vec::new(), reasons: vec![err.clone()] }
    } else {
        let looked = unmerged::look(mirror_path, &Watch::alone()).await;
        let mut items = Vec::new();
        let mut reasons = Vec::new();
        for f in looked.found {
            if f.kind == "unknown" {
                reasons.push(UnclearReason::new("unmerged:look", f.detail.clone().unwrap_or_else(|| f.text.clone())));
            } else {
                items.push(MirrorFinding { kind: f.kind, text: f.text, detail: f.detail });
            }
        }
        for (what, cmd, why) in looked.silent {
            reasons.push(UnclearReason::new(format!("unmerged:look:{what}"), format!("git {cmd}: {}", why.in_full())));
        }
        items.sort();
        Presence::from_parts(items, reasons)
    };

    let mut wt_items = Vec::new();
    let mut wt_reasons: Vec<UnclearReason> = wt_discover_reasons.to_vec();
    let mut wt_file_items = Vec::new();

    for wt in worktrees {
        let Some(co) = &wt.checkout_dir else { continue };
        match files::is_link(co) {
            Ok(true) => {
                wt_reasons.push(UnclearReason::new(format!("worktree_unmerged:{}", wt.id), "工作树目录是链接，不跟随"));
                continue;
            }
            Err(e) => {
                wt_reasons.push(UnclearReason::new(format!("worktree_unmerged:{}", wt.id), format!("无法检查工作树目录：{e}")));
                continue;
            }
            Ok(false) => {}
        }
        if matches!(fs::symlink_metadata(co), Err(e) if journal::is_absent(&e)) {
            continue;
        }
        let status_out = match unmerged::ask_work_tree(co, &["status", "--porcelain=v1", "--ignored=matching", "-uall", "-z"], b"").await {
            Ok(s) => s,
            Err(e) => {
                wt_reasons.push(err_to_reason(format!("worktree_unmerged:{}", wt.id), e));
                continue;
            }
        };
        let mut uncommitted = Vec::new();
        let mut untracked = Vec::new();
        let mut ignored = Vec::new();
        let mut tokens = status_out.split('\0');
        while let Some(rec) = tokens.next() {
            if rec.is_empty() {
                continue;
            }
            if rec.len() < 4 || rec.as_bytes()[2] != b' ' {
                wt_reasons.push(UnclearReason::new(format!("worktree_unmerged:{}", wt.id), format!("git status 输出无法解析：{rec}")));
                break;
            }
            let code = &rec[..2];
            let path = rec[3..].to_string();
            if matches!(code.as_bytes()[0], b'R' | b'C') {
                let _ = tokens.next();
            }
            match code {
                "!!" => ignored.push(path),
                "??" => untracked.push(path),
                _ => uncommitted.push(path),
            }
        }
        uncommitted.sort();
        untracked.sort();
        ignored.sort();
        if !uncommitted.is_empty() || !untracked.is_empty() || !ignored.is_empty() {
            let co_str = co.to_string_lossy().into_owned();
            for p in &uncommitted {
                wt_file_items.push(UnmergedItem {
                    kind: UnmergedItemKind::WorktreeFile,
                    label: p.clone(),
                    detail: format!("未提交（{co_str}）"),
                    can_write_back: false,
                });
            }
            for p in &untracked {
                wt_file_items.push(UnmergedItem {
                    kind: UnmergedItemKind::WorktreeFile,
                    label: p.clone(),
                    detail: format!("未跟踪（{co_str}）"),
                    can_write_back: false,
                });
            }
            for p in &ignored {
                wt_file_items.push(UnmergedItem {
                    kind: UnmergedItemKind::WorktreeFile,
                    label: p.clone(),
                    detail: format!("被忽略（{co_str}）"),
                    can_write_back: false,
                });
            }
            wt_items.push(WorktreeUnmerged { worktree_path: co_str, uncommitted, untracked, ignored, can_write_back: false });
        }
    }
    wt_items.sort();
    let worktrees_presence = Presence::from_parts(wt_items, wt_reasons.clone());

    let mut all_items = Vec::new();
    all_items.extend(branch_items);
    all_items.extend(stash_items);
    all_items.extend(dangling_items);
    all_items.extend(wt_file_items);
    all_items.sort();
    all_items.dedup();

    let mut all_reasons = Vec::new();
    all_reasons.extend(branch_reasons);
    all_reasons.extend(stash_reasons);
    all_reasons.extend(dangling_reasons);
    all_reasons.extend(wt_reasons);
    all_reasons.sort();
    all_reasons.dedup();

    UnmergedWork { mirror_findings, worktrees: worktrees_presence, items: Presence::from_parts(all_items, all_reasons) }
}

fn is_nonzero_oid(text: &str) -> bool {
    is_hex_oid(text) && !text.bytes().all(|b| b == b'0')
}
