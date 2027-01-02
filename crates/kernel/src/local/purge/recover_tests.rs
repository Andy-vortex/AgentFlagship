//! Crash-recovery matrix and edge-case tests for `local::purge::recover` (LK3-2: plan 5.2).

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use serde_json::{Value, json};

use super::recover::{PurgeRecord, PurgeStage, RECORD_FILE, RecoverOutcome, recover_project};
use super::run::{PurgeError, PurgeOptions, PurgeOutcome, hooks, purge_project};
use crate::local::jobs;
use crate::local::registry::{self, LocalProject};
use crate::local::routes::tests::world;
use crate::local::scan::Native;
use crate::local::settle;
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

async fn load_project(state: &crate::server::Shared, id: &str) -> LocalProject {
    let id = id.to_string();
    state.db.call(move |conn| Ok(registry::get(conn, &id)?)).await.unwrap().unwrap()
}

/// Helper running crash-recovery verification for a range of steps (each before and after).
async fn run_crash_matrix_for_steps(steps: std::ops::RangeInclusive<u8>) {
    let mut points = Vec::new();
    for step in steps {
        points.push((step, hooks::CutPoint::BeforeStep(step)));
        points.push((step, hooks::CutPoint::AfterStep(step)));
    }

    for (step, point) in points {
        let label = format!("lk32-crash-{step}-{}", matches!(point, hooks::CutPoint::AfterStep(_)));
        let mut w = world(&label).await;
        let user = util::test_dir(&format!("{label}-user"));
        put(&user, "keep.txt", b"keep\n");
        put(&user, "old-notes.txt", b"secret-val\n");

        let imported = w.import(&user, Value::Null).await;
        let id = imported["id"].as_str().unwrap().to_string();
        let base = w.data.join("local").join(&id);
        let mirror = base.join("mirror");
        let old_sha = git_ok(&mirror, &["rev-parse", "HEAD"]).await.trim().to_string();

        let id_rules = id.clone();
        w.state
            .db
            .call(move |conn| {
                registry::set_rules(conn, &id_rules, &["old-notes.txt".into()], &json!({}))?;
                Ok(())
            })
            .await
            .unwrap();
        let project = load_project(&w.state, &id).await;
        let synced = jobs::operate(&w.state, &project, &AtomicBool::new(false), None, &Native, &mut |_, _, _| {}).await.unwrap();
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
        let old_sync_sha = git_ok(&mirror, &["rev-parse", "HEAD"]).await.trim().to_string();
        let project = load_project(&w.state, &id).await;

        hooks::arm_cut(&id, point);
        let res = purge_project(&w.state, &project, PurgeOptions::default(), &AtomicBool::new(false)).await;
        hooks::clear_all(&id);
        assert_eq!(res, Err(PurgeError::SimulatedCrash(point)), "point {point:?}: expected SimulatedCrash");

        // Recover via `recover_project` (same path `settle::recover_all` calls).
        let rec_outcome = recover_project(&w.data, &w.state.db, &project).await.unwrap();
        let expect_forward =
            matches!(point, hooks::CutPoint::AfterStep(s) if s >= 6) || matches!(point, hooks::CutPoint::BeforeStep(s) if s >= 7);

        if expect_forward {
            match rec_outcome {
                RecoverOutcome::Finished { new_sha, .. } => {
                    assert_ne!(new_sha, old_sync_sha);
                    assert_eq!(git_ok(&mirror, &["rev-parse", "HEAD"]).await.trim(), new_sha);
                    assert_eq!(git_ok(&mirror, &["rev-list", "--count", "--all"]).await.trim(), "1");
                    let updated = load_project(&w.state, &id).await;
                    assert_eq!(updated.last_sync_sha.as_deref(), Some(new_sha.as_str()));
                }
                RecoverOutcome::AlreadyDone => {
                    assert_eq!(point, hooks::CutPoint::AfterStep(11));
                    assert_eq!(git_ok(&mirror, &["rev-list", "--count", "--all"]).await.trim(), "1");
                }
                other => panic!("point {point:?}: expected Finished/AlreadyDone, got {other:?}"),
            }
        } else {
            match rec_outcome {
                RecoverOutcome::Nothing | RecoverOutcome::RolledBack { .. } => {
                    assert_eq!(git_ok(&mirror, &["rev-parse", "HEAD"]).await.trim(), old_sync_sha);
                    assert!(!base.join(RECORD_FILE).exists(), "point {point:?}: purge.json must be removed on rollback");
                }
                other => panic!("point {point:?}: expected Nothing/RolledBack, got {other:?}"),
            }
        }

        // Neither mirror.partial-* nor mirror.old-* may remain after clean recovery.
        for entry in fs::read_dir(&base).unwrap().flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            assert!(!name.starts_with("mirror.old-") && !name.starts_with("mirror.partial-"), "point {point:?}: leftover {name}");
        }
        let _ = old_sha;
        assert_eq!(fs::read(user.join("keep.txt")).unwrap(), b"keep\n");
        assert_eq!(fs::read(user.join("old-notes.txt")).unwrap(), b"secret-val\n");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn crash_matrix_steps_1_to_3() {
    run_crash_matrix_for_steps(1..=3).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn crash_matrix_steps_4_to_6() {
    run_crash_matrix_for_steps(4..=6).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn crash_matrix_steps_7_to_8() {
    run_crash_matrix_for_steps(7..=8).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn crash_matrix_steps_9_to_11() {
    run_crash_matrix_for_steps(9..=11).await;
}

/// Between Step 7 and Step 8 the `mirror` slot is empty: calling `jobs::operate` (ordinary refresh)
/// MUST recover the unfinished purge first instead of running `mirror::import` and wiping
/// `mirror.partial-*` (plan 5.2 key point #1).
#[tokio::test(flavor = "multi_thread")]
async fn step7_empty_slot_refresh_recovers_instead_of_reimporting() {
    let mut w = world("lk32-step7-op").await;
    let user = util::test_dir("lk32-step7-op-user");
    put(&user, "keep.txt", b"keep\n");
    put(&user, "old-notes.txt", b"secret\n");

    let imported = w.import(&user, Value::Null).await;
    let id = imported["id"].as_str().unwrap().to_string();
    let base = w.data.join("local").join(&id);
    let mirror = base.join("mirror");

    let id_rules = id.clone();
    w.state
        .db
        .call(move |conn| {
            registry::set_rules(conn, &id_rules, &["old-notes.txt".into()], &json!({}))?;
            Ok(())
        })
        .await
        .unwrap();
    let project = load_project(&w.state, &id).await;
    let synced = jobs::operate(&w.state, &project, &AtomicBool::new(false), None, &Native, &mut |_, _, _| {}).await.unwrap();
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

    // Crash right after Step 7: `mirror` is absent, `mirror.old-<r>` and `mirror.partial-<r>` exist.
    hooks::arm_cut(&id, hooks::CutPoint::AfterStep(7));
    let res = purge_project(&w.state, &project, PurgeOptions::default(), &AtomicBool::new(false)).await;
    hooks::clear_all(&id);
    assert_eq!(res, Err(PurgeError::SimulatedCrash(hooks::CutPoint::AfterStep(7))));
    assert!(!mirror.exists(), "mirror slot must be empty after Step 7 crash");

    let rec_before: PurgeRecord = serde_json::from_slice(&fs::read(base.join(RECORD_FILE)).unwrap()).unwrap();
    let expected_new_sha = rec_before.new_main_sha.clone().expect("new_main_sha set at Step 6");

    // Ordinary `jobs::operate` must recover the purge first, landing on `expected_new_sha`!
    let outcome = jobs::operate(&w.state, &project, &AtomicBool::new(false), None, &Native, &mut |_, _, _| {}).await.unwrap();
    assert_eq!(outcome.head, expected_new_sha, "jobs::operate must recover the purge instead of fresh-importing");
    assert_eq!(git_ok(&mirror, &["rev-list", "--count", "--all"]).await.trim(), "1");
}

/// If `mirror.partial-<r>` fails re-verification on Step 7 recovery, `mirror.old-<r>` is renamed
/// back to `mirror` and nothing changed.
#[tokio::test(flavor = "multi_thread")]
async fn step7_recovery_rolls_back_when_partial_fails_reverification() {
    let mut w = world("lk32-step7-rb").await;
    let user = util::test_dir("lk32-step7-rb-user");
    put(&user, "keep.txt", b"keep\n");
    let imported = w.import(&user, Value::Null).await;
    let id = imported["id"].as_str().unwrap().to_string();
    let base = w.data.join("local").join(&id);
    let mirror = base.join("mirror");
    let old_sha = git_ok(&mirror, &["rev-parse", "HEAD"]).await.trim().to_string();
    let project = load_project(&w.state, &id).await;

    hooks::arm_cut(&id, hooks::CutPoint::AfterStep(7));
    let _ = purge_project(&w.state, &project, PurgeOptions::default(), &AtomicBool::new(false)).await;
    hooks::clear_all(&id);

    let rec: PurgeRecord = serde_json::from_slice(&fs::read(base.join(RECORD_FILE)).unwrap()).unwrap();
    let partial = base.join(format!("mirror.partial-{}", rec.token));
    // Tamper partial repo so re-verification fails.
    fs::write(partial.join(".git/description"), "corrupted\n").unwrap();

    let out = recover_project(&w.data, &w.state.db, &project).await.unwrap();
    assert!(matches!(out, RecoverOutcome::RolledBack { .. }), "expected RolledBack, got {out:?}");
    assert_eq!(git_ok(&mirror, &["rev-parse", "HEAD"]).await.trim(), old_sha);
    assert!(!partial.exists());
    assert!(!base.join(RECORD_FILE).exists());
}

/// Step 10 partial deletion: stays `Swapped` with truthful path message, then finishes on next
/// startup (`settle::recover_all`) once deletion succeeds.
#[tokio::test(flavor = "multi_thread")]
async fn step10_partial_delete_reports_path_and_resumes_on_startup() {
    let mut w = world("lk32-step10").await;
    let user = util::test_dir("lk32-step10-user");
    put(&user, "keep.txt", b"keep\n");
    put(&user, "secret.txt", b"secret\n");
    let imported = w.import(&user, Value::Null).await;
    let id = imported["id"].as_str().unwrap().to_string();
    let base = w.data.join("local").join(&id);
    let project = load_project(&w.state, &id).await;

    hooks::arm_fail_delete(&id);
    let out = purge_project(&w.state, &project, PurgeOptions::default(), &AtomicBool::new(false)).await.unwrap();
    let new_sha = match out {
        PurgeOutcome::SwappedOldRemains { new_sha, remaining, message, .. } => {
            assert!(!remaining.is_empty());
            assert!(message.contains("成员已经用上新的一份"), "unexpected message: {message}");
            assert!(message.contains("下次打开本软件时接着删"), "unexpected message: {message}");
            new_sha
        }
        other => panic!("expected SwappedOldRemains, got {other:?}"),
    };
    let rec: PurgeRecord = serde_json::from_slice(&fs::read(base.join(RECORD_FILE)).unwrap()).unwrap();
    assert_eq!(rec.stage, PurgeStage::Swapped);

    // Next startup (`settle::recover_all`) resumes deletion and finishes.
    hooks::clear_fail_delete(&id);
    settle::recover_all(&w.data, &w.state.db).await.unwrap();
    let rec2: PurgeRecord = serde_json::from_slice(&fs::read(base.join(RECORD_FILE)).unwrap()).unwrap();
    assert_eq!(rec2.stage, PurgeStage::Done);
    assert_eq!(git_ok(&base.join("mirror"), &["rev-parse", "HEAD"]).await.trim(), new_sha);
}

/// Unreadable or contradictory `purge.json` deletes NOTHING and reports the record path.
#[tokio::test(flavor = "multi_thread")]
async fn unreadable_or_contradictory_record_deletes_nothing_and_reports_path() {
    let mut w = world("lk32-badrec").await;
    let user = util::test_dir("lk32-badrec-user");
    put(&user, "keep.txt", b"keep\n");
    let imported = w.import(&user, Value::Null).await;
    let id = imported["id"].as_str().unwrap().to_string();
    let base = w.data.join("local").join(&id);
    let project = load_project(&w.state, &id).await;

    let partial = base.join("mirror.partial-deadbeef");
    let old = base.join("mirror.old-deadbeef");
    fs::create_dir_all(&partial).unwrap();
    fs::create_dir_all(&old).unwrap();
    let rec_path = base.join(RECORD_FILE);
    fs::write(&rec_path, b"{not valid json!!!").unwrap();

    let out = recover_project(&w.data, &w.state.db, &project).await.unwrap();
    match out {
        RecoverOutcome::UnreadableRecord { record_path, message } => {
            assert_eq!(record_path, rec_path);
            assert!(message.contains("什么都没再动"), "unexpected message: {message}");
        }
        other => panic!("expected UnreadableRecord, got {other:?}"),
    }
    assert!(partial.is_dir(), "must not delete partial when record is unreadable");
    assert!(old.is_dir(), "must not delete old when record is unreadable");
    assert!(rec_path.is_file(), "must not delete unreadable record");
}
