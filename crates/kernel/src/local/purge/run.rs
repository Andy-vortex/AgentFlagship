//! Step-by-step mirror rebuild and atomic swap for `local::purge` (plan 5.1, 5.2, 5.4).
//!
//! User folder is strictly read-only at every step and always passes `recognize()` before reading.
//! Every write inside the project goes through `mirror::Area` or data-dir-bounded helpers (`purge.json`,
//! `<data>/local-saved/...`).

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use serde_json::Value;

use super::super::files;
use super::super::mirror::{self, Area, MirrorError};
use super::super::publish::{HISTORY, Place, REPLACED};
use super::super::recognize::{Meant, Stranger, recognize};
use super::super::registry::{self, LocalProject};
use super::super::rules::Rules;
use super::super::scan::{self, Admission, Native, ScanError, ScanOptions};
use super::super::settle;
use super::super::unmerged;
use super::super::volume;
use super::super::watch::Watch;
use super::super::work;
use super::plan::{PlanInput, PurgePlan, UnmergedItemKind, UserBackupKind, build_plan};
use super::recover::{
    PurgeRecord, PurgeStage, RecoverOutcome, TailOutcome, execute_step_9_to_11, has_unfinished, is_safe_single_name, recover_project,
    remove_record, write_record,
};
use super::verify::{BeforeSwapInput, ExpectedConfig, verify_before_swap};
use crate::server::Shared;
use crate::{repo, util};

const GIT_LIMIT: Duration = Duration::from_secs(60);
const RECOGNIZED_TEMP_PREFIXES: &[&str] = &["agentoffice-run-", "af-prepare-", "agentoffice-check-", "af-diff-", "agentflagship-review-"];

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum UnmergedChoice {
    #[default]
    Refuse,
    DiscardConfirmed,
    SaveThenDiscard {
        save_dir: Option<PathBuf>,
    },
}

#[derive(Debug, Clone, Default)]
pub struct PurgeOptions {
    pub expected_digest: Option<String>,
    pub unmerged_choice: UnmergedChoice,
    pub size_approval: Option<scan::UserApproval>,
    pub allow_unclear_plan: bool,
    pub extra_worktrees: Vec<PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PurgeOutcome {
    Done {
        new_sha: String,
        cleared_paths: Vec<String>,
        carried_over: Vec<String>,
        saved_to: Option<PathBuf>,
        pending_stage_plans: Vec<String>,
        message: String,
    },
    SwappedOldRemains {
        new_sha: String,
        remaining: Vec<PathBuf>,
        carried_over: Vec<String>,
        saved_to: Option<PathBuf>,
        pending_stage_plans: Vec<String>,
        message: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PurgeError {
    InUse {
        message: String,
    },
    HalfWritten {
        message: String,
    },
    UndecidedRuns {
        goals: Vec<String>,
        message: String,
    },
    UnmergedWork {
        message: String,
    },
    FolderMissing {
        path: PathBuf,
        message: String,
    },
    FolderChanged {
        message: String,
    },
    DiskFull {
        missing_bytes: u64,
        message: String,
    },
    NeedsApproval {
        files: u64,
        bytes: u64,
        message: String,
    },
    TooLarge {
        message: String,
    },
    PlanChanged {
        message: String,
    },
    PlanUnclear {
        message: String,
    },
    VerificationFailed {
        message: String,
    },
    Occupied {
        path: PathBuf,
        message: String,
    },
    Cancelled {
        message: String,
    },
    UnreadableRecord {
        record_path: PathBuf,
        message: String,
    },
    Internal {
        message: String,
    },
    #[cfg(test)]
    SimulatedCrash(hooks::CutPoint),
}

fn scan_options<'a>(data_dir: &Path, rules: &'a Rules, user_rules: &'a [String]) -> ScanOptions<'a> {
    ScanOptions {
        thresholds: scan::Thresholds::V1,
        single_file_bytes: rules.single_file_bytes,
        disabled_rules: &rules.disabled,
        user_rules,
        path_prefix_units: data_dir.to_string_lossy().encode_utf16().count() + 86,
        stop_after_files: scan::WALK_STOP_FILES,
    }
}

fn has_unmerged_or_backups(plan: &PurgePlan) -> bool {
    plan.unmerged.items.has_or_unclear()
        || plan.unmerged.worktrees.has_or_unclear()
        || plan.unmerged.mirror_findings.has_or_unclear()
        || plan.hiding.rescued_and_replaced.has_or_unclear()
}

/// Exports non-writable-back unmerged work and `rescued`/`replaced` backups to a directory outside
/// the user's folder, reads every file back to verify byte-for-byte, and renames off `-未完成`.
async fn save_unmerged_and_backups(
    data_dir: &Path,
    base: &Path,
    mirror: &Path,
    folder_name: &str,
    plan: &PurgePlan,
    custom_dir: Option<&Path>,
) -> Result<PathBuf, PurgeError> {
    let ts = chrono::Local::now().format("%Y%m%d-%H%M%S").to_string();
    let safe_name: String = folder_name.chars().map(|c| if c.is_alphanumeric() || matches!(c, '-' | '_') { c } else { '_' }).collect();
    let final_dir = match custom_dir {
        Some(dir) => dir.join(format!("{safe_name}-{ts}")),
        None => data_dir.join("local-saved").join(format!("{safe_name}-{ts}")),
    };
    let in_progress = PathBuf::from(format!("{}-未完成", final_dir.to_string_lossy()));
    fs::create_dir_all(&in_progress).map_err(|e| PurgeError::Internal { message: format!("无法建立另存目录：{e}") })?;

    // Paths that were historically in `main` (now deleted/ignored) are skipped when exporting
    // unmerged branches; new files created only on an unmerged branch ARE member work and exported.
    let main_purged_paths: BTreeSet<&str> = plan.hiding.main_history.items().iter().map(|e| e.path.as_str()).collect();
    let mut written_checks: Vec<(PathBuf, Vec<u8>)> = Vec::new();

    // 1. Export candidate branches (`git diff --raw` relative to main) skipping purged main paths.
    for item in plan.unmerged.items.items() {
        if item.kind != UnmergedItemKind::CandidateBranch || item.can_write_back {
            continue;
        }
        let branch_ref = format!("refs/heads/{}", item.label);
        let safe_branch: String = item.label.chars().map(|c| if c.is_alphanumeric() || matches!(c, '-' | '_') { c } else { '_' }).collect();
        let out_dir = in_progress.join(&safe_branch);
        let changes = mirror::out::changes(mirror, "refs/heads/main", &branch_ref)
            .await
            .map_err(|e| PurgeError::Internal { message: format!("读取未写回分支差异失败：{e}") })?;
        for rec in changes {
            if main_purged_paths.contains(rec.rel.as_str()) {
                continue;
            }
            let Some((_, blob)) = rec.after else { continue };
            let (size, bytes) = mirror::out::preview_blob(mirror, &blob, 50 * 1024 * 1024)
                .await
                .map_err(|e| PurgeError::Internal { message: format!("读取未写回文件内容失败：{e}") })?;
            if bytes.len() as u64 == size {
                let dest = rec.rel.split('/').fold(out_dir.clone(), |p, seg| p.join(seg));
                if let Some(parent) = dest.parent() {
                    fs::create_dir_all(parent).map_err(|e| PurgeError::Internal { message: format!("另存目录失败：{e}") })?;
                }
                fs::write(&dest, &bytes).map_err(|e| PurgeError::Internal { message: format!("另存写入失败：{e}") })?;
                written_checks.push((dest, bytes));
            }
        }
    }

    // 2. Export `rescued` and `replaced` backups.
    for backup in plan.hiding.rescued_and_replaced.items() {
        let src = match (backup.kind, &backup.record_id) {
            (UserBackupKind::Rescued, Some(rid)) if is_safe_single_name(rid) => {
                base.join(HISTORY).join(rid).join("rescued").join(&backup.rel_path)
            }
            (UserBackupKind::Replaced, _) => base.join(REPLACED).join(&backup.rel_path),
            _ => continue,
        };
        if let Ok(bytes) = fs::read(&src) {
            let sub = match backup.kind {
                UserBackupKind::Rescued => "rescued",
                UserBackupKind::Replaced => "replaced",
            };
            let dest = backup.rel_path.split('/').fold(in_progress.join(sub), |p, seg| p.join(seg));
            if let Some(parent) = dest.parent() {
                fs::create_dir_all(parent).map_err(|e| PurgeError::Internal { message: format!("另存备份目录失败：{e}") })?;
            }
            fs::write(&dest, &bytes).map_err(|e| PurgeError::Internal { message: format!("另存备份写入失败：{e}") })?;
            written_checks.push((dest, bytes));
        }
    }

    // Read every saved file back and verify byte-for-byte before renaming off `-未完成`.
    for (path, expected) in &written_checks {
        let actual = fs::read(path).map_err(|e| PurgeError::Internal { message: format!("另存读回核对失败：{e}") })?;
        if actual != *expected {
            return Err(PurgeError::Internal { message: format!("另存文件读回不一致：{}", path.display()) });
        }
    }
    fs::rename(&in_progress, &final_dir).map_err(|e| PurgeError::Internal { message: format!("完成另存目录改名失败：{e}") })?;
    Ok(final_dir)
}

fn find_recognizable_temp_dirs(project_id: &str, mirror: &Path) -> Vec<String> {
    let mut found = Vec::new();
    let mirror_git = registry::normalize(&mirror.join(".git"));
    let Ok(rd) = fs::read_dir(std::env::temp_dir()) else { return found };
    for entry in rd.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !RECOGNIZED_TEMP_PREFIXES.iter().any(|p| name.starts_with(p)) {
            continue;
        }
        let path = entry.path();
        if files::is_link(&path).unwrap_or(true) || !path.is_dir() {
            continue;
        }
        // Fast string pre-filter on `project_id` before calling `normalize` (`canonicalize`).
        if let Ok(gitfile) = fs::read_to_string(path.join(".git"))
            && let Some(target) = gitfile.trim().strip_prefix("gitdir:").map(str::trim)
            && target.contains(project_id)
        {
            let target_norm = registry::normalize(Path::new(target));
            if target_norm.starts_with(&mirror_git) {
                found.push(path.to_string_lossy().into_owned());
            }
        }
    }
    found.sort();
    found
}

fn collect_old_worktrees(data_dir: &Path, mirror: &Path) -> Vec<String> {
    let mut out = Vec::new();
    let wt_root = registry::normalize(&data_dir.join("worktrees"));
    let wt_meta = mirror.join(".git").join("worktrees");
    let Ok(rd) = fs::read_dir(&wt_meta) else { return out };
    for entry in rd.flatten() {
        if let Ok(text) = fs::read_to_string(entry.path().join("gitdir")) {
            let gitfile = entry.path().join(text.trim());
            if let Some(checkout) = gitfile.parent() {
                let norm = registry::normalize(checkout);
                if norm.starts_with(&wt_root) {
                    out.push(norm.to_string_lossy().into_owned());
                }
            }
        }
    }
    out.sort();
    out.dedup();
    out
}

async fn find_pending_stage_plans(state: &Shared, project: &LocalProject) -> Vec<String> {
    let root_norm = registry::normalize(&project.root_path);
    state
        .db
        .call(move |conn| {
            let mut goals = Vec::new();
            let sessions = repo::list_sessions(conn)?;
            for s in sessions {
                let ws = s["workspacePath"].as_str().unwrap_or_default();
                if ws.is_empty() || registry::normalize(Path::new(ws)) != root_norm {
                    continue;
                }
                let sid = s["id"].as_str().unwrap_or_default();
                for msg in repo::list_messages(conn, sid)? {
                    if msg["type"] == "PLAN_CARD"
                        && let Ok(plan) = serde_json::from_str::<Value>(msg["content"].as_str().unwrap_or_default())
                        && plan["status"] == "PENDING"
                        && plan.get("previousStageSha").and_then(Value::as_str).is_some_and(|s| !s.is_empty())
                    {
                        let goal = plan["originalGoal"].as_str().unwrap_or("分阶段计划").to_string();
                        goals.push(goal);
                    }
                }
            }
            Ok(goals)
        })
        .await
        .unwrap_or_default()
}

/// Executes LK3-2 purge (plan 5.1, 5.2, 5.4) for `project`.
pub async fn purge_project(
    state: &Shared,
    project: &LocalProject,
    options: PurgeOptions,
    cancel: &AtomicBool,
) -> Result<PurgeOutcome, PurgeError> {
    #[cfg(test)]
    macro_rules! cut {
        ($point:expr) => {
            if hooks::should_cut(&project.id, $point) {
                return Err(PurgeError::SimulatedCrash($point));
            }
        };
    }
    #[cfg(not(test))]
    macro_rules! cut {
        ($point:expr) => {};
    }

    // Step 1: Preconditions (5.1) + optional Step 1 save of unmerged work.
    cut!(hooks::CutPoint::BeforeStep(1));

    let base = files::base(&state.data_dir, &project.id).ok_or_else(|| PurgeError::Internal { message: "无效的项目编号".into() })?;

    // Acquire project lock + reader exclusivity (checks running runs, undecided runs, and active readers).
    let _turn = match work::claim(state, project, false).await {
        Ok(turn) => turn,
        Err(err) => {
            let goals = work::undecided(state, project).await.unwrap_or_default();
            if !goals.is_empty() {
                return Err(PurgeError::UndecidedRuns {
                    message: format!("还有未决定的轮次（{}），请先到恢复区写回、继续或结束。什么都没变。", goals.join("、")),
                    goals,
                });
            }
            return Err(PurgeError::InUse { message: format!("{}。什么都没变。", err.message) });
        }
    };

    // Recover any unfinished `purge.json` first; refuse if unreadable.
    if has_unfinished(&state.data_dir, &project.id).map_err(|m| PurgeError::Internal { message: m })? {
        match recover_project(&state.data_dir, &state.db, project).await {
            Ok(RecoverOutcome::UnreadableRecord { record_path, message }) => {
                return Err(PurgeError::UnreadableRecord { record_path, message });
            }
            Err(message) => return Err(PurgeError::Internal { message }),
            Ok(_) => {}
        }
    }

    // 5.1 #3: Settle any half-written write-back before touching anything.
    settle::before_sync(state, project).await.map_err(|message| PurgeError::HalfWritten { message })?;

    // 5.1 #6: Recognize user folder identity before reading user folder (hard requirement).
    let place = Place::new(&state.data_dir, project).map_err(|message| PurgeError::Internal { message })?;
    let recognized = match recognize(&state.db, &place, Meant::Registered).await {
        Ok(r) => r,
        Err(Stranger::Away) => {
            return Err(PurgeError::FolderMissing {
                path: project.root_path.clone(),
                message: format!("没找到你的文件夹：{}。把磁盘接上或把文件夹放回原处再试。什么都没变。", project.root_path.display()),
            });
        }
        Err(why @ (Stranger::Different | Stranger::Unknown)) => {
            return Err(PurgeError::FolderChanged { message: format!("{}。{}。什么都没变。", why.words(), why.way_out()) });
        }
    };

    let area = Area::new(&base, &project.root_path).map_err(|e| PurgeError::Internal { message: e.to_string() })?;
    let mirror = area.mirror();
    if !mirror.join(".git").is_dir() {
        return Err(PurgeError::Internal { message: "这个项目还没有内部副本，什么都没变。".into() });
    }

    // Read current rules & scan user folder (read-only).
    let rules = Rules::of(project);
    let user_rules = rules.scan_rules();
    let scan_opts = scan_options(&state.data_dir, &rules, &user_rules);
    if !recognized.holds(&project.root_path) {
        return Err(PurgeError::FolderChanged { message: "文件夹刚刚被换掉了，什么都没变。".into() });
    }
    let scan_report = scan::scan(&project.root_path, &scan_opts, &Native, cancel, &mut |_, _| {}).map_err(|e| match e {
        ScanError::Cancelled => PurgeError::Cancelled { message: "已取消，什么都没变。".into() },
        ScanError::NotADirectory | ScanError::NotAbsolute => PurgeError::FolderMissing {
            path: project.root_path.clone(),
            message: format!("没找到你的文件夹：{}。把磁盘接上或把文件夹放回原处再试。什么都没变。", project.root_path.display()),
        },
        other => PurgeError::Internal { message: other.to_string() },
    })?;

    // 5.1 #7: Size approval & disk space check.
    let approval = match options.size_approval.clone() {
        Some(a) => Some(a),
        None => {
            let p = project.clone();
            state
                .db
                .call(move |conn| Ok(registry::size_consent(conn, &p)?))
                .await
                .map_err(|e| PurgeError::Internal { message: e.message })?
        }
    };
    match scan::admit(&scan_report, approval.as_ref()) {
        Admission::Import => {}
        Admission::AskUser => {
            return Err(PurgeError::NeedsApproval {
                files: scan_report.total_files,
                bytes: scan_report.total_bytes,
                message: "这个文件夹较大，需要确认后才能继续。什么都没变。".into(),
            });
        }
        Admission::Refuse => {
            return Err(PurgeError::TooLarge { message: "这个文件夹太大，不能重建。什么都没变。".into() });
        }
    }
    let vol = volume::look(&project.root_path, &state.data_dir);
    #[cfg(test)]
    let extra_bytes = hooks::extra_needed_bytes(&project.id);
    #[cfg(not(test))]
    let extra_bytes = 0u64;
    if let Some(free) = vol.free_bytes {
        let needed = volume::needed_bytes(scan_report.total_bytes).saturating_add(extra_bytes);
        if free < needed {
            let missing = needed - free;
            return Err(PurgeError::DiskFull {
                missing_bytes: missing,
                message: format!("磁盘放不下新的一份：还差 {missing} 字节。什么都没变。"),
            });
        }
    } else if extra_bytes > 0 {
        return Err(PurgeError::DiskFull {
            missing_bytes: extra_bytes,
            message: format!("磁盘放不下新的一份：还差 {extra_bytes} 字节。什么都没变。"),
        });
    }

    // 5.1 #5: Build read-only inventory plan.
    let plan = build_plan(&PlanInput {
        project_id: &project.id,
        user_root: &project.root_path,
        project_data_dir: &base,
        mirror_path: &mirror,
        rules: &rules,
        scan: &scan_report,
        undecided_runs: &[],
        extra_worktrees: &options.extra_worktrees,
    })
    .await;

    if let Some(expected) = &options.expected_digest
        && expected != &plan.digest
    {
        return Err(PurgeError::PlanChanged { message: "清理清单已变化，请重新查看后再确认。什么都没变。".into() });
    }
    if plan.has_unclear() && !options.allow_unclear_plan {
        return Err(PurgeError::PlanUnclear {
            message: "部分旧内容或工作树无法确认，已停止清理。什么都没变。".into()
        });
    }

    // Handle unmerged work & rescued/replaced backups according to user choice parameter.
    let mut saved_to: Option<PathBuf> = None;
    if has_unmerged_or_backups(&plan) {
        match &options.unmerged_choice {
            UnmergedChoice::Refuse => {
                return Err(PurgeError::UnmergedWork {
                    message: "还有没写回的成果或你的版本备份，请先决定另存或不要了。什么都没变。".into(),
                });
            }
            UnmergedChoice::DiscardConfirmed => {}
            UnmergedChoice::SaveThenDiscard { save_dir } => {
                let folder_name = project.root_path.file_name().and_then(|n| n.to_str()).unwrap_or("project");
                let dir = save_unmerged_and_backups(&state.data_dir, &base, &mirror, folder_name, &plan, save_dir.as_deref()).await?;
                saved_to = Some(dir);
            }
        }
    }

    // 5.1 #8: Pending next-stage plans (non-blocking, returned in outcome).
    let pending_stage_plans = find_pending_stage_plans(state, project).await;
    cut!(hooks::CutPoint::AfterStep(1));

    // Step 2: Write `purge.json` (`building`).
    cut!(hooks::CutPoint::BeforeStep(2));
    let old_main_sha = unmerged::ask(&mirror.join(".git"), &["rev-parse", "--verify", "refs/heads/main^{commit}"])
        .await
        .map_err(|e| PurgeError::Internal { message: format!("无法读取旧副本主提交：{}", e.detail()) })?
        .trim()
        .to_string();

    let mut purged_oids_set = BTreeSet::new();
    let mut allowed_shared_oids: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut purged_paths = Vec::new();
    for t in plan.targets.items() {
        purged_paths.push(t.path.clone());
        for oid in &t.blob_oids {
            purged_oids_set.insert(oid.clone());
        }
        for sc in &t.shared_content {
            allowed_shared_oids.insert(sc.blob_oid.clone(), sc.still_included_at.clone());
        }
    }
    for extra in &plan.extra_purge_oids {
        purged_oids_set.insert(extra.clone());
    }
    for old_c in &plan.old_commits {
        purged_oids_set.insert(old_c.clone());
    }

    let delete_writebacks: Vec<String> = plan.lost_undos.items().iter().map(|u| u.record_id.clone()).collect();
    let mut old_worktrees = collect_old_worktrees(&state.data_dir, &mirror);
    for extra in &options.extra_worktrees {
        let s = registry::normalize(extra).to_string_lossy().into_owned();
        if !old_worktrees.contains(&s) {
            old_worktrees.push(s);
        }
    }
    let old_temp_dirs = find_recognizable_temp_dirs(&project.id, &mirror);
    let now_ms = util::now_ms();
    let token = util::uuid_prefix(8);
    let mut rec = PurgeRecord {
        version: 1,
        project_id: project.id.clone(),
        stage: PurgeStage::Building,
        token,
        old_main_sha,
        new_main_sha: None,
        purged_oids: purged_oids_set.into_iter().collect(),
        purged_paths: purged_paths.clone(),
        old_commits: plan.old_commits.clone(),
        allowed_shared_oids,
        expected_files: Vec::new(),
        delete_writebacks,
        old_worktrees,
        old_temp_dirs,
        carried_over: Vec::new(),
        saved_to: saved_to.as_ref().map(|p| p.to_string_lossy().into_owned()),
        cleared_paths: purged_paths,
        started_at_ms: now_ms,
        updated_at_ms: now_ms,
    };
    write_record(&base, &rec).map_err(|message| PurgeError::Internal { message })?;
    cut!(hooks::CutPoint::AfterStep(2));

    let partial_dir = rec.partial_dir(&base);
    let old_dir = rec.old_dir(&base);
    let cleanup_pre_swap = |area: &Area, partial: &Path, base: &Path| {
        let _ = area.drop_staging(partial);
        remove_record(base);
    };

    // Step 3: Build `mirror.partial-<r>` from user folder (read-only) with empty template.
    cut!(hooks::CutPoint::BeforeStep(3));
    if cancel.load(Ordering::Relaxed) {
        cleanup_pre_swap(&area, &partial_dir, &base);
        return Err(PurgeError::Cancelled { message: "已取消，什么都没变。".into() });
    }
    if !recognized.holds(&project.root_path) {
        cleanup_pre_swap(&area, &partial_dir, &base);
        return Err(PurgeError::FolderChanged { message: "文件夹刚刚被换掉了，什么都没变。".into() });
    }
    let built = match mirror::build_for_purge(
        &area,
        &partial_dir,
        &mirror,
        &scan_opts,
        &Native,
        approval.as_ref(),
        cancel,
        &mut |_, _, _| {},
    )
    .await
    {
        Ok(b) => b,
        Err(MirrorError::Cancelled) => {
            cleanup_pre_swap(&area, &partial_dir, &base);
            return Err(PurgeError::Cancelled { message: "已取消，什么都没变。".into() });
        }
        Err(e) => {
            cleanup_pre_swap(&area, &partial_dir, &base);
            return Err(PurgeError::Internal { message: format!("重建新副本失败：{e}") });
        }
    };
    #[cfg(test)]
    hooks::run_after_step3_mutate(&project.id, &partial_dir);
    cut!(hooks::CutPoint::AfterStep(3));

    // Step 4: Verify new repository before swap (5.4 first table + 12-30 byte-for-byte checks).
    cut!(hooks::CutPoint::BeforeStep(4));
    let before = verify_before_swap(&BeforeSwapInput {
        new_mirror: &partial_dir,
        purged_oids: &rec.purged_oids,
        allowed_shared_oids: &rec.allowed_shared_oids,
        expected_files: &built.expected_files,
        expected_exclude: &built.exclude_bytes,
        expected_config: ExpectedConfig::Exact(&built.config_bytes),
    })
    .await;
    if !before.report.all_compliant {
        cleanup_pre_swap(&area, &partial_dir, &base);
        return Err(PurgeError::VerificationFailed {
            message: "新存的一份核对不过，没有换上。什么都没变，旧内容仍然读得到。".into()
        });
    }
    cut!(hooks::CutPoint::AfterStep(4));

    // Step 5: Re-check inside lock (5.1 #4 undecided runs and #5 unmerged work).
    cut!(hooks::CutPoint::BeforeStep(5));
    #[cfg(test)]
    hooks::run_before_step5(&project.id);
    if cancel.load(Ordering::Relaxed) {
        cleanup_pre_swap(&area, &partial_dir, &base);
        return Err(PurgeError::Cancelled { message: "已取消，什么都没变。".into() });
    }
    let goals = work::undecided(state, project).await.map_err(|message| PurgeError::Internal { message })?;
    if !goals.is_empty() {
        cleanup_pre_swap(&area, &partial_dir, &base);
        return Err(PurgeError::UndecidedRuns {
            message: format!("还有未决定的轮次（{}），请先到恢复区写回、继续或结束。什么都没变。", goals.join("、")),
            goals,
        });
    }
    if matches!(options.unmerged_choice, UnmergedChoice::Refuse) {
        let looked = unmerged::look(&mirror, &Watch::alone()).await;
        let refs_out = unmerged::ask(&mirror.join(".git"), &["for-each-ref", "--format=%(refname)"]).await;
        let extra_ref = match refs_out {
            Ok(out) => out.lines().filter(|l| !l.is_empty()).any(|r| r != "refs/heads/main"),
            Err(why) => {
                cleanup_pre_swap(&area, &partial_dir, &base);
                return Err(PurgeError::Internal { message: format!("切换前复查分支失败：{}", why.detail()) });
            }
        };
        if !looked.found.is_empty() || extra_ref {
            cleanup_pre_swap(&area, &partial_dir, &base);
            return Err(PurgeError::UnmergedWork {
                message: "切换前复查发现新的未写回成果，没有换上。什么都没变。".into()
            });
        }
    }
    cut!(hooks::CutPoint::AfterStep(5));

    // Step 6: Write `purge.json` (`swapping`). From here on only move forward!
    cut!(hooks::CutPoint::BeforeStep(6));
    rec.stage = PurgeStage::Swapping;
    rec.new_main_sha = Some(built.head.clone());
    rec.expected_files = built.expected_files.clone();
    rec.carried_over = built.carried_over.clone();
    rec.updated_at_ms = util::now_ms();
    write_record(&base, &rec).map_err(|message| PurgeError::Internal { message })?;
    cut!(hooks::CutPoint::AfterStep(6));

    // Step 7: Rename `mirror` -> `mirror.old-<r>`.
    cut!(hooks::CutPoint::BeforeStep(7));
    #[cfg(test)]
    let fail7 = hooks::take_fail_rename(&project.id, 7);
    #[cfg(not(test))]
    let fail7 = false;
    if fail7 || area.move_into_place(&mirror, &old_dir).is_err() {
        cleanup_pre_swap(&area, &partial_dir, &base);
        return Err(PurgeError::Occupied {
            path: mirror.clone(),
            message: format!("有别的程序正开着本软件存的那一份，换不了：{}。关掉它再试。什么都没变。", mirror.display()),
        });
    }
    cut!(hooks::CutPoint::AfterStep(7));

    // Step 8: Rename `mirror.partial-<r>` -> `mirror`.
    cut!(hooks::CutPoint::BeforeStep(8));
    #[cfg(test)]
    let fail8 = hooks::take_fail_rename(&project.id, 8);
    #[cfg(not(test))]
    let fail8 = false;
    if fail8 || area.move_into_place(&partial_dir, &mirror).is_err() {
        // Attempt rollback: put `mirror.old-<r>` back into `mirror`.
        if area.move_into_place(&old_dir, &mirror).is_ok() {
            cleanup_pre_swap(&area, &partial_dir, &base);
        }
        return Err(PurgeError::Occupied {
            path: mirror.clone(),
            message: format!("有别的程序正开着本软件存的那一份，换不了：{}。关掉它再试。", mirror.display()),
        });
    }
    cut!(hooks::CutPoint::AfterStep(8));

    // Steps 9–11: DB transaction, delete old artifacts, post-swap verification.
    let _ = GIT_LIMIT;
    match execute_step_9_to_11(&state.data_dir, &state.db, project, &base, &mut rec, true)
        .await
        .map_err(|message| PurgeError::Internal { message })?
    {
        TailOutcome::Done { new_sha, message } => Ok(PurgeOutcome::Done {
            new_sha,
            cleared_paths: rec.cleared_paths,
            carried_over: rec.carried_over,
            saved_to,
            pending_stage_plans,
            message,
        }),
        TailOutcome::SwappedOldRemains { new_sha, remaining, message } => Ok(PurgeOutcome::SwappedOldRemains {
            new_sha,
            remaining,
            carried_over: rec.carried_over,
            saved_to,
            pending_stage_plans,
            message,
        }),
        #[cfg(test)]
        TailOutcome::SimulatedCrash(point) => Err(PurgeError::SimulatedCrash(point)),
    }
}

#[cfg(test)]
pub mod hooks {
    use std::collections::HashMap;
    use std::path::PathBuf;
    use std::sync::{LazyLock, Mutex};

    #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
    pub enum CutPoint {
        BeforeStep(u8),
        AfterStep(u8),
    }

    type HookFn = Box<dyn FnOnce() + Send>;
    type PathHookFn = Box<dyn FnOnce(&PathBuf) + Send>;

    static CUTS: LazyLock<Mutex<HashMap<String, CutPoint>>> = LazyLock::new(Mutex::default);
    static FAIL_RENAME: LazyLock<Mutex<HashMap<String, u8>>> = LazyLock::new(Mutex::default);
    static FAIL_DELETE: LazyLock<Mutex<HashMap<String, bool>>> = LazyLock::new(Mutex::default);
    static EXTRA_NEEDED_BYTES: LazyLock<Mutex<HashMap<String, u64>>> = LazyLock::new(Mutex::default);
    static BEFORE_STEP5: LazyLock<Mutex<HashMap<String, HookFn>>> = LazyLock::new(Mutex::default);
    static AFTER_STEP3_MUTATE: LazyLock<Mutex<HashMap<String, PathHookFn>>> = LazyLock::new(Mutex::default);

    pub fn arm_cut(project_id: &str, point: CutPoint) {
        CUTS.lock().unwrap().insert(project_id.to_string(), point);
    }

    pub fn clear_all(project_id: &str) {
        CUTS.lock().unwrap().remove(project_id);
        FAIL_RENAME.lock().unwrap().remove(project_id);
        FAIL_DELETE.lock().unwrap().remove(project_id);
        EXTRA_NEEDED_BYTES.lock().unwrap().remove(project_id);
        BEFORE_STEP5.lock().unwrap().remove(project_id);
        AFTER_STEP3_MUTATE.lock().unwrap().remove(project_id);
    }

    pub fn should_cut(project_id: &str, point: CutPoint) -> bool {
        let mut map = CUTS.lock().unwrap();
        if map.get(project_id) == Some(&point) {
            map.remove(project_id);
            return true;
        }
        false
    }

    pub fn arm_fail_rename(project_id: &str, step: u8) {
        FAIL_RENAME.lock().unwrap().insert(project_id.to_string(), step);
    }

    pub fn take_fail_rename(project_id: &str, step: u8) -> bool {
        let mut map = FAIL_RENAME.lock().unwrap();
        if map.get(project_id) == Some(&step) {
            map.remove(project_id);
            return true;
        }
        false
    }

    pub fn arm_fail_delete(project_id: &str) {
        FAIL_DELETE.lock().unwrap().insert(project_id.to_string(), true);
    }

    pub fn clear_fail_delete(project_id: &str) {
        FAIL_DELETE.lock().unwrap().remove(project_id);
    }

    pub fn is_fail_delete(project_id: &str) -> bool {
        FAIL_DELETE.lock().unwrap().get(project_id).copied().unwrap_or(false)
    }

    pub fn arm_extra_needed_bytes(project_id: &str, bytes: u64) {
        EXTRA_NEEDED_BYTES.lock().unwrap().insert(project_id.to_string(), bytes);
    }

    pub fn extra_needed_bytes(project_id: &str) -> u64 {
        EXTRA_NEEDED_BYTES.lock().unwrap().get(project_id).copied().unwrap_or(0)
    }

    pub fn arm_before_step5(project_id: &str, f: impl FnOnce() + Send + 'static) {
        BEFORE_STEP5.lock().unwrap().insert(project_id.to_string(), Box::new(f));
    }

    pub fn run_before_step5(project_id: &str) {
        if let Some(f) = BEFORE_STEP5.lock().unwrap().remove(project_id) {
            f();
        }
    }

    pub fn arm_after_step3_mutate(project_id: &str, f: impl FnOnce(&PathBuf) + Send + 'static) {
        AFTER_STEP3_MUTATE.lock().unwrap().insert(project_id.to_string(), Box::new(f));
    }

    pub fn run_after_step3_mutate(project_id: &str, staging: &PathBuf) {
        if let Some(f) = AFTER_STEP3_MUTATE.lock().unwrap().remove(project_id) {
            f(staging);
        }
    }
}
