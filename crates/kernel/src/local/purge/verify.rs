//! Read-only verification of a newly rebuilt mirror before swap (`verify_before_swap`) and of a
//! member worktree after swap (`verify_after_swap`) (LK3-1, plan section 5.4).
//!
//! Invariants:
//! - Strictly read-only: no filesystem writes, renames, or deletions; only read-only Git queries
//!   through `super::super::unmerged`. Never uses `fsck --lost-found` (which writes files) or
//!   `cat-file -e` (which relies on exit codes and is forbidden by `scripts/git-answers.test.mjs`).
//! - Distinguishes "object genuinely absent" from "git failed to run / did not answer / corrupt
//!   repository": the latter is always `CheckStatus::Unclear`, never `CheckStatus::Compliant`.
//! - Overall `all_compliant` is true ONLY when every single check is `CheckStatus::Compliant`.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::super::files;
use super::super::journal;
use super::super::unmerged::{self, UnmergedError};
use super::git_dir::{ExactPathState, check_exact_file_in_dir, is_hex_oid, validate_oid, validate_rel_path, verify_git_dir_whitelist};

const MAIN_REF: &str = "refs/heads/main";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "camelCase")]
pub enum CheckStatus {
    Compliant,
    NonCompliant { what: String, where_at: String },
    Unclear { where_at: String, why: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CheckItem {
    pub name: String,
    pub status: CheckStatus,
}

impl CheckItem {
    pub(super) fn ok(name: &str) -> Self {
        Self { name: name.to_string(), status: CheckStatus::Compliant }
    }

    pub(super) fn non_compliant(name: &str, what: impl Into<String>, where_at: impl Into<String>) -> Self {
        Self { name: name.to_string(), status: CheckStatus::NonCompliant { what: what.into(), where_at: where_at.into() } }
    }

    pub(super) fn unclear(name: &str, where_at: impl Into<String>, why: impl Into<String>) -> Self {
        Self { name: name.to_string(), status: CheckStatus::Unclear { where_at: where_at.into(), why: why.into() } }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VerifyReport {
    pub checks: Vec<CheckItem>,
    pub all_compliant: bool,
}

impl VerifyReport {
    fn from_checks(checks: Vec<CheckItem>) -> Self {
        let all_compliant = !checks.is_empty() && checks.iter().all(|c| matches!(c.status, CheckStatus::Compliant));
        Self { checks, all_compliant }
    }

    pub fn get(&self, name: &str) -> Option<&CheckItem> {
        self.checks.iter().find(|c| c.name == name)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SharedException {
    pub oid: String,
    pub still_included_at: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BeforeSwapReport {
    pub report: VerifyReport,
    pub shared_exceptions: Vec<SharedException>,
}

/// How `.git/config` is verified against the mirror writer's expected bytes (12-30 ruling #1).
#[derive(Debug, Clone, Copy)]
pub enum ExpectedConfig<'a> {
    /// Exact bytes produced by `mirror::configure` during this build.
    Exact(&'a [u8]),
    /// Verify byte-for-byte against `mirror::expected_config` for `final_place` (used on recovery).
    ForMirror(&'a Path),
}

/// Input for [`verify_before_swap`].
#[derive(Debug, Clone)]
pub struct BeforeSwapInput<'a> {
    pub new_mirror: &'a Path,
    pub purged_oids: &'a [String],
    pub allowed_shared_oids: &'a BTreeMap<String, Vec<String>>,
    pub expected_files: &'a [String],
    pub expected_exclude: &'a [u8],
    pub expected_config: ExpectedConfig<'a>,
}

/// Input for [`verify_after_swap`].
#[derive(Debug, Clone)]
pub struct AfterSwapInput<'a> {
    pub member_worktree: &'a Path,
    pub old_commits: &'a [String],
    pub purged_paths: &'a [String],
    pub purged_oids: &'a [String],
    pub allowed_shared_oids: &'a BTreeMap<String, Vec<String>>,
}

/// Verifies a newly built mirror repository before swapping it into place (plan 5.4, first table).
pub async fn verify_before_swap(input: &BeforeSwapInput<'_>) -> BeforeSwapReport {
    let git_dir = input.new_mirror.join(".git");
    let mirror_str = input.new_mirror.to_string_lossy().into_owned();

    // Refuse symlinks on the mirror path itself.
    if let Err(why) = check_real_dir(input.new_mirror) {
        let checks = vec![
            CheckItem::unclear("commit_count", &mirror_str, &why),
            CheckItem::unclear("only_main_ref", &mirror_str, &why),
            CheckItem::unclear("no_stash", &mirror_str, &why),
            CheckItem::unclear("no_alternates", &mirror_str, &why),
            CheckItem::unclear("object_set_matches_main", &mirror_str, &why),
            CheckItem::unclear("purged_objects_absent", &mirror_str, &why),
            CheckItem::unclear("fsck_clean", &mirror_str, &why),
            CheckItem::unclear("main_manifest_matches_scan", &mirror_str, &why),
            CheckItem::unclear("git_dir_whitelist", &mirror_str, &why),
            CheckItem::unclear("index_matches_main", &mirror_str, &why),
        ];
        return BeforeSwapReport { report: VerifyReport::from_checks(checks), shared_exceptions: Vec::new() };
    }

    let mut checks = Vec::with_capacity(10);

    // 1. `rev-list --count --all` = 1
    checks.push(check_commit_count(&git_dir, &mirror_str).await);

    // 2. Refs contain ONLY `refs/heads/main`
    checks.push(check_only_main_ref(&git_dir, &mirror_str).await);

    // 3. No stash (`stash list` empty and `refs/stash` absent)
    checks.push(check_no_stash(&git_dir, &mirror_str).await);

    // 4. `objects/info/alternates` does not exist
    checks.push(check_no_alternates(&git_dir));

    // 5. All objects == `rev-list --objects refs/heads/main`
    let (obj_check, main_objs_res) = check_object_set_matches_main(&git_dir, &mirror_str).await;
    checks.push(obj_check);

    // 6. Every purged object is absent (except allowed shared content, which is listed)
    let (purged_check, shared_exceptions) =
        check_purged_objects_absent(&git_dir, &mirror_str, input.purged_oids, input.allowed_shared_oids).await;
    checks.push(purged_check);

    // 7. `fsck --full` produces no output
    checks.push(check_fsck_full_clean(&git_dir, &mirror_str).await);

    // 8. `main` file manifest equals `expected_files`
    checks.push(check_main_manifest(&git_dir, &mirror_str, input.expected_files).await);

    // 9. Invariant 1: full `.git/` directory whitelist walk
    checks.push(check_git_dir_whitelist(&git_dir, &mirror_str, &main_objs_res, input.expected_exclude, input.expected_config).await);

    // 10. Index entries must match `refs/heads/main` tree entry-for-entry (stage 0 only)
    checks.push(check_index_matches_main(&git_dir, &mirror_str).await);

    BeforeSwapReport { report: VerifyReport::from_checks(checks), shared_exceptions }
}

/// Verifies from inside a member worktree that old content is no longer readable after swap
/// (plan 5.4, second table).
pub async fn verify_after_swap(input: &AfterSwapInput<'_>) -> VerifyReport {
    let wt = input.member_worktree;
    let wt_str = wt.to_string_lossy().into_owned();

    if let Err(why) = check_real_dir(wt) {
        let checks = vec![
            CheckItem::unclear("git_show_old_commit_path", &wt_str, &why),
            CheckItem::unclear("git_show_old_object", &wt_str, &why),
            CheckItem::unclear("cat_file_p_old_object", &wt_str, &why),
            CheckItem::unclear("log_all_clean", &wt_str, &why),
            CheckItem::unclear("log_reflog_clean", &wt_str, &why),
            CheckItem::unclear("stash_list_empty", &wt_str, &why),
            CheckItem::unclear("no_dangling_purged", &wt_str, &why),
            CheckItem::unclear("worktree_paths_absent", &wt_str, &why),
            CheckItem::unclear("no_lost_found", &wt_str, &why),
        ];
        return VerifyReport::from_checks(checks);
    }

    let check_oids: Vec<&String> =
        input.purged_oids.iter().filter(|oid| !is_hex_oid(oid) || !input.allowed_shared_oids.contains_key(*oid)).collect();

    // Witness check: verify Git actually responds in this worktree and `HEAD^{commit}` is readable.
    // Without this witness, a failing `git show` or `cat-file -p` could be a broken repo or silent git.
    let witness = verify_worktree_witness(wt).await;

    let mut checks = Vec::with_capacity(9);

    // 1. `git show <old_commit>:<path>` fails because object/path is absent
    checks.push(check_show_old_commit_paths(wt, &wt_str, &witness, input.old_commits, input.purged_paths).await);

    // 2. `git show <old_oid>` fails because object is absent
    checks.push(check_show_old_objects(wt, &wt_str, &witness, &check_oids).await);

    // 3. `git cat-file -p <old_oid>` fails because object is absent
    checks.push(check_cat_file_p_old_objects(wt, &wt_str, &witness, &check_oids).await);

    // 4. `git log --all --name-only` has no old commits and no old paths
    checks.push(check_log_clean(wt, &wt_str, "log_all_clean", &["log", "--all"], input.old_commits, input.purged_paths).await);

    // 5. `git log -g --all` has no old commits and no old paths
    checks.push(check_log_clean(wt, &wt_str, "log_reflog_clean", &["log", "-g", "--all"], input.old_commits, input.purged_paths).await);

    // 6. `git stash list` is empty
    checks.push(check_worktree_stash_empty(wt, &wt_str).await);

    // 7. No dangling purged objects (read-only fsck, NO --lost-found)
    checks.push(check_worktree_no_dangling(wt, &wt_str, &check_oids).await);

    // 8. Purged paths do not exist in the member worktree (exact name, file-only, no `..`)
    checks.push(check_worktree_paths_absent(wt, &wt_str, input.purged_paths));

    // 9. Common git directory has no `lost-found/`
    checks.push(check_worktree_no_lost_found(wt, &wt_str).await);

    VerifyReport::from_checks(checks)
}

fn check_real_dir(path: &Path) -> Result<(), String> {
    match files::is_link(path) {
        Ok(true) => return Err(format!("{} 是符号链接，不跟随", path.display())),
        Err(e) => return Err(format!("无法检查 {}：{e}", path.display())),
        Ok(false) => {}
    }
    match fs::symlink_metadata(path) {
        Ok(m) if m.is_dir() => Ok(()),
        Ok(_) => Err(format!("{} 不是目录", path.display())),
        Err(e) => Err(format!("无法访问 {}：{e}", path.display())),
    }
}

async fn check_commit_count(git_dir: &Path, where_at: &str) -> CheckItem {
    match unmerged::ask(git_dir, &["rev-list", "--count", "--all"]).await {
        Ok(out) => match out.trim().parse::<u64>() {
            Ok(1) => CheckItem::ok("commit_count"),
            Ok(n) => CheckItem::non_compliant("commit_count", format!("提交数为 {n}，应为 1"), where_at),
            Err(_) => CheckItem::unclear("commit_count", where_at, format!("无法解析 rev-list 计数：{out}")),
        },
        Err(e) => CheckItem::unclear("commit_count", where_at, e.detail()),
    }
}

async fn check_only_main_ref(git_dir: &Path, where_at: &str) -> CheckItem {
    match unmerged::ask(git_dir, &["for-each-ref", "--format=%(refname)"]).await {
        Ok(out) => {
            let refs: Vec<&str> = out.lines().filter(|l| !l.is_empty()).collect();
            if refs == [MAIN_REF] {
                CheckItem::ok("only_main_ref")
            } else {
                CheckItem::non_compliant("only_main_ref", format!("引用为 {:?}，应仅有 {MAIN_REF}", refs), where_at)
            }
        }
        Err(e) => CheckItem::unclear("only_main_ref", where_at, e.detail()),
    }
}

async fn check_no_stash(git_dir: &Path, where_at: &str) -> CheckItem {
    let stash_ref = git_dir.join("refs").join("stash");
    match fs::symlink_metadata(&stash_ref) {
        Ok(_) => return CheckItem::non_compliant("no_stash", "存在 refs/stash", stash_ref.to_string_lossy()),
        Err(e) if journal::is_absent(&e) => {}
        Err(e) => return CheckItem::unclear("no_stash", stash_ref.to_string_lossy(), format!("无法检查 refs/stash：{e}")),
    }
    match unmerged::ask(git_dir, &["stash", "list"]).await {
        Ok(out) if out.trim().is_empty() => CheckItem::ok("no_stash"),
        Ok(out) => CheckItem::non_compliant("no_stash", format!("stash list 非空：{}", out.trim()), where_at),
        Err(e) => CheckItem::unclear("no_stash", where_at, e.detail()),
    }
}

fn check_no_alternates(git_dir: &Path) -> CheckItem {
    let alt = git_dir.join("objects").join("info").join("alternates");
    let alt_str = alt.to_string_lossy().into_owned();
    match fs::symlink_metadata(&alt) {
        Err(e) if journal::is_absent(&e) => CheckItem::ok("no_alternates"),
        Ok(_) => CheckItem::non_compliant("no_alternates", "存在 objects/info/alternates", alt_str),
        Err(e) => CheckItem::unclear("no_alternates", alt_str, format!("无法检查 alternates：{e}")),
    }
}

async fn check_object_set_matches_main(git_dir: &Path, where_at: &str) -> (CheckItem, Result<BTreeSet<String>, String>) {
    let all_out = match unmerged::ask(git_dir, &["cat-file", "--batch-all-objects", "--batch-check=%(objectname)"]).await {
        Ok(s) => s,
        Err(e) => {
            let detail = e.detail();
            return (CheckItem::unclear("object_set_matches_main", where_at, &detail), Err(detail));
        }
    };
    let main_out = match unmerged::ask(git_dir, &["rev-list", "--objects", MAIN_REF]).await {
        Ok(s) => s,
        Err(e) => {
            let detail = e.detail();
            return (CheckItem::unclear("object_set_matches_main", where_at, &detail), Err(detail));
        }
    };

    let mut all_objs = BTreeSet::new();
    for line in all_out.lines().filter(|l| !l.is_empty()) {
        let oid = line.trim();
        if !is_hex_oid(oid) {
            let why = format!("cat-file 输出非法对象号：{line}");
            return (CheckItem::unclear("object_set_matches_main", where_at, &why), Err(why));
        }
        all_objs.insert(oid.to_string());
    }
    let mut main_objs = BTreeSet::new();
    for line in main_out.lines().filter(|l| !l.is_empty()) {
        let oid = line.split_whitespace().next().unwrap_or_default();
        if !is_hex_oid(oid) {
            let why = format!("rev-list 输出非法对象号：{line}");
            return (CheckItem::unclear("object_set_matches_main", where_at, &why), Err(why));
        }
        main_objs.insert(oid.to_string());
    }

    if all_objs == main_objs {
        (CheckItem::ok("object_set_matches_main"), Ok(main_objs))
    } else {
        let extra: Vec<&String> = all_objs.difference(&main_objs).take(10).collect();
        let missing: Vec<&String> = main_objs.difference(&all_objs).take(10).collect();
        (
            CheckItem::non_compliant(
                "object_set_matches_main",
                format!(
                    "对象集合与 main 不一致（多出 {} 个如 {:?}，缺少 {} 个如 {:?}）",
                    all_objs.difference(&main_objs).count(),
                    extra,
                    main_objs.difference(&all_objs).count(),
                    missing
                ),
                where_at,
            ),
            Ok(main_objs),
        )
    }
}

async fn check_git_dir_whitelist(
    git_dir: &Path,
    where_at: &str,
    main_objs_res: &Result<BTreeSet<String>, String>,
    expected_exclude: &[u8],
    expected_config: ExpectedConfig<'_>,
) -> CheckItem {
    let main_objs = match main_objs_res {
        Ok(objs) => objs,
        Err(why) => return CheckItem::unclear("git_dir_whitelist", where_at, why),
    };
    let main_commit = match unmerged::ask(git_dir, &["rev-parse", "--verify", "refs/heads/main^{commit}"]).await {
        Ok(out) => {
            let oid = out.trim().to_string();
            if !is_hex_oid(&oid) {
                return CheckItem::unclear("git_dir_whitelist", where_at, format!("main 提交号非法：{oid}"));
            }
            oid
        }
        Err(e) => return CheckItem::unclear("git_dir_whitelist", where_at, e.detail()),
    };
    let main_commit_msg = match unmerged::ask(git_dir, &["log", "-n", "1", "--format=%B", MAIN_REF]).await {
        Ok(out) => out,
        Err(e) => return CheckItem::unclear("git_dir_whitelist", where_at, e.detail()),
    };
    verify_git_dir_whitelist(git_dir, where_at, &main_commit, &main_commit_msg, main_objs, expected_exclude, expected_config)
}

async fn check_index_matches_main(git_dir: &Path, where_at: &str) -> CheckItem {
    const CHECK: &str = "index_matches_main";
    let tree_out = match unmerged::ask(git_dir, &["ls-tree", "-r", "-z", MAIN_REF]).await {
        Ok(s) => s,
        Err(e) => return CheckItem::unclear(CHECK, where_at, e.detail()),
    };
    let mut main_entries: BTreeMap<String, (String, String)> = BTreeMap::new();
    for rec in tree_out.split('\0').filter(|r| !r.is_empty()) {
        let Some((meta, path)) = rec.split_once('\t') else {
            return CheckItem::unclear(CHECK, where_at, format!("ls-tree 输出缺少路径：{rec}"));
        };
        let fields: Vec<&str> = meta.split(' ').collect();
        let [mode, _obj_type, oid] = fields.as_slice() else {
            return CheckItem::unclear(CHECK, where_at, format!("ls-tree 元数据无法解析：{meta}"));
        };
        if !is_hex_oid(oid) {
            return CheckItem::unclear(CHECK, where_at, format!("ls-tree 对象号非法：{oid}"));
        }
        main_entries.insert(path.to_string(), ((*mode).to_string(), (*oid).to_string()));
    }

    let idx_out = match unmerged::ask(git_dir, &["ls-files", "--stage", "-z"]).await {
        Ok(s) => s,
        Err(e) => return CheckItem::unclear(CHECK, where_at, e.detail()),
    };
    let mut index_entries: BTreeMap<String, (String, String)> = BTreeMap::new();
    let mut nonzero_stages: Vec<String> = Vec::new();
    for rec in idx_out.split('\0').filter(|r| !r.is_empty()) {
        let Some((meta, path)) = rec.split_once('\t') else {
            return CheckItem::unclear(CHECK, where_at, format!("ls-files 输出缺少路径：{rec}"));
        };
        let fields: Vec<&str> = meta.split(' ').collect();
        let [mode, oid, stage] = fields.as_slice() else {
            return CheckItem::unclear(CHECK, where_at, format!("ls-files 元数据无法解析：{meta}"));
        };
        if !is_hex_oid(oid) || !matches!(*stage, "0" | "1" | "2" | "3") {
            return CheckItem::unclear(CHECK, where_at, format!("ls-files 条目非法：{meta}"));
        }
        if *stage != "0" {
            nonzero_stages.push(format!("{path} (stage {stage})"));
            continue;
        }
        if index_entries.insert(path.to_string(), ((*mode).to_string(), (*oid).to_string())).is_some() {
            return CheckItem::non_compliant(CHECK, format!("暂存区存在重复路径：{path}"), where_at);
        }
    }
    if !nonzero_stages.is_empty() {
        return CheckItem::non_compliant(CHECK, format!("暂存区存在非 0 阶段条目：{:?}", nonzero_stages), where_at);
    }
    if index_entries == main_entries {
        CheckItem::ok(CHECK)
    } else {
        let extra: Vec<&String> = index_entries.keys().filter(|k| !main_entries.contains_key(*k)).take(10).collect();
        let missing: Vec<&String> = main_entries.keys().filter(|k| !index_entries.contains_key(*k)).take(10).collect();
        let diff_val: Vec<&String> =
            index_entries.iter().filter(|(k, v)| main_entries.get(*k).is_some_and(|mv| mv != *v)).map(|(k, _)| k).take(10).collect();
        CheckItem::non_compliant(
            CHECK,
            format!("暂存区与 main 树不一致（多出 {:?}，缺少 {:?}，模式或对象号不同 {:?}）", extra, missing, diff_val),
            where_at,
        )
    }
}

async fn check_purged_objects_absent(
    git_dir: &Path,
    where_at: &str,
    purged_oids: &[String],
    allowed_shared_oids: &BTreeMap<String, Vec<String>>,
) -> (CheckItem, Vec<SharedException>) {
    // Invariant 4: validate every incoming OID BEFORE asking git.
    for oid in purged_oids {
        if let Err(why) = validate_oid(oid) {
            return (CheckItem::unclear("purged_objects_absent", where_at, why), Vec::new());
        }
    }
    for oid in allowed_shared_oids.keys() {
        if let Err(why) = validate_oid(oid) {
            return (CheckItem::unclear("purged_objects_absent", where_at, why), Vec::new());
        }
    }

    // Use `cat-file --batch-check=%(objecttype)` with `refs/heads/main^{commit}` as witness
    // (instead of exit-code-based `cat-file -e`, which is forbidden by `scripts/git-answers.test.mjs`).
    let mut stdin_buf = String::new();
    for oid in purged_oids {
        stdin_buf.push_str(oid);
        stdin_buf.push('\n');
    }
    stdin_buf.push_str(MAIN_REF);
    stdin_buf.push_str("^{commit}\n");

    let out = match unmerged::ask_fed(git_dir, &["cat-file", "--batch-check=%(objecttype)"], stdin_buf.as_bytes()).await {
        Ok(s) => s,
        Err(e) => return (CheckItem::unclear("purged_objects_absent", where_at, e.detail()), Vec::new()),
    };
    let lines: Vec<&str> = out.lines().collect();
    if lines.len() != purged_oids.len() + 1 {
        return (
            CheckItem::unclear(
                "purged_objects_absent",
                where_at,
                format!("cat-file 返回行数不匹配：期望 {}，实际 {}", purged_oids.len() + 1, lines.len()),
            ),
            Vec::new(),
        );
    }
    if lines[purged_oids.len()] != "commit" {
        return (
            CheckItem::unclear(
                "purged_objects_absent",
                where_at,
                format!("见证对象 {MAIN_REF}^{{commit}} 检查异常：{}", lines[purged_oids.len()]),
            ),
            Vec::new(),
        );
    }

    let mut still_present = Vec::new();
    let mut shared_exceptions = Vec::new();
    for (oid, line) in purged_oids.iter().zip(lines.iter()) {
        if line.strip_prefix(oid.as_str()) == Some(" missing") {
            continue;
        }
        if matches!(*line, "blob" | "commit" | "tree" | "tag") {
            if let Some(paths) = allowed_shared_oids.get(oid) {
                shared_exceptions.push(SharedException { oid: oid.clone(), still_included_at: paths.clone() });
            } else {
                still_present.push(oid.clone());
            }
        } else {
            return (CheckItem::unclear("purged_objects_absent", where_at, format!("cat-file 输出无法解析：{line}")), Vec::new());
        }
    }
    shared_exceptions.sort();
    if still_present.is_empty() {
        (CheckItem::ok("purged_objects_absent"), shared_exceptions)
    } else {
        (
            CheckItem::non_compliant("purged_objects_absent", format!("以下要清的对象仍在仓库中：{:?}", still_present), where_at),
            shared_exceptions,
        )
    }
}

async fn check_fsck_full_clean(git_dir: &Path, where_at: &str) -> CheckItem {
    match unmerged::ask(git_dir, &["fsck", "--full", "--no-progress"]).await {
        Ok(out) if out.trim().is_empty() => CheckItem::ok("fsck_clean"),
        Ok(out) => CheckItem::non_compliant("fsck_clean", format!("fsck --full 有输出：{}", out.trim()), where_at),
        Err(UnmergedError::Silent { command, why }) => {
            CheckItem::unclear("fsck_clean", where_at, format!("git {command}: {}", why.in_full()))
        }
        Err(UnmergedError::Other(msg)) => {
            // `fsck --full` exits non-zero when it detects corrupt/dangling/missing objects.
            if msg.contains("dangling ")
                || msg.contains("missing ")
                || msg.contains("broken ")
                || msg.contains("corrupt ")
                || msg.contains("error in ")
            {
                CheckItem::non_compliant("fsck_clean", msg, where_at)
            } else {
                CheckItem::unclear("fsck_clean", where_at, msg)
            }
        }
    }
}

async fn check_main_manifest(git_dir: &Path, where_at: &str, expected_files: &[String]) -> CheckItem {
    for rel in expected_files {
        if let Err(why) = validate_rel_path(rel) {
            return CheckItem::unclear("main_manifest_matches_scan", where_at, why);
        }
    }
    let out = match unmerged::ask(git_dir, &["ls-tree", "-r", "-z", "--name-only", MAIN_REF]).await {
        Ok(s) => s,
        Err(e) => return CheckItem::unclear("main_manifest_matches_scan", where_at, e.detail()),
    };
    let actual: BTreeSet<String> = out.split('\0').filter(|p| !p.is_empty()).map(str::to_string).collect();
    let expected: BTreeSet<String> = expected_files.iter().cloned().collect();
    if actual == expected {
        CheckItem::ok("main_manifest_matches_scan")
    } else {
        let extra: Vec<&String> = actual.difference(&expected).take(10).collect();
        let missing: Vec<&String> = expected.difference(&actual).take(10).collect();
        CheckItem::non_compliant(
            "main_manifest_matches_scan",
            format!("main 文件清单与扫描结果不一致（多出 {:?}，缺少 {:?}）", extra, missing),
            where_at,
        )
    }
}

async fn verify_worktree_witness(wt: &Path) -> Result<(), String> {
    let out =
        unmerged::ask_work_tree(wt, &["cat-file", "--batch-check=%(objecttype)"], b"HEAD^{commit}\n").await.map_err(|e| e.detail())?;
    let line = out.lines().next().unwrap_or_default().trim();
    if line == "commit" { Ok(()) } else { Err(format!("工作树 HEAD^{{commit}} 见证失败：{line}")) }
}

async fn batch_check_missing_in_worktree(wt: &Path, specs: &[String]) -> Result<BTreeSet<String>, String> {
    if specs.is_empty() {
        return Ok(BTreeSet::new());
    }
    let mut stdin_buf = String::new();
    for s in specs {
        stdin_buf.push_str(s);
        stdin_buf.push('\n');
    }
    stdin_buf.push_str("HEAD^{commit}\n");
    let out =
        unmerged::ask_work_tree(wt, &["cat-file", "--batch-check=%(objecttype)"], stdin_buf.as_bytes()).await.map_err(|e| e.detail())?;
    let lines: Vec<&str> = out.lines().collect();
    if lines.len() != specs.len() + 1 || lines[specs.len()] != "commit" {
        return Err(format!("batch-check 见证或行数异常：{out}"));
    }
    let mut missing = BTreeSet::new();
    for (spec, line) in specs.iter().zip(lines.iter()) {
        if line.strip_prefix(spec.as_str()) == Some(" missing") {
            missing.insert(spec.clone());
        }
    }
    Ok(missing)
}

fn looks_like_missing_object_error(msg: &str) -> bool {
    let lower = msg.to_ascii_lowercase();
    lower.contains("bad object")
        || lower.contains("invalid object name")
        || lower.contains("not a valid object name")
        || lower.contains("does not exist")
        || lower.contains("exists on disk, but not in")
        || lower.contains("unknown revision")
}

async fn check_show_old_commit_paths(
    wt: &Path,
    where_at: &str,
    witness: &Result<(), String>,
    old_commits: &[String],
    purged_paths: &[String],
) -> CheckItem {
    for c in old_commits {
        if let Err(why) = validate_oid(c) {
            return CheckItem::unclear("git_show_old_commit_path", where_at, why);
        }
    }
    for p in purged_paths {
        if let Err(why) = validate_rel_path(p) {
            return CheckItem::unclear("git_show_old_commit_path", where_at, why);
        }
    }
    if let Err(why) = witness {
        return CheckItem::unclear("git_show_old_commit_path", where_at, why);
    }
    if old_commits.is_empty() || purged_paths.is_empty() {
        return CheckItem::ok("git_show_old_commit_path");
    }
    let mut specs = Vec::new();
    for c in old_commits {
        for p in purged_paths {
            specs.push(format!("{c}:{p}"));
        }
    }
    let missing_set = match batch_check_missing_in_worktree(wt, &specs).await {
        Ok(m) => m,
        Err(why) => return CheckItem::unclear("git_show_old_commit_path", where_at, why),
    };
    let mut readable = Vec::new();
    for spec in &specs {
        match unmerged::ask_work_tree(wt, &["show", spec], b"").await {
            Ok(_) => readable.push(spec.clone()),
            Err(UnmergedError::Silent { command, why }) => {
                return CheckItem::unclear("git_show_old_commit_path", where_at, format!("git {command}: {}", why.in_full()));
            }
            Err(UnmergedError::Other(msg)) => {
                if !looks_like_missing_object_error(&msg) || !missing_set.contains(spec) {
                    return CheckItem::unclear("git_show_old_commit_path", where_at, format!("git show {spec} 报错不是对象不存在：{msg}"));
                }
            }
        }
    }
    if readable.is_empty() {
        CheckItem::ok("git_show_old_commit_path")
    } else {
        CheckItem::non_compliant("git_show_old_commit_path", format!("仍可 git show 读取：{:?}", readable), where_at)
    }
}

async fn check_show_old_objects(wt: &Path, where_at: &str, witness: &Result<(), String>, check_oids: &[&String]) -> CheckItem {
    for oid in check_oids {
        if let Err(why) = validate_oid(oid) {
            return CheckItem::unclear("git_show_old_object", where_at, why);
        }
    }
    if let Err(why) = witness {
        return CheckItem::unclear("git_show_old_object", where_at, why);
    }
    if check_oids.is_empty() {
        return CheckItem::ok("git_show_old_object");
    }
    let specs: Vec<String> = check_oids.iter().map(|s| (*s).clone()).collect();
    let missing_set = match batch_check_missing_in_worktree(wt, &specs).await {
        Ok(m) => m,
        Err(why) => return CheckItem::unclear("git_show_old_object", where_at, why),
    };
    let mut readable = Vec::new();
    for oid in &specs {
        match unmerged::ask_work_tree(wt, &["show", oid], b"").await {
            Ok(_) => readable.push(oid.clone()),
            Err(UnmergedError::Silent { command, why }) => {
                return CheckItem::unclear("git_show_old_object", where_at, format!("git {command}: {}", why.in_full()));
            }
            Err(UnmergedError::Other(msg)) => {
                if !looks_like_missing_object_error(&msg) || !missing_set.contains(oid) {
                    return CheckItem::unclear("git_show_old_object", where_at, format!("git show {oid} 报错不是对象不存在：{msg}"));
                }
            }
        }
    }
    if readable.is_empty() {
        CheckItem::ok("git_show_old_object")
    } else {
        CheckItem::non_compliant("git_show_old_object", format!("仍可 git show 读取对象：{:?}", readable), where_at)
    }
}

async fn check_cat_file_p_old_objects(wt: &Path, where_at: &str, witness: &Result<(), String>, check_oids: &[&String]) -> CheckItem {
    for oid in check_oids {
        if let Err(why) = validate_oid(oid) {
            return CheckItem::unclear("cat_file_p_old_object", where_at, why);
        }
    }
    if let Err(why) = witness {
        return CheckItem::unclear("cat_file_p_old_object", where_at, why);
    }
    if check_oids.is_empty() {
        return CheckItem::ok("cat_file_p_old_object");
    }
    let specs: Vec<String> = check_oids.iter().map(|s| (*s).clone()).collect();
    let missing_set = match batch_check_missing_in_worktree(wt, &specs).await {
        Ok(m) => m,
        Err(why) => return CheckItem::unclear("cat_file_p_old_object", where_at, why),
    };
    let mut readable = Vec::new();
    for oid in &specs {
        match unmerged::ask_work_tree(wt, &["cat-file", "-p", oid], b"").await {
            Ok(_) => readable.push(oid.clone()),
            Err(UnmergedError::Silent { command, why }) => {
                return CheckItem::unclear("cat_file_p_old_object", where_at, format!("git {command}: {}", why.in_full()));
            }
            Err(UnmergedError::Other(msg)) => {
                if !looks_like_missing_object_error(&msg) || !missing_set.contains(oid) {
                    return CheckItem::unclear(
                        "cat_file_p_old_object",
                        where_at,
                        format!("git cat-file -p {oid} 报错不是对象不存在：{msg}"),
                    );
                }
            }
        }
    }
    if readable.is_empty() {
        CheckItem::ok("cat_file_p_old_object")
    } else {
        CheckItem::non_compliant("cat_file_p_old_object", format!("仍可 cat-file -p 读取对象：{:?}", readable), where_at)
    }
}

async fn check_log_clean(
    wt: &Path,
    where_at: &str,
    check_name: &str,
    base_args: &[&str],
    old_commits: &[String],
    purged_paths: &[String],
) -> CheckItem {
    for c in old_commits {
        if let Err(why) = validate_oid(c) {
            return CheckItem::unclear(check_name, where_at, why);
        }
    }
    for p in purged_paths {
        if let Err(why) = validate_rel_path(p) {
            return CheckItem::unclear(check_name, where_at, why);
        }
    }
    let mut commit_args = base_args.to_vec();
    commit_args.push("--format=%H");
    let commits_out = match unmerged::ask_work_tree(wt, &commit_args, b"").await {
        Ok(s) => s,
        Err(e) => return CheckItem::unclear(check_name, where_at, e.detail()),
    };
    let old_commit_set: BTreeSet<&str> = old_commits.iter().map(String::as_str).collect();
    let mut found_commits = Vec::new();
    for line in commits_out.lines().filter(|l| !l.is_empty()) {
        let oid = line.trim();
        if !is_hex_oid(oid) {
            return CheckItem::unclear(check_name, where_at, format!("日志输出非法提交号：{line}"));
        }
        if old_commit_set.contains(oid) {
            found_commits.push(oid.to_string());
        }
    }

    let mut path_args = base_args.to_vec();
    path_args.extend_from_slice(&["--root", "--format=", "--name-only", "-z"]);
    let paths_out = match unmerged::ask_work_tree(wt, &path_args, b"").await {
        Ok(s) => s,
        Err(e) => return CheckItem::unclear(check_name, where_at, e.detail()),
    };
    let purged_set: BTreeSet<&str> = purged_paths.iter().map(String::as_str).collect();
    let mut found_paths = BTreeSet::new();
    for tok in paths_out.split('\0') {
        let p = tok.trim_start_matches('\n');
        if !p.is_empty() && purged_set.contains(p) {
            found_paths.insert(p.to_string());
        }
    }

    if found_commits.is_empty() && found_paths.is_empty() {
        CheckItem::ok(check_name)
    } else {
        CheckItem::non_compliant(check_name, format!("日志中仍有旧提交 {:?} 或旧路径 {:?}", found_commits, found_paths), where_at)
    }
}

async fn check_worktree_stash_empty(wt: &Path, where_at: &str) -> CheckItem {
    match unmerged::ask_work_tree(wt, &["stash", "list"], b"").await {
        Ok(out) if out.trim().is_empty() => CheckItem::ok("stash_list_empty"),
        Ok(out) => CheckItem::non_compliant("stash_list_empty", format!("stash list 非空：{}", out.trim()), where_at),
        Err(e) => CheckItem::unclear("stash_list_empty", where_at, e.detail()),
    }
}

async fn check_worktree_no_dangling(wt: &Path, where_at: &str, check_oids: &[&String]) -> CheckItem {
    for oid in check_oids {
        if let Err(why) = validate_oid(oid) {
            return CheckItem::unclear("no_dangling_purged", where_at, why);
        }
    }
    // Read-only fsck without `--lost-found` (never writes to `.git/lost-found`).
    let out =
        match unmerged::ask_work_tree(wt, &["fsck", "--unreachable", "--no-reflogs", "--connectivity-only", "--no-progress"], b"").await {
            Ok(s) => s,
            Err(e) => return CheckItem::unclear("no_dangling_purged", where_at, e.detail()),
        };
    let target_set: BTreeSet<&str> = check_oids.iter().map(|s| s.as_str()).collect();
    let mut found_targets = Vec::new();
    let mut any_dangling = Vec::new();
    for line in out.lines().filter(|l| !l.is_empty()) {
        let Some(rest) = line.strip_prefix("unreachable ") else {
            return CheckItem::unclear("no_dangling_purged", where_at, format!("fsck 输出无法解析：{line}"));
        };
        let Some((_, oid)) = rest.split_once(' ') else {
            return CheckItem::unclear("no_dangling_purged", where_at, format!("fsck 输出无法解析：{line}"));
        };
        if !is_hex_oid(oid) {
            return CheckItem::unclear("no_dangling_purged", where_at, format!("fsck 非法对象号：{line}"));
        }
        any_dangling.push(oid.to_string());
        if target_set.contains(oid) {
            found_targets.push(oid.to_string());
        }
    }
    if found_targets.is_empty() && any_dangling.is_empty() {
        CheckItem::ok("no_dangling_purged")
    } else if !found_targets.is_empty() {
        CheckItem::non_compliant("no_dangling_purged", format!("悬空对象中包含要清的对象：{:?}", found_targets), where_at)
    } else {
        CheckItem::non_compliant("no_dangling_purged", format!("存在悬空对象：{:?}", any_dangling), where_at)
    }
}

fn check_worktree_paths_absent(wt: &Path, where_at: &str, purged_paths: &[String]) -> CheckItem {
    let mut present = Vec::new();
    for rel in purged_paths {
        let segments = match validate_rel_path(rel) {
            Ok(s) => s,
            Err(why) => return CheckItem::unclear("worktree_paths_absent", format!("{where_at}/{rel}"), why),
        };
        match check_exact_file_in_dir(wt, &segments) {
            ExactPathState::Absent => {}
            ExactPathState::PresentFile => present.push(rel.clone()),
            ExactPathState::Unclear(why) => return CheckItem::unclear("worktree_paths_absent", format!("{where_at}/{rel}"), why),
        }
    }
    if present.is_empty() {
        CheckItem::ok("worktree_paths_absent")
    } else {
        CheckItem::non_compliant("worktree_paths_absent", format!("工作树中仍存在旧路径：{:?}", present), where_at)
    }
}

async fn check_worktree_no_lost_found(wt: &Path, where_at: &str) -> CheckItem {
    const CHECK: &str = "no_lost_found";
    let raw = match unmerged::ask_work_tree(wt, &["rev-parse", "--git-common-dir"], b"").await {
        Ok(s) => s.trim().to_string(),
        Err(e) => return CheckItem::unclear(CHECK, where_at, e.detail()),
    };
    if raw.is_empty() {
        return CheckItem::unclear(CHECK, where_at, "rev-parse --git-common-dir 返回空");
    }
    let common_dir = {
        let p = PathBuf::from(&raw);
        if p.is_absolute() { p } else { wt.join(p) }
    };
    match files::is_link(&common_dir) {
        Ok(true) => return CheckItem::unclear(CHECK, common_dir.to_string_lossy(), "公共 git 目录是符号链接，不跟随"),
        Err(e) => return CheckItem::unclear(CHECK, common_dir.to_string_lossy(), format!("无法检查公共 git 目录：{e}")),
        Ok(false) => {}
    }
    let lf = common_dir.join("lost-found");
    let lf_str = lf.to_string_lossy().into_owned();
    match files::is_link(&lf) {
        Ok(true) => return CheckItem::unclear(CHECK, lf_str, "lost-found 是符号链接，不跟随"),
        Err(e) => return CheckItem::unclear(CHECK, lf_str, format!("无法检查 lost-found：{e}")),
        Ok(false) => {}
    }
    match fs::symlink_metadata(&lf) {
        Err(e) if journal::is_absent(&e) => CheckItem::ok(CHECK),
        Ok(_) => CheckItem::non_compliant(CHECK, "主副本公共 git 目录中仍存在 lost-found", lf_str),
        Err(e) => CheckItem::unclear(CHECK, lf_str, format!("无法访问 lost-found：{e}")),
    }
}
