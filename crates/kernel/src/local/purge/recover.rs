//! Crash-recovery for unfinished `local::purge` operations (`purge.json`, plan 5.2).
//!
//! Never writes to the user's folder. Determines progress from on-disk directories and commit SHAs;
//! `purge.json` only states intent. If `purge.json` is unreadable or contradicts disk state,
//! nothing is deleted and the path is reported.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::json;

use super::super::cleanup;
use super::super::files;
use super::super::journal;
use super::super::mirror::{self, Area, STAGING_PREFIX};
use super::super::notes::{self, Cleared};
use super::super::publish::{HISTORY, REPLACED};
use super::super::registry::{self, LocalProject};
use super::super::rules::Rules;
use super::super::scan::{self, ScanOptions};
use super::super::unmerged;
use super::git_dir::{is_hex_oid, validate_rel_path};
use super::verify::{AfterSwapInput, BeforeSwapInput, ExpectedConfig, verify_after_swap, verify_before_swap};
use crate::db::Db;
use crate::{fsutil, logging, util};

pub const RECORD_FILE: &str = "purge.json";
pub const OLD_PREFIX: &str = "mirror.old-";
const VERIFY_WT_PREFIX: &str = "verify-wt-";
const RECORD_VERSION: u32 = 1;

const RECOGNIZED_TEMP_PREFIXES: &[&str] = &["agentoffice-run-", "af-prepare-", "agentoffice-check-", "af-diff-", "agentflagship-review-"];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PurgeStage {
    Building,
    Swapping,
    Swapped,
    Done,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PurgeRecord {
    pub version: u32,
    pub project_id: String,
    pub stage: PurgeStage,
    pub token: String,
    pub old_main_sha: String,
    pub new_main_sha: Option<String>,
    pub purged_oids: Vec<String>,
    pub purged_paths: Vec<String>,
    pub old_commits: Vec<String>,
    pub allowed_shared_oids: BTreeMap<String, Vec<String>>,
    pub expected_files: Vec<String>,
    pub delete_writebacks: Vec<String>,
    pub old_worktrees: Vec<String>,
    pub old_temp_dirs: Vec<String>,
    pub carried_over: Vec<String>,
    pub saved_to: Option<String>,
    pub cleared_paths: Vec<String>,
    pub started_at_ms: i64,
    pub updated_at_ms: i64,
}

impl PurgeRecord {
    pub(super) fn partial_dir(&self, base: &Path) -> PathBuf {
        base.join(format!("{STAGING_PREFIX}{}", self.token))
    }

    pub(super) fn old_dir(&self, base: &Path) -> PathBuf {
        base.join(format!("{OLD_PREFIX}{}", self.token))
    }

    pub(super) fn note_id(&self) -> String {
        format!("{}:purge:{}", self.project_id, self.token)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RecoverOutcome {
    Nothing,
    AlreadyDone,
    RolledBack { message: String },
    Finished { new_sha: String, message: String },
    SwappedOldRemains { new_sha: String, remaining: Vec<PathBuf>, message: String },
    UnreadableRecord { record_path: PathBuf, message: String },
}

pub(super) enum TailOutcome {
    Done {
        new_sha: String,
        message: String,
    },
    SwappedOldRemains {
        new_sha: String,
        remaining: Vec<PathBuf>,
        message: String,
    },
    #[cfg(test)]
    SimulatedCrash(super::run::hooks::CutPoint),
}

pub(super) fn validate_token(token: &str) -> bool {
    !token.is_empty() && token.len() <= 32 && token.bytes().all(|b| b.is_ascii_alphanumeric())
}

pub(super) fn is_safe_single_name(name: &str) -> bool {
    validate_rel_path(name).is_ok_and(|parts| parts.len() == 1)
}

pub(super) fn read_record(base: &Path, expected_project_id: &str) -> Result<Option<PurgeRecord>, String> {
    let path = base.join(RECORD_FILE);
    match files::is_link(&path) {
        Ok(true) => return Err(format!("{} 是符号链接，不跟随", path.display())),
        Err(e) => return Err(format!("无法检查 {}：{e}", path.display())),
        Ok(false) => {}
    }
    let bytes = match fs::read(&path) {
        Ok(b) => b,
        Err(e) if journal::is_absent(&e) => return Ok(None),
        Err(e) => return Err(format!("无法读取 {}：{e}", path.display())),
    };
    let rec: PurgeRecord = serde_json::from_slice(&bytes).map_err(|e| format!("无法解析 {}：{e}", path.display()))?;
    if rec.version != RECORD_VERSION {
        return Err(format!("不支持的记录版本 {}", rec.version));
    }
    if rec.project_id != expected_project_id {
        return Err(format!("记录所属项目 {} 与当前项目 {expected_project_id} 不一致", rec.project_id));
    }
    if !validate_token(&rec.token) {
        return Err(format!("记录中的临时标记非法：{:?}", rec.token));
    }
    if !is_hex_oid(&rec.old_main_sha) {
        return Err(format!("记录中的旧提交号非法：{:?}", rec.old_main_sha));
    }
    if let Some(sha) = &rec.new_main_sha
        && !is_hex_oid(sha)
    {
        return Err(format!("记录中的新提交号非法：{sha:?}"));
    }
    if matches!(rec.stage, PurgeStage::Swapping | PurgeStage::Swapped | PurgeStage::Done) && rec.new_main_sha.is_none() {
        return Err("记录处于切换或已切换阶段但缺少新提交号".to_string());
    }
    Ok(Some(rec))
}

pub(super) fn write_record(base: &Path, rec: &PurgeRecord) -> Result<(), String> {
    let data = serde_json::to_vec_pretty(rec).map_err(|e| format!("序列化清理记录失败：{e}"))?;
    let (tmp, mut file) = fsutil::create_new_temp_file(base, RECORD_FILE).map_err(|e| format!("建清理记录临时文件失败：{e}"))?;
    let written = io::Write::write_all(&mut file, &data).and_then(|()| file.sync_all());
    drop(file);
    if let Err(e) = written {
        let _ = fs::remove_file(&tmp);
        return Err(format!("写清理记录失败：{e}"));
    }
    if let Err(e) = fs::rename(&tmp, base.join(RECORD_FILE)) {
        let _ = fs::remove_file(&tmp);
        return Err(format!("保存清理记录失败：{e}"));
    }
    Ok(())
}

pub(super) fn remove_record(base: &Path) {
    let path = base.join(RECORD_FILE);
    let _ = fs::remove_file(path);
}

pub(super) fn rolled_back_message() -> String {
    "上次清到一半停下了，还没换上新的一份，什么都没变，旧内容仍然读得到。请再点一次。".to_string()
}

pub(super) fn done_message(saved_to: Option<&str>) -> String {
    let base =
        "旧内容已经清掉。成员从现在起拿到的是新存的这一份，里面没有以前的版本。已经被读过的收不回来，里面有密码或密钥的，请换成新的。";
    match saved_to {
        Some(path) if !path.is_empty() => format!("{base}\n另存的成果在：{path}"),
        _ => base.to_string(),
    }
}

pub(super) fn swapped_old_remains_message(remaining: &[PathBuf]) -> String {
    let joined = remaining.iter().map(|p| p.display().to_string()).collect::<Vec<_>>().join("、");
    format!("成员已经用上新的一份，里面没有旧内容。旧的那份还没删干净，在 {joined}，知道位置的程序仍可能打开它。下次打开本软件时接着删。")
}

pub(super) fn unreadable_message(record_path: &Path) -> String {
    format!("没法确认上次清到哪一步，所以什么都没再动。相关的文件在 {}。", record_path.display())
}

/// Fast check: returns `Ok(true)` if an unfinished or unreadable `purge.json` exists for `project_id`.
pub fn has_unfinished(data_dir: &Path, project_id: &str) -> Result<bool, String> {
    let Some(base) = files::base(data_dir, project_id) else {
        return Ok(false);
    };
    let path = base.join(RECORD_FILE);
    match fs::symlink_metadata(&path) {
        Err(e) if journal::is_absent(&e) => return Ok(false),
        Err(_) => return Ok(true),
        Ok(_) => {}
    }
    match read_record(&base, project_id) {
        Ok(None) => Ok(false),
        Ok(Some(rec)) => Ok(rec.stage != PurgeStage::Done),
        Err(_) => Ok(true),
    }
}

/// Recovers any unfinished `purge.json` for `project` while the caller holds the project lock.
/// Returns `Err` only if `purge.json` is unreadable/contradictory (nothing deleted) or recovery failed.
pub(crate) async fn recover_if_unfinished(data_dir: &Path, db: &Db, project: &LocalProject) -> Result<(), String> {
    if !has_unfinished(data_dir, &project.id)? {
        return Ok(());
    }
    match recover_project(data_dir, db, project).await? {
        RecoverOutcome::Nothing | RecoverOutcome::AlreadyDone | RecoverOutcome::RolledBack { .. } | RecoverOutcome::Finished { .. } => {
            Ok(())
        }
        RecoverOutcome::SwappedOldRemains { remaining, .. } => {
            logging::warn(
                "LOCAL",
                "上次清理已换上新副本，旧副本仍有残留，下次启动会继续删",
                json!({ "project": project.id, "remaining": remaining.iter().map(|p| p.display().to_string()).collect::<Vec<_>>() }),
            );
            Ok(())
        }
        RecoverOutcome::UnreadableRecord { message, .. } => Err(message),
    }
}

async fn read_head_sha(mirror: &Path) -> Option<String> {
    let git_dir = mirror.join(".git");
    if !git_dir.is_dir() {
        return None;
    }
    let out = match unmerged::ask(&git_dir, &["rev-parse", "--verify", "refs/heads/main^{commit}"]).await {
        Ok(s) => s,
        Err(why) => {
            logging::warn("LOCAL", "恢复清理时读取副本主提交失败", json!({ "mirror": mirror.display().to_string(), "why": why.detail() }));
            return None;
        }
    };
    let sha = out.trim().to_string();
    is_hex_oid(&sha).then_some(sha)
}

async fn verify_partial_for_recovery(project: &LocalProject, partial: &Path, rec: &PurgeRecord) -> bool {
    let rules = Rules::of(project);
    let user_rules = rules.scan_rules();
    let opts = ScanOptions {
        thresholds: scan::Thresholds::V1,
        single_file_bytes: rules.single_file_bytes,
        disabled_rules: &rules.disabled,
        user_rules: &user_rules,
        path_prefix_units: 0,
        stop_after_files: scan::WALK_STOP_FILES,
    };
    let expected_exclude = mirror::exclude_text(&opts);
    let before = verify_before_swap(&BeforeSwapInput {
        new_mirror: partial,
        purged_oids: &rec.purged_oids,
        allowed_shared_oids: &rec.allowed_shared_oids,
        expected_files: &rec.expected_files,
        expected_exclude: expected_exclude.as_bytes(),
        expected_config: ExpectedConfig::ForMirror(&project.mirror_path),
    })
    .await;
    if !before.report.all_compliant {
        return false;
    }
    if let Some(expected_sha) = &rec.new_main_sha { read_head_sha(partial).await.as_deref() == Some(expected_sha.as_str()) } else { true }
}

fn delete_dir_checked(dir: &Path, project_id: &str) -> io::Result<()> {
    #[cfg(test)]
    if super::run::hooks::is_fail_delete(project_id) {
        return Err(io::Error::new(io::ErrorKind::PermissionDenied, "test simulated delete failure"));
    }
    #[cfg(not(test))]
    let _ = project_id;
    match files::is_link(dir) {
        Ok(true) => return Err(io::Error::other("目标是符号链接，不跟随删除")),
        Err(e) => return Err(e),
        Ok(false) => {}
    }
    match fs::symlink_metadata(dir) {
        Err(e) if journal::is_absent(&e) => return Ok(()),
        Err(e) => return Err(e),
        Ok(_) => {}
    }
    cleanup::gone(dir, cleanup::delete)
}

fn is_under_worktrees(data_dir: &Path, candidate: &Path) -> bool {
    let wt_root = registry::normalize(&data_dir.join("worktrees"));
    let norm = registry::normalize(candidate);
    norm != wt_root && norm.starts_with(&wt_root)
}

fn is_recognized_temp_dir(candidate: &Path) -> bool {
    candidate.file_name().and_then(|n| n.to_str()).is_some_and(|name| RECOGNIZED_TEMP_PREFIXES.iter().any(|p| name.starts_with(p)))
}

async fn run_step11_post_swap_verify(base: &Path, mirror: &Path, rec: &PurgeRecord) -> Result<(), String> {
    let wt_dir = base.join(format!("{VERIFY_WT_PREFIX}{}", rec.token));
    if wt_dir.exists() {
        let _ = fs::remove_dir_all(&wt_dir);
    }
    if let Err(why) = mirror::add_detached_worktree(mirror, &wt_dir, "main").await {
        let _ = fs::remove_dir_all(&wt_dir);
        return Err(format!("无法建临时成员工作树做换后核对：{why}"));
    }
    let after = verify_after_swap(&AfterSwapInput {
        member_worktree: &wt_dir,
        old_commits: &rec.old_commits,
        purged_paths: &rec.purged_paths,
        purged_oids: &rec.purged_oids,
        allowed_shared_oids: &rec.allowed_shared_oids,
    })
    .await;
    if let Err(why) = mirror::remove_worktree(mirror, &wt_dir).await {
        logging::warn("LOCAL", "移除换后核对临时工作树失败", json!({ "wt": wt_dir.display().to_string(), "why": why.to_string() }));
    }
    let _ = fs::remove_dir_all(&wt_dir);
    let wt_meta = mirror.join(".git").join("worktrees");
    if wt_meta.is_dir() && fs::read_dir(&wt_meta).is_ok_and(|mut rd| rd.next().is_none()) {
        let _ = fs::remove_dir(&wt_meta);
    }
    if !after.all_compliant {
        let failed: Vec<String> = after
            .checks
            .iter()
            .filter(|c| !matches!(c.status, super::verify::CheckStatus::Compliant))
            .map(|c| format!("{}: {:?}", c.name, c.status))
            .collect();
        return Err(format!("换后核对未通过：{}", failed.join("；")));
    }
    Ok(())
}

/// Shared Steps 9–11 execution used by both `run.rs` and `recover.rs`.
pub(super) async fn execute_step_9_to_11(
    data_dir: &Path,
    db: &Db,
    project: &LocalProject,
    base: &Path,
    rec: &mut PurgeRecord,
    fire_cuts: bool,
) -> Result<TailOutcome, String> {
    #[cfg(test)]
    macro_rules! maybe_cut {
        ($point:expr) => {
            if fire_cuts && super::run::hooks::should_cut(&project.id, $point) {
                return Ok(TailOutcome::SimulatedCrash($point));
            }
        };
    }
    #[cfg(not(test))]
    macro_rules! maybe_cut {
        ($point:expr) => {
            let _ = fire_cuts;
        };
    }

    let new_sha = rec.new_main_sha.clone().ok_or_else(|| "缺少新提交号".to_string())?;
    let mirror = base.join(mirror::MIRROR_DIR);

    // Step 9: single DB transaction (idempotent), then write `Swapped`.
    maybe_cut!(super::run::hooks::CutPoint::BeforeStep(9));
    let proj_c = project.clone();
    let sha_c = new_sha.clone();
    let del_wb = rec.delete_writebacks.clone();
    let now_ms = util::now_ms();
    db.call(move |conn| {
        registry::commit_purge_tx(conn, &proj_c, &sha_c, &del_wb, now_ms).map_err(|e| crate::error::ApiError::internal(e.to_string()))?;
        Ok(())
    })
    .await
    .map_err(|e| format!("更新数据库记录失败：{}", e.message))?;
    rec.stage = PurgeStage::Swapped;
    rec.updated_at_ms = util::now_ms();
    write_record(base, rec)?;
    maybe_cut!(super::run::hooks::CutPoint::AfterStep(9));

    // Step 10: record deletion in `notes.rs` first ("先记没删干净再删"), then delete old artifacts.
    maybe_cut!(super::run::hooks::CutPoint::BeforeStep(10));
    let old_dir = rec.old_dir(base);
    let note_id = rec.note_id();
    if old_dir.exists() {
        let cleared = Cleared {
            id: note_id.clone(),
            path: old_dir.to_string_lossy().into_owned(),
            bytes: None,
            why: "清理旧历史时删除旧副本".to_string(),
            at: util::now_ms(),
            project: true,
            done: false,
        };
        let _ = notes::change(data_dir, |n| n.begin(cleared));
    }

    let mut remaining: Vec<PathBuf> = Vec::new();
    let mut seen_rem: BTreeSet<PathBuf> = BTreeSet::new();
    let mut record_rem = |p: PathBuf| {
        if seen_rem.insert(p.clone()) {
            remaining.push(p);
        }
    };

    // 10a. Old member worktrees (strictly under `<data>/worktrees/`).
    for wt in &rec.old_worktrees {
        let p = PathBuf::from(wt);
        if is_under_worktrees(data_dir, &p) && delete_dir_checked(&p, &project.id).is_err() {
            record_rem(p);
        }
    }
    // 10b. Recognizable temp dirs.
    for td in &rec.old_temp_dirs {
        let p = PathBuf::from(td);
        if is_recognized_temp_dir(&p) && delete_dir_checked(&p, &project.id).is_err() {
            record_rem(p);
        }
    }
    // 10c. Affected write-back history records (and their `replaced/<id>` if present).
    for wb_id in &rec.delete_writebacks {
        if !is_safe_single_name(wb_id) {
            continue;
        }
        let hist_path = base.join(HISTORY).join(wb_id);
        if delete_dir_checked(&hist_path, &project.id).is_err() {
            record_rem(hist_path);
        }
        let repl_path = base.join(REPLACED).join(wb_id);
        if repl_path.exists() && delete_dir_checked(&repl_path, &project.id).is_err() {
            record_rem(repl_path);
        }
    }
    // 10d. `mirror.old-<token>`.
    if delete_dir_checked(&old_dir, &project.id).is_err() {
        record_rem(old_dir.clone());
    } else {
        let _ = notes::change(data_dir, |n| n.finish(&note_id));
    }

    if !remaining.is_empty() {
        let message = swapped_old_remains_message(&remaining);
        return Ok(TailOutcome::SwappedOldRemains { new_sha, remaining, message });
    }
    maybe_cut!(super::run::hooks::CutPoint::AfterStep(10));

    // Step 11: post-swap verification via temp member worktree + confirm old artifacts absent.
    maybe_cut!(super::run::hooks::CutPoint::BeforeStep(11));
    if let Err(why) = run_step11_post_swap_verify(base, &mirror, rec).await {
        logging::warn("LOCAL", "换后核对未通过，暂不标记为完成", json!({ "project": project.id, "why": why }));
        let mut rem = vec![base.join(RECORD_FILE)];
        if old_dir.exists() {
            rem.push(old_dir);
        }
        return Ok(TailOutcome::SwappedOldRemains {
            new_sha,
            remaining: rem,
            message: format!("新的一份已在位，但换后核对未通过（{why}），暂不视为清完。"),
        });
    }
    rec.stage = PurgeStage::Done;
    rec.updated_at_ms = util::now_ms();
    write_record(base, rec)?;
    maybe_cut!(super::run::hooks::CutPoint::AfterStep(11));

    Ok(TailOutcome::Done { new_sha, message: done_message(rec.saved_to.as_deref()) })
}

/// Recovers any unfinished purge for `project` using on-disk directories and commit SHAs.
/// Caller holds the project lock (or runs during startup `settle::recover_all`).
pub async fn recover_project(data_dir: &Path, db: &Db, project: &LocalProject) -> Result<RecoverOutcome, String> {
    let Some(base) = files::base(data_dir, &project.id) else {
        return Ok(RecoverOutcome::Nothing);
    };
    let rec_path = base.join(RECORD_FILE);
    let mut rec = match read_record(&base, &project.id) {
        Ok(None) => return Ok(RecoverOutcome::Nothing),
        Ok(Some(r)) => r,
        Err(why) => {
            logging::warn("LOCAL", "清理记录读不懂，什么都没删", json!({ "project": project.id, "why": why }));
            return Ok(RecoverOutcome::UnreadableRecord { message: unreadable_message(&rec_path), record_path: rec_path });
        }
    };
    if rec.stage == PurgeStage::Done {
        return Ok(RecoverOutcome::AlreadyDone);
    }

    let area = Area::new(&base, &project.root_path).map_err(|e| e.to_string())?;
    let mirror = base.join(mirror::MIRROR_DIR);
    let partial = rec.partial_dir(&base);
    let old = rec.old_dir(&base);

    let has_mirror = mirror.join(".git").is_dir();
    let has_partial = partial.exists();
    let has_old = old.exists();
    let mirror_head = if has_mirror { read_head_sha(&mirror).await } else { None };

    match rec.stage {
        PurgeStage::Done => Ok(RecoverOutcome::AlreadyDone),
        PurgeStage::Building => {
            if !has_mirror || has_old {
                return Ok(RecoverOutcome::UnreadableRecord { message: unreadable_message(&rec_path), record_path: rec_path });
            }
            if has_partial {
                let _ = area.drop_staging(&partial);
            }
            remove_record(&base);
            Ok(RecoverOutcome::RolledBack { message: rolled_back_message() })
        }
        PurgeStage::Swapping => {
            let expected_new = rec.new_main_sha.as_deref().unwrap_or_default();
            // Case 1: New mirror is already in place (crashed after Step 8).
            if has_mirror && mirror_head.as_deref() == Some(expected_new) {
                return finish_tail(data_dir, db, project, &base, &mut rec).await;
            }
            // Case 2: Empty slot (crashed between Step 7 and Step 8): `mirror` absent, `mirror.old-<r>` present.
            if !has_mirror && has_old {
                if has_partial && verify_partial_for_recovery(project, &partial, &rec).await {
                    area.move_into_place(&partial, &mirror).map_err(|e| format!("恢复换上新副本失败：{e}"))?;
                    return finish_tail(data_dir, db, project, &base, &mut rec).await;
                }
                // Partial missing or failed re-verification: put old mirror back!
                area.move_into_place(&old, &mirror).map_err(|e| format!("恢复退回旧副本失败：{e}"))?;
                if has_partial {
                    let _ = area.drop_staging(&partial);
                }
                remove_record(&base);
                return Ok(RecoverOutcome::RolledBack { message: rolled_back_message() });
            }
            // Case 3: Old mirror still in place (crashed between Step 6 and Step 7).
            if has_mirror && mirror_head.as_deref() == Some(rec.old_main_sha.as_str()) && !has_old {
                if has_partial && verify_partial_for_recovery(project, &partial, &rec).await {
                    area.move_into_place(&mirror, &old).map_err(|e| format!("恢复挪开旧副本失败：{e}"))?;
                    if let Err(e) = area.move_into_place(&partial, &mirror) {
                        let _ = area.move_into_place(&old, &mirror);
                        return Err(format!("恢复换上新副本失败：{e}"));
                    }
                    return finish_tail(data_dir, db, project, &base, &mut rec).await;
                }
                if has_partial {
                    let _ = area.drop_staging(&partial);
                }
                remove_record(&base);
                return Ok(RecoverOutcome::RolledBack { message: rolled_back_message() });
            }
            // Contradictory disk state: delete nothing, report path.
            Ok(RecoverOutcome::UnreadableRecord { message: unreadable_message(&rec_path), record_path: rec_path })
        }
        PurgeStage::Swapped => {
            let expected_new = rec.new_main_sha.as_deref().unwrap_or_default();
            if !has_mirror || mirror_head.as_deref() != Some(expected_new) {
                return Ok(RecoverOutcome::UnreadableRecord { message: unreadable_message(&rec_path), record_path: rec_path });
            }
            finish_tail(data_dir, db, project, &base, &mut rec).await
        }
    }
}

async fn finish_tail(
    data_dir: &Path,
    db: &Db,
    project: &LocalProject,
    base: &Path,
    rec: &mut PurgeRecord,
) -> Result<RecoverOutcome, String> {
    match execute_step_9_to_11(data_dir, db, project, base, rec, false).await? {
        TailOutcome::Done { new_sha, message } => Ok(RecoverOutcome::Finished { new_sha, message }),
        TailOutcome::SwappedOldRemains { new_sha, remaining, message } => {
            Ok(RecoverOutcome::SwappedOldRemains { new_sha, remaining, message })
        }
        #[cfg(test)]
        TailOutcome::SimulatedCrash(_) => unreachable!("fire_cuts is false during recovery"),
    }
}
