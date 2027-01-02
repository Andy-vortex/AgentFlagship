//! Real-git tests for `local::purge::run` (LK3-2: plan 5.1, 5.2, 5.4, plus 12-30 rules).

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::time::UNIX_EPOCH;

use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::plan::{PlanInput, build_plan};
use super::recover::{PurgeStage, RECORD_FILE};
use super::run::{PurgeError, PurgeOptions, PurgeOutcome, UnmergedChoice, hooks, purge_project};
use super::verify::{AfterSwapInput, verify_after_swap};
use crate::local::journal::{Direction, Journal, JournalOp, JournalState, OpKind, OpStatus, Phase, Traits};
use crate::local::registry::{self, LocalProject};
use crate::local::routes::tests::world;
use crate::local::rules::Rules;
use crate::local::scan::{self, Native, ScanOptions};
use crate::local::work;
use crate::util;
use crate::worktree;

fn put(root: &Path, rel: &str, bytes: &[u8]) -> PathBuf {
    let full = rel.split('/').fold(root.to_path_buf(), |p, part| p.join(part));
    if let Some(parent) = full.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(&full, bytes).unwrap();
    full
}

async fn git_ok(cwd: &Path, args: &[&str]) -> String {
    let out = worktree::git_with_env(
        cwd,
        args,
        std::time::Duration::from_secs(30),
        &[
            ("GIT_AUTHOR_NAME", "Test"),
            ("GIT_AUTHOR_EMAIL", "test@example.invalid"),
            ("GIT_COMMITTER_NAME", "Test"),
            ("GIT_COMMITTER_EMAIL", "test@example.invalid"),
            ("LC_ALL", "C"),
        ],
    )
    .await;
    assert!(out.ok, "git {args:?} in {} failed: stderr={}", cwd.display(), out.stderr);
    out.stdout
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct FileSnap {
    is_dir: bool,
    size: u64,
    mtime_nanos: u128,
    sha256: Option<String>,
}

fn snapshot_tree(root: &Path) -> BTreeMap<String, FileSnap> {
    let mut map = BTreeMap::new();
    let mut stack = vec![(root.to_path_buf(), String::new())];
    while let Some((cur, prefix)) = stack.pop() {
        let mut entries: Vec<_> = fs::read_dir(&cur).unwrap().map(|e| e.unwrap()).collect();
        entries.sort_by_key(|e| e.file_name());
        for entry in entries {
            let name = entry.file_name().to_string_lossy().into_owned();
            let rel = if prefix.is_empty() { name } else { format!("{prefix}/{name}") };
            let path = entry.path();
            let meta = fs::symlink_metadata(&path).unwrap();
            let mtime_nanos = meta.modified().unwrap().duration_since(UNIX_EPOCH).unwrap_or_default().as_nanos();
            if meta.is_dir() {
                map.insert(rel.clone(), FileSnap { is_dir: true, size: 0, mtime_nanos, sha256: None });
                stack.push((path, rel));
            } else {
                let bytes = fs::read(&path).unwrap();
                let digest = util::hex(&Sha256::digest(&bytes));
                map.insert(rel, FileSnap { is_dir: false, size: meta.len(), mtime_nanos, sha256: Some(digest) });
            }
        }
    }
    map
}

async fn load_project(state: &crate::server::Shared, id: &str) -> LocalProject {
    let id = id.to_string();
    state.db.call(move |conn| Ok(registry::get(conn, &id)?)).await.unwrap().unwrap()
}

fn make_journal(root: &Path, id: &str, path: &str, hash: &str) -> Journal {
    Journal {
        version: 1,
        id: id.into(),
        root: root.to_path_buf(),
        root_identity: None,
        algo: "sha1".into(),
        state: JournalState::Applied,
        created_at_ms: 1_700_000_000_000,
        planned_dirs: vec![],
        created_dirs: vec![],
        probes: vec![],
        ops: vec![JournalOp {
            path: path.into(),
            kind: OpKind::Modify,
            old_hash: Some(hash.into()),
            new_hash: Some(hash.into()),
            old_mode: Some(0o100644),
            new_mode: Some(0o100644),
            tmp: String::new(),
            old: String::new(),
            rtmp: String::new(),
            pre: Some("pre/0".into()),
            post: Some("new/0".into()),
            replaced: false,
            status: OpStatus::Done,
            phase: Phase::M7,
            dir: Direction::Forward,
            rescued: vec![],
            by_rename: false,
            mark: None,
            left: vec![],
            away: Default::default(),
            end: None,
            traits: Traits::default(),
        }],
        outcome: Some("applied".into()),
    }
}

/// Source guard: no non-test file under `local/purge/` may write, rename, or remove anything in the
/// user's folder (`root_path` / `user_root`), nor call `writeback::` or `publish::write_back`.
#[test]
fn purge_never_writes_user_folder_source_guard() {
    let sources = [
        ("mod.rs", include_str!("mod.rs")),
        ("git_dir.rs", include_str!("git_dir.rs")),
        ("keep.rs", include_str!("keep.rs")),
        ("plan.rs", include_str!("plan.rs")),
        ("scan_places.rs", include_str!("scan_places.rs")),
        ("verify.rs", include_str!("verify.rs")),
        ("run.rs", include_str!("run.rs")),
        ("recover.rs", include_str!("recover.rs")),
    ];
    let write_apis = [
        "fs::write(",
        "fs::create_dir",
        "fs::remove_file(",
        "fs::remove_dir",
        "fs::rename(",
        "fs::copy(",
        "fs::hard_link(",
        "fs::set_permissions(",
        "File::create",
        "OpenOptions",
    ];
    let user_folder_tokens = ["root_path", "user_root"];

    for (name, src) in sources {
        // Strip `#[cfg(test)]` trailing blocks if any.
        let prod = src.split("#[cfg(test)]").next().unwrap_or(src);
        for banned in ["writeback::Writer", "writeback::apply", "writeback::undo", "publish::write_back", "undo::"] {
            assert!(!prod.contains(banned), "{name}: forbidden user-folder mutator reference {banned}");
        }
        // In every line (and its immediate 2-line window) containing a filesystem write API,
        // `root_path` / `user_root` must never appear.
        let lines: Vec<&str> = prod.lines().collect();
        for (idx, line) in lines.iter().enumerate() {
            let trimmed = line.trim();
            if trimmed.starts_with("//") {
                continue;
            }
            if write_apis.iter().any(|api| line.contains(api)) {
                let start = idx.saturating_sub(1);
                let end = (idx + 2).min(lines.len());
                let window = lines[start..end].join("\n");
                for tok in user_folder_tokens {
                    assert!(!window.contains(tok), "{name}:{}: write API near user folder token `{tok}`:\n{window}", idx + 1);
                }
            }
        }
    }
}

/// End-to-end LK3-2 purge: rebuilds with empty template, verifies byte-for-byte `config` and
/// `info/exclude`, swaps atomically, updates DB transactionally (last_sync_sha, local_sync_commits,
/// clears code index / blueprints / context_packs, marks purged undo runs), deletes old mirror and
/// affected write-back history, preserves unaffected write-back history, and leaves user folder
/// 100% untouched.
#[tokio::test(flavor = "multi_thread")]
async fn end_to_end_purge_clears_old_content_and_preserves_user_folder() {
    let mut w = world("lk32-e2e").await;
    let user = util::test_dir("lk32-e2e-user");
    put(&user, "keep.txt", b"keep-v1\n");
    put(&user, "old-notes.txt", b"top-secret-key-123\n");
    put(&user, "私人/秘密.txt", "中文秘密\n".as_bytes());

    let imported = w.import(&user, Value::Null).await;
    let id = imported["id"].as_str().unwrap().to_string();
    let base = w.data.join("local").join(&id);
    let mirror = base.join("mirror");
    let old_sha = git_ok(&mirror, &["rev-parse", "HEAD"]).await.trim().to_string();
    let secret_blob = git_ok(&mirror, &["rev-parse", "HEAD:old-notes.txt"]).await.trim().to_string();

    // Add ignore rules directly and sync synchronously so `old-notes.txt` and `私人/` remain only in old mirror history.
    let id_rules = id.clone();
    w.state
        .db
        .call(move |conn| {
            registry::set_rules(conn, &id_rules, &["old-notes.txt".into(), "私人/".into()], &json!({}))?;
            Ok(())
        })
        .await
        .unwrap();
    let project = load_project(&w.state, &id).await;
    let synced = crate::local::jobs::operate(&w.state, &project, &AtomicBool::new(false), None, &Native, &mut |_, _, _| {}).await.unwrap();
    let (id_sync, head_sync, comm_sync) = (id.clone(), synced.head.clone(), synced.committed);
    w.state
        .db
        .call(move |conn| {
            let tx = conn.transaction()?;
            registry::record_outcome(&tx, &id_sync, &head_sync, comm_sync, util::now_ms())
                .map_err(|e| crate::error::ApiError::internal(e.to_string()))?;
            Ok(tx.commit()?)
        })
        .await
        .unwrap();

    let project = load_project(&w.state, &id).await;

    // Seed DB rows that Step 9 must clear/update: repo_files, project_blueprints, context_packs,
    // and two managed_runs (wb-secret touching old-notes.txt, wb-keep touching keep.txt).
    let mirror_str = project.mirror_path.to_string_lossy().into_owned();
    let wb_secret_dir = base.join("history/wb-secret");
    let wb_keep_dir = base.join("history/wb-keep");
    fs::create_dir_all(wb_secret_dir.join("pre")).unwrap();
    fs::write(wb_secret_dir.join("pre/0"), b"top-secret-key-123\n").unwrap();
    crate::local::journal::write(&wb_secret_dir, &make_journal(&user, "wb-secret", "old-notes.txt", &secret_blob)).unwrap();
    fs::create_dir_all(wb_keep_dir.join("pre")).unwrap();
    fs::write(wb_keep_dir.join("pre/0"), b"keep-v0\n").unwrap();
    crate::local::journal::write(&wb_keep_dir, &make_journal(&user, "wb-keep", "keep.txt", &"1".repeat(40))).unwrap();

    let ms = mirror_str.clone();
    w.state
        .db
        .call(move |conn| {
            conn.execute(
                "INSERT INTO repo_files (id, workspace_path, rel_path, language, size_bytes, line_count, mtime_ms, content_hash, indexed_at) \
                 VALUES ('rf1', ?, 'secret.txt', 'text', 10, 1, 1, 'h', 1)",
                [&ms],
            )?;
            conn.execute(
                "INSERT INTO project_blueprints (workspace_path, blueprint_markdown, updated_at) VALUES (?, 'bp', 1)",
                [&ms],
            )?;
            conn.execute(
                "INSERT INTO context_packs (id, session_id, workspace_path, task_title, pack_text, created_at) \
                 VALUES ('cp1', 's1', ?, 't', 'secret', 1)",
                [&ms],
            )?;
            let run_secret = json!({
                "runId": "run-secret",
                "sessionId": "s1",
                "threadIds": [],
                "targetKind": work::LOCAL_FOLDER,
                "workspace": ms,
                "writeBack": { "id": "wb-secret", "state": "written" }
            });
            let run_keep = json!({
                "runId": "run-keep",
                "sessionId": "s1",
                "threadIds": [],
                "targetKind": work::LOCAL_FOLDER,
                "workspace": ms,
                "writeBack": { "id": "wb-keep", "state": "written" }
            });
            crate::orchestrator::runs::save_run(conn, "run-secret", &run_secret)?;
            crate::orchestrator::runs::save_run(conn, "run-keep", &run_keep)?;
            Ok(())
        })
        .await
        .unwrap();

    let user_before = snapshot_tree(&user);
    let outcome = purge_project(&w.state, &project, PurgeOptions::default(), &AtomicBool::new(false)).await.unwrap();
    let user_after = snapshot_tree(&user);
    assert_eq!(user_before, user_after, "user folder must not be modified at all");

    let new_sha = match outcome {
        PurgeOutcome::Done { new_sha, cleared_paths, message, .. } => {
            assert!(message.contains("旧内容已经清掉"), "unexpected message: {message}");
            assert!(cleared_paths.iter().any(|p| p == "old-notes.txt"), "cleared_paths: {cleared_paths:?}");
            new_sha
        }
        other => panic!("expected Done, got {other:?}"),
    };
    assert_ne!(new_sha, old_sha);

    // New mirror uses empty template (no description, no hooks/).
    assert!(!mirror.join(".git/description").exists());
    assert!(!mirror.join(".git/hooks").exists());
    assert_eq!(git_ok(&mirror, &["rev-list", "--count", "--all"]).await.trim(), "1");

    // No mirror.old-* or mirror.partial-* left behind.
    for entry in fs::read_dir(&base).unwrap().flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        assert!(!name.starts_with("mirror.old-") && !name.starts_with("mirror.partial-"), "leftover dir: {name}");
    }

    // purge.json is Done.
    let rec: super::recover::PurgeRecord = serde_json::from_slice(&fs::read(base.join(RECORD_FILE)).unwrap()).unwrap();
    assert_eq!(rec.stage, PurgeStage::Done);

    // Member worktree cannot read old secret or old commit.
    let wt = util::test_dir("lk32-e2e-wt");
    git_ok(&mirror, &["worktree", "add", "--detach", &wt.to_string_lossy(), "main"]).await;
    let after = verify_after_swap(&AfterSwapInput {
        member_worktree: &wt,
        old_commits: std::slice::from_ref(&old_sha),
        purged_paths: &["old-notes.txt".into(), "私人/秘密.txt".into()],
        purged_oids: &[secret_blob],
        allowed_shared_oids: &BTreeMap::new(),
    })
    .await;
    assert!(after.all_compliant, "post-swap verification failed: {after:?}");
    let _ = git_ok(&mirror, &["worktree", "remove", "--force", &wt.to_string_lossy()]).await;

    // DB transaction checks: last_sync_sha, local_sync_commits, cleared index/blueprint/packs,
    // marked wb-secret, preserved wb-keep.
    let updated = load_project(&w.state, &id).await;
    assert_eq!(updated.last_sync_sha.as_deref(), Some(new_sha.as_str()));
    assert!(!wb_secret_dir.exists(), "affected write-back history must be deleted");
    assert!(wb_keep_dir.exists(), "unaffected write-back history must stay");

    let (id_c, ms_c, new_sha_c, old_sha_c) = (id.clone(), mirror_str.clone(), new_sha.clone(), old_sha.clone());
    w.state
        .db
        .call(move |conn| {
            assert!(registry::all_syncs(conn, &id_c, &[new_sha_c])?);
            assert!(!registry::all_syncs(conn, &id_c, &[old_sha_c])?);
            let rf: i64 = conn.query_row("SELECT COUNT(*) FROM repo_files WHERE workspace_path = ?", [&ms_c], |r| r.get(0))?;
            let bp: i64 = conn.query_row("SELECT COUNT(*) FROM project_blueprints WHERE workspace_path = ?", [&ms_c], |r| r.get(0))?;
            let cp: i64 = conn.query_row("SELECT COUNT(*) FROM context_packs WHERE workspace_path = ?", [&ms_c], |r| r.get(0))?;
            assert_eq!((rf, bp, cp), (0, 0, 0));
            let rs = crate::orchestrator::runs::get_run(conn, "run-secret")?.unwrap();
            let rk = crate::orchestrator::runs::get_run(conn, "run-keep")?.unwrap();
            assert!(rs["writeBack"]["undoPurgedAt"].is_i64(), "run-secret must be marked undoPurgedAt: {rs}");
            assert!(rk["writeBack"].get("undoPurgedAt").is_none(), "run-keep must not be marked: {rk}");
            Ok(())
        })
        .await
        .unwrap();
}

/// Before reading the user folder to rebuild, `recognize()` must pass: swapping the folder for a
/// different one or removing it must refuse and change nothing.
#[tokio::test(flavor = "multi_thread")]
async fn refuses_when_folder_swapped_or_missing() {
    let mut w = world("lk32-recog").await;
    let parent = util::test_dir("lk32-recog-parent");
    let user = parent.join("project");
    let other = parent.join("other-project");
    fs::create_dir_all(&user).unwrap();
    fs::create_dir_all(&other).unwrap();
    put(&user, "a.txt", b"a\n");
    put(&other, "a.txt", b"other\n");

    let imported = w.import(&user, Value::Null).await;
    let id = imported["id"].as_str().unwrap().to_string();
    let project = load_project(&w.state, &id).await;
    let base = w.data.join("local").join(&id);
    let old_sha = git_ok(&project.mirror_path, &["rev-parse", "HEAD"]).await.trim().to_string();

    // 1. Folder missing -> FolderMissing, nothing changed.
    let moved = parent.join("moved-away");
    fs::rename(&user, &moved).unwrap();
    let err_missing = purge_project(&w.state, &project, PurgeOptions::default(), &AtomicBool::new(false)).await.unwrap_err();
    assert!(matches!(err_missing, PurgeError::FolderMissing { .. }), "expected FolderMissing, got {err_missing:?}");
    assert!(!base.join(RECORD_FILE).exists());

    // 2. Another folder placed at the same path -> FolderChanged (if disk provides identity).
    fs::rename(&other, &user).unwrap();
    if project.root_identity.is_some() {
        let err_swapped = purge_project(&w.state, &project, PurgeOptions::default(), &AtomicBool::new(false)).await.unwrap_err();
        assert!(matches!(err_swapped, PurgeError::FolderChanged { .. }), "expected FolderChanged, got {err_swapped:?}");
        assert_eq!(git_ok(&project.mirror_path, &["rev-parse", "HEAD"]).await.trim(), old_sha);
        assert!(!base.join(RECORD_FILE).exists());
    }
}

/// Active reader (planning) blocks purge; once planning finishes, purge succeeds.
#[tokio::test(flavor = "multi_thread")]
async fn refuses_during_planning_and_succeeds_after() {
    let mut w = world("lk32-plan-busy").await;
    let user = util::test_dir("lk32-plan-busy-user");
    put(&user, "a.txt", b"a\n");
    let imported = w.import(&user, Value::Null).await;
    let id = imported["id"].as_str().unwrap().to_string();
    let project = load_project(&w.state, &id).await;

    let planned = work::planning(&w.state, &user.to_string_lossy()).await.unwrap();
    let err = purge_project(&w.state, &project, PurgeOptions::default(), &AtomicBool::new(false)).await.unwrap_err();
    assert!(matches!(err, PurgeError::InUse { .. }), "expected InUse during planning, got {err:?}");

    drop(planned.reading);
    let ok = purge_project(&w.state, &project, PurgeOptions::default(), &AtomicBool::new(false)).await;
    assert!(matches!(ok, Ok(PurgeOutcome::Done { .. })), "expected Done after planning ends, got {ok:?}");
}

/// Unmerged branch refuses under `Refuse`, exports and verifies under `SaveThenDiscard`, and Step 5
/// catches newly appearing unmerged work before swapping.
#[tokio::test(flavor = "multi_thread")]
async fn unmerged_work_refuse_save_and_step5_recheck() {
    let mut w = world("lk32-unmerged").await;
    let user = util::test_dir("lk32-unmerged-user");
    put(&user, "keep.txt", b"keep\n");
    let imported = w.import(&user, Value::Null).await;
    let id = imported["id"].as_str().unwrap().to_string();
    let project = load_project(&w.state, &id).await;
    let mirror = project.mirror_path.clone();

    // Create a failed candidate branch with unmerged file.
    git_ok(&mirror, &["checkout", "-b", "agentoffice/run-failed"]).await;
    put(&mirror, "draft.txt", b"member-work-123\n");
    git_ok(&mirror, &["add", "draft.txt"]).await;
    git_ok(&mirror, &["commit", "-m", "failed work"]).await;
    git_ok(&mirror, &["checkout", "main"]).await;

    // 1. Default Refuse blocks purge.
    let err = purge_project(&w.state, &project, PurgeOptions::default(), &AtomicBool::new(false)).await.unwrap_err();
    assert!(matches!(err, PurgeError::UnmergedWork { .. }), "expected UnmergedWork, got {err:?}");

    // 2. SaveThenDiscard exports draft.txt, reads back, and completes purge.
    let save_dir = util::test_dir("lk32-unmerged-saved");
    let opts = PurgeOptions {
        unmerged_choice: UnmergedChoice::SaveThenDiscard { save_dir: Some(save_dir.to_path_buf()) },
        ..PurgeOptions::default()
    };
    let out = purge_project(&w.state, &project, opts, &AtomicBool::new(false)).await.unwrap();
    let saved_to = match out {
        PurgeOutcome::Done { saved_to, .. } => saved_to.expect("saved_to must be present"),
        other => panic!("expected Done, got {other:?}"),
    };
    assert!(saved_to.is_dir());
    // Saved directory must contain draft.txt with exact bytes.
    let mut found = false;
    let mut stack = vec![saved_to.clone()];
    while let Some(d) = stack.pop() {
        for e in fs::read_dir(&d).unwrap().flatten() {
            let p = e.path();
            if p.is_dir() {
                stack.push(p);
            } else if p.file_name().and_then(|n| n.to_str()) == Some("draft.txt") {
                assert_eq!(fs::read(&p).unwrap(), b"member-work-123\n");
                found = true;
            }
        }
    }
    assert!(found, "draft.txt must be exported under {}", saved_to.display());

    // 3. Step 5 re-check catches a branch injected between Step 1 and Step 5!
    let project2 = load_project(&w.state, &id).await;
    let mirror2 = project2.mirror_path.clone();
    hooks::arm_before_step5(&id, move || {
        // Inject a new ref directly into `.git/refs/heads/late-branch`.
        let head = fs::read_to_string(mirror2.join(".git/refs/heads/main")).unwrap();
        fs::write(mirror2.join(".git/refs/heads/late-branch"), head).unwrap();
    });
    let err5 = purge_project(&w.state, &project2, PurgeOptions::default(), &AtomicBool::new(false)).await.unwrap_err();
    hooks::clear_all(&id);
    assert!(matches!(err5, PurgeError::UnmergedWork { .. }), "Step 5 must catch late unmerged branch: {err5:?}");
    assert!(!w.data.join("local").join(&id).join(RECORD_FILE).exists());
}

/// Step 4 verification failure (e.g., stray `.git/description` or tampered `info/exclude`) and Step 7
/// occupied mirror both abort cleanly with nothing changed.
#[tokio::test(flavor = "multi_thread")]
async fn step4_verify_failure_and_step7_occupied_abort_cleanly() {
    let mut w = world("lk32-abort").await;
    let user = util::test_dir("lk32-abort-user");
    put(&user, "a.txt", b"a\n");
    let imported = w.import(&user, Value::Null).await;
    let id = imported["id"].as_str().unwrap().to_string();
    let project = load_project(&w.state, &id).await;
    let base = w.data.join("local").join(&id);
    let old_sha = git_ok(&project.mirror_path, &["rev-parse", "HEAD"]).await.trim().to_string();

    // 1. Step 4 verification fails if `.git/description` appears in staging.
    hooks::arm_after_step3_mutate(&id, |staging| {
        fs::write(staging.join(".git/description"), "leaked\n").unwrap();
    });
    let err4 = purge_project(&w.state, &project, PurgeOptions::default(), &AtomicBool::new(false)).await.unwrap_err();
    hooks::clear_all(&id);
    assert!(matches!(err4, PurgeError::VerificationFailed { .. }), "expected VerificationFailed, got {err4:?}");
    assert_eq!(git_ok(&project.mirror_path, &["rev-parse", "HEAD"]).await.trim(), old_sha);
    assert!(!base.join(RECORD_FILE).exists());

    // 2. Step 7 occupied rename fails cleanly.
    hooks::arm_fail_rename(&id, 7);
    let err7 = purge_project(&w.state, &project, PurgeOptions::default(), &AtomicBool::new(false)).await.unwrap_err();
    hooks::clear_all(&id);
    assert!(matches!(err7, PurgeError::Occupied { .. }), "expected Occupied, got {err7:?}");
    assert_eq!(git_ok(&project.mirror_path, &["rev-parse", "HEAD"]).await.trim(), old_sha);
    assert!(!base.join(RECORD_FILE).exists());

    // 3. Plan digest mismatch -> PlanChanged.
    let rules = Rules::of(&project);
    let scan_rules = rules.scan_rules();
    let opts = ScanOptions {
        thresholds: scan::Thresholds::V1,
        single_file_bytes: rules.single_file_bytes,
        disabled_rules: &rules.disabled,
        user_rules: &scan_rules,
        path_prefix_units: 0,
        stop_after_files: scan::WALK_STOP_FILES,
    };
    let scan = scan::scan(&user, &opts, &Native, &AtomicBool::new(false), &mut |_, _| {}).unwrap();
    let plan = build_plan(&PlanInput {
        project_id: &id,
        user_root: &user,
        project_data_dir: &base,
        mirror_path: &project.mirror_path,
        rules: &rules,
        scan: &scan,
        undecided_runs: &[],
        extra_worktrees: &[],
    })
    .await;
    assert!(!plan.digest.is_empty());
    let err_dig = purge_project(
        &w.state,
        &project,
        PurgeOptions { expected_digest: Some("0".repeat(64)), ..PurgeOptions::default() },
        &AtomicBool::new(false),
    )
    .await
    .unwrap_err();
    assert!(matches!(err_dig, PurgeError::PlanChanged { .. }), "expected PlanChanged, got {err_dig:?}");
}
