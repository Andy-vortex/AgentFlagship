//! L5-R4 targeted regression tests (Items 1, 2, 3 and Plan Finalizations 1–3).
use super::*;
use crate::local::journal::{self, JournalState};
use crate::util::test_dir;
use std::fs;
use std::io;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

// ======================= Item 1: probe remove failure => Unfinished =======================

/// Copied from reviewer repro (`acc_r3.rs`): a probe file held without FILE_SHARE_DELETE on
/// Windows cannot be removed; `apply` must keep the `Probing` journal and return `Err(Unfinished)`
/// carrying the probe's relative path in `not_restored` and `cause`.
/// Mutation: returning plain `Err(Io)` on probe remove failure must fail this test.
#[cfg(windows)]
#[test]
fn x3_probe_remove_failure_leaves_probing_journal_with_plain_error() {
    use std::os::windows::fs::OpenOptionsExt;
    let root = test_dir("x3-pr-r");
    let data = test_dir("x3-pr-d");
    let src = test_dir("x3-pr-s");
    let h0 = write_file(&root, "a.txt", b"old0");
    let (s0, n0) = write_src(&src, "s0", b"new0");
    let req = mk_req("x3_pr", &root, vec![mk_modify("a.txt", h0, s0, n0)]);
    let held: Arc<Mutex<Option<fs::File>>> = Arc::new(Mutex::new(None));
    let h2 = Arc::clone(&held);
    let src_name: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    let sn2 = Arc::clone(&src_name);
    let hooks = TestHooks {
        before_probe_link: Some(Arc::new(move |_dir: &str, dst: &Path| {
            let dir = dst.parent().unwrap();
            for e in fs::read_dir(dir).unwrap().flatten() {
                let n = e.file_name().to_string_lossy().into_owned();
                if n.starts_with(TMP_PREFIX) && e.path() != dst {
                    let f = fs::OpenOptions::new().read(true).share_mode(0x1 | 0x2).open(e.path()).unwrap();
                    *h2.lock().unwrap() = Some(f);
                    *sn2.lock().unwrap() = Some(n);
                }
            }
        })),
        ..Default::default()
    };
    let out = writer(hooks).apply(&data, &req);
    let j = journal::read(&data.join("x3_pr")).ok();
    drop(held.lock().unwrap().take());

    let j = j.expect("Probing journal must remain on disk when probe removal fails");
    assert_eq!(j.state, JournalState::Probing);
    let captured_src = src_name.lock().unwrap().clone().expect("probe src captured");
    match out {
        Err(WritebackError::Unfinished { conflicts, cause, not_restored, .. }) => {
            assert!(conflicts.is_empty(), "unexpected conflicts: {conflicts:?}");
            assert!(not_restored.contains(&captured_src), "not_restored must contain probe rel path {captured_src}; got {not_restored:?}");
            assert!(
                cause.as_deref().is_some_and(|c| c.contains(&captured_src)),
                "cause must mention probe rel path {captured_src}; got {cause:?}"
            );
        }
        other => panic!("expected Err(Unfinished), got {other:?}"),
    }

    let r = plain_writer().recover(&data).unwrap();
    assert_eq!(r.len(), 1);
    assert!(!r[0].forward);
    assert_no_tmp(&root);
    assert_eq!(fs::read(root.join("a.txt")).unwrap(), b"old0");
}

/// Item 3 (gap 4): failing to remove probe `dst` must not be ignored; `apply` must keep the
/// `Probing` journal and return `Err(Unfinished)` with `dst`'s relative path in `not_restored`
/// and `cause`.
/// Mutation: ignoring `remove_file(&dst_path)` error (`let _ = ...`) must fail this test.
#[test]
fn probe_remove_dst_failure_returns_unfinished_and_keeps_probing_journal() {
    let root = test_dir("r4-pdst-r");
    let data = test_dir("r4-pdst-d");
    let src = test_dir("r4-pdst-s");
    let h0 = write_file(&root, "sub/a.txt", b"old0");
    let (s0, n0) = write_src(&src, "s0", b"new0");
    let req = mk_req("r4_pdst", &root, vec![mk_modify("sub/a.txt", h0, s0, n0)]);

    let dst_path_slot: Arc<Mutex<Option<PathBuf>>> = Arc::new(Mutex::new(None));
    let dst_capture = Arc::clone(&dst_path_slot);
    let dst_check = Arc::clone(&dst_path_slot);

    let hooks = TestHooks {
        before_probe_link: Some(Arc::new(move |_dir: &str, dst: &Path| {
            *dst_capture.lock().unwrap() = Some(dst.to_path_buf());
        })),
        fail_probe_remove: Some(Arc::new(move |p: &Path| {
            if dst_check.lock().unwrap().as_deref() == Some(p) {
                return Some(io::Error::other("injected remove probe dst failure"));
            }
            None
        })),
        ..Default::default()
    };

    let out = writer(hooks).apply(&data, &req);
    let dst_path = dst_path_slot.lock().unwrap().clone().expect("dst path captured");
    let dst_rel = format!("sub/{}", dst_path.file_name().unwrap().to_string_lossy());

    match out {
        Err(WritebackError::Unfinished { conflicts, cause, not_restored, .. }) => {
            assert!(conflicts.is_empty(), "unexpected conflicts: {conflicts:?}");
            assert_eq!(not_restored, vec![dst_rel.clone()]);
            assert!(cause.as_deref().is_some_and(|c| c.contains(&dst_rel)), "cause must include {dst_rel}; got {cause:?}");
        }
        other => panic!("expected Err(Unfinished), got {other:?}"),
    }

    let j = journal::read(&data.join("r4_pdst")).unwrap();
    assert_eq!(j.state, JournalState::Probing);
    assert!(dst_path.exists(), "probe dst should still be on disk until recover");

    let recs = plain_writer().recover(&data).unwrap();
    assert_eq!(recs.len(), 1);
    assert!(!recs[0].forward);
    assert!(recs[0].tmp_removed.contains(&dst_rel));
    assert_no_tmp(&root);
    assert_eq!(fs::read(root.join("sub/a.txt")).unwrap(), b"old0");
}

// ======================= Plan Finalization 2: sync_dir(new) before Prepared =======================

/// Plan Finalization 2 (test 1): `sync_dir(new)` runs BEFORE persisting `Prepared`. If it fails
/// and stage cleanup succeeds, `apply` returns plain `Err(Io)`, the journal dir is removed,
/// subsequent `recover` is a no-op, and the user folder is byte-for-byte identical.
/// Mutation: moving `sync_dir` back after `journal::write(Prepared)` must fail this test.
#[test]
fn sync_dir_new_failure_cleans_stage_and_recover_is_noop() {
    let root = test_dir("r4-sync1-r");
    let data = test_dir("r4-sync1-d");
    let src = test_dir("r4-sync1-s");
    let h0 = write_file(&root, "a.txt", b"old-bytes");
    let (s0, n0) = write_src(&src, "s0", b"new-bytes");
    let req = mk_req("r4_sync1", &root, vec![mk_modify("a.txt", h0, s0, n0)]);
    let before = snapshot(&root);

    let new_dir = data.join("r4_sync1").join("new");
    let hooks = TestHooks {
        fail_sync_dir: Some(Arc::new(move |dir: &Path| {
            if dir == new_dir {
                return Some(io::Error::other("injected sync_dir(new) failure"));
            }
            None
        })),
        ..Default::default()
    };

    let err = writer(hooks).apply(&data, &req).unwrap_err();
    assert!(matches!(err, WritebackError::Io { ref context, .. } if context == "sync new dir"), "got {err:?}");
    assert!(!data.join("r4_sync1").exists(), "journal dir must be cleaned up before returning plain Io error");

    let recs = plain_writer().recover(&data).unwrap();
    assert!(recs.is_empty(), "recover must be a no-op after cleaned sync_dir failure: {recs:?}");
    assert_eq!(snapshot(&root), before, "user folder must be byte-for-byte unchanged");
    assert_no_tmp(&root);
}

/// Plan Finalization 2 (test 2): if `sync_dir(new)` fails AND cleaning up the journal directory
/// also fails, `apply` must return `Err(Unfinished)` because a non-final `Probing` journal may
/// remain on disk.
#[test]
fn sync_dir_new_failure_with_cleanup_failure_returns_unfinished() {
    let root = test_dir("r4-sync2-r");
    let data = test_dir("r4-sync2-d");
    let src = test_dir("r4-sync2-s");
    let h0 = write_file(&root, "a.txt", b"old-bytes");
    let (s0, n0) = write_src(&src, "s0", b"new-bytes");
    let req = mk_req("r4_sync2", &root, vec![mk_modify("a.txt", h0, s0, n0)]);
    let before = snapshot(&root);

    let jdir = data.join("r4_sync2");
    let new_dir = jdir.join("new");
    let jdir_c = jdir.clone();
    let hooks = TestHooks {
        fail_sync_dir: Some(Arc::new(move |dir: &Path| {
            if dir == new_dir {
                return Some(io::Error::other("injected sync_dir(new) failure"));
            }
            None
        })),
        fail_cleanup_stage: Some(Arc::new(move |dir: &Path| {
            if dir == jdir_c {
                return Some(io::Error::other("injected cleanup failure"));
            }
            None
        })),
        ..Default::default()
    };

    let err = writer(hooks).apply(&data, &req).unwrap_err();
    match err {
        WritebackError::Unfinished { conflicts, cause, .. } => {
            assert!(conflicts.is_empty());
            assert!(cause.as_deref().is_some_and(|c| c.contains("sync new dir") && c.contains("cleanup")));
        }
        other => panic!("expected Err(Unfinished), got {other:?}"),
    }
    assert!(jdir.exists(), "journal dir still on disk when cleanup failed");
    assert_eq!(journal::read(&jdir).unwrap().state, JournalState::Probing);

    let recs = plain_writer().recover(&data).unwrap();
    assert_eq!(recs.len(), 1);
    assert!(!recs[0].forward);
    assert_eq!(snapshot(&root), before);
    assert_no_tmp(&root);
}

// ======================= Plan Finalization 3: empty incomplete journal dir =======================

/// Plan Finalization 3: `recover` deletes an empty journal directory (or one containing only empty
/// `pre/` / `new/` and no `journal.json`), while still reporting `Err(Journal)` and leaving any
/// directory with unexpected files untouched.
#[test]
fn recover_removes_empty_incomplete_journal_dir_and_rejects_nonempty() {
    let data = test_dir("r4-emptyj-d");
    let empty_only = data.join("wb_empty_only");
    let empty_stage = data.join("wb_empty_stage");
    fs::create_dir_all(&empty_only).unwrap();
    fs::create_dir_all(empty_stage.join("pre")).unwrap();
    fs::create_dir_all(empty_stage.join("new")).unwrap();

    let recs = plain_writer().recover(&data).unwrap();
    assert!(recs.is_empty());
    assert!(!empty_only.exists(), "empty journal dir should be removed by recover");
    assert!(!empty_stage.exists(), "journal dir with only empty pre/ and new/ should be removed by recover");

    // A clean-up that was cut short: the mark is there, some images are left. Finished here.
    let cut_short = data.join("wb_cut_short");
    fs::create_dir_all(cut_short.join("pre")).unwrap();
    fs::write(cut_short.join("pre").join("0"), b"copy").unwrap();
    fs::write(cut_short.join("journal.discarded"), b"{}").unwrap();
    assert!(plain_writer().recover(&data).unwrap().is_empty());
    assert!(!cut_short.exists(), "a clean-up cut short is finished by recover");

    // Any extra content (e.g. a file inside pre/ or stray file in jdir) must still error and stay untouched.
    let nonempty_pre = data.join("wb_nonempty_pre");
    fs::create_dir_all(nonempty_pre.join("pre")).unwrap();
    fs::write(nonempty_pre.join("pre").join("0"), b"kept-pre").unwrap();
    let stray_file = data.join("wb_stray");
    fs::create_dir_all(&stray_file).unwrap();
    fs::write(stray_file.join("stray.txt"), b"hello").unwrap();

    let err = plain_writer().recover(&data).unwrap_err();
    assert!(matches!(err, WritebackError::Journal(_)), "expected Journal error, got {err:?}");
    assert!(nonempty_pre.join("pre").join("0").exists(), "non-empty pre/ must not be deleted");
    assert!(stray_file.join("stray.txt").exists(), "stray file must not be deleted");
}

// ======================= Item 3 (gap 1): Unfinished.conflicts preserved =======================

/// Item 3 (gap 1): user modifies `c.txt` right before Delete moves it aside (ChangedBeforeRename),
/// and rollback restoring `a.txt` hits a non-busy IO error. `apply` must return `Err(Unfinished)`
/// carrying both the conflict on `c.txt` and `"a.txt"` in `not_restored`.
/// Mutation: clearing `Unfinished.conflicts` to `Vec::new()` must fail this test.
#[test]
fn unfinished_preserves_conflicts_when_rollback_hits_non_busy_io_error() {
    let root = test_dir("r4-unfc-r");
    let data = test_dir("r4-unfc-d");
    let src = test_dir("r4-unfc-s");
    let ha = write_file(&root, "a.txt", b"old-a");
    let hc = write_file(&root, "c.txt", b"old-c");
    let (sa, na) = write_src(&src, "sa", b"new-a");
    let req = mk_req("r4_unfc", &root, vec![mk_modify("a.txt", ha, sa, na), mk_delete("c.txt", hc)]);

    let triggered = Arc::new(AtomicBool::new(false));
    let t_ma = Arc::clone(&triggered);
    let t_fail = Arc::clone(&triggered);
    let hooks = TestHooks {
        before_move_aside: Some(Arc::new(move |k, target: &Path| {
            if k == 1 && !t_ma.swap(true, Ordering::SeqCst) {
                fs::write(target, b"user-edited-c").unwrap();
            }
        })),
        fail_attempt: Some(Arc::new(move |k, _attempt| {
            if k == 0 && t_fail.load(Ordering::SeqCst) {
                return Some(io::Error::other("injected non-busy rollback io error"));
            }
            None
        })),
        ..Default::default()
    };

    let err = writer(hooks).apply(&data, &req).unwrap_err();
    match err {
        WritebackError::Unfinished { conflicts, not_restored, .. } => {
            assert_eq!(
                conflicts,
                vec![Conflict { path: "c.txt".to_string(), reason: ConflictReason::ChangedBeforeRename }],
                "conflicts must be preserved in Unfinished"
            );
            assert!(not_restored.contains(&"a.txt".to_string()), "not_restored must include a.txt: {not_restored:?}");
        }
        other => panic!("expected Err(Unfinished), got {other:?}"),
    }
    assert_eq!(journal::read(&data.join("r4_unfc")).unwrap().state, JournalState::RollingBack);

    let recs = plain_writer().recover(&data).unwrap();
    assert_eq!(recs.len(), 1);
    assert!(!recs[0].forward);
    assert_eq!(fs::read(root.join("a.txt")).unwrap(), b"old-a");
    assert_eq!(fs::read(root.join("c.txt")).unwrap(), b"user-edited-c");
    assert_no_tmp(&root);
}

// ======================= Item 3 (gap 2): undo_request validates journal names =======================

/// Item 3 (gap 2): `undo_request` must reject an `Applied` journal whose `created_dirs` or
/// `ops[0].pre` has been tampered with.
/// Mutation: removing `validate_journal_names` from `undo_request` must fail this test.
#[test]
fn undo_request_rejects_tampered_journal_names() {
    let root = test_dir("r4-undo-r");
    let data = test_dir("r4-undo-d");
    let src = test_dir("r4-undo-s");
    let ha = write_file(&root, "a.txt", b"old-a");
    let (sa, na) = write_src(&src, "sa", b"new-a");
    let req = mk_req("r4_undo", &root, vec![mk_modify("a.txt", ha, sa, na)]);

    let rec = match plain_writer().apply(&data, &req).unwrap() {
        Outcome::Applied(r) => r,
        other => panic!("expected Applied, got {other:?}"),
    };
    let orig = journal::read(&rec.dir).unwrap();

    // Case 1: tampered created_dirs pointing outside root.
    let mut j1 = orig.clone();
    j1.created_dirs = vec!["../outside/x".to_string()];
    journal::write(&rec.dir, &j1).unwrap();
    let err1 = undo_request(&rec.dir, "r4_undo_1").unwrap_err();
    assert!(matches!(err1, WritebackError::Journal(_)), "expected Journal error for tampered created_dirs, got {err1:?}");

    // Case 2: tampered ops[0].pre pointing outside jdir.
    let mut j2 = orig;
    j2.ops[0].pre = Some("../../x".to_string());
    journal::write(&rec.dir, &j2).unwrap();
    let err2 = undo_request(&rec.dir, "r4_undo_2").unwrap_err();
    assert!(matches!(err2, WritebackError::Journal(_)), "expected Journal error for tampered pre, got {err2:?}");
}

// ======================= Item 3 (gap 3): rollback Err(rb_err) lists unrestored ops =======================

/// Item 3 (gap 3): when `rollback` itself returns an error (e.g. writing `RollingBack` fails),
/// `rollback_then_return` must include all ops that have not reached `OpStatus::RolledBack` in
/// `Unfinished.not_restored`.
/// Mutation: removing the `op.status != OpStatus::RolledBack` loop in `rollback_then_return`'s
/// `Err(rb_err)` arm must fail this test.
#[test]
fn rollback_internal_error_lists_all_unrestored_ops_in_not_restored() {
    let root = test_dir("r4-rberr-r");
    let data = test_dir("r4-rberr-d");
    let src = test_dir("r4-rberr-s");
    let ha = write_file(&root, "a.txt", b"old-a");
    let hb = write_file(&root, "b.txt", b"old-b");
    let (sa, na) = write_src(&src, "sa", b"new-a");
    let (sb, nb) = write_src(&src, "sb", b"new-b");
    let req = mk_req("r4_rberr", &root, vec![mk_modify("a.txt", ha, sa, na), mk_modify("b.txt", hb, sb, nb)]);

    let fired = Arc::new(AtomicBool::new(false));
    let f2 = Arc::clone(&fired);
    let hooks = TestHooks {
        before_move_aside: Some(Arc::new(move |k, target: &Path| {
            if k == 1 && !f2.swap(true, Ordering::SeqCst) {
                fs::write(target, b"user-edited-b").unwrap();
            }
        })),
        fail_journal_write: Some(Arc::new(|j: &journal::Journal| {
            if j.state == JournalState::RollingBack {
                return Some(io::Error::other("injected write RollingBack failure"));
            }
            None
        })),
        ..Default::default()
    };

    let err = writer(hooks).apply(&data, &req).unwrap_err();
    match err {
        WritebackError::Unfinished { conflicts, cause, not_restored, .. } => {
            assert_eq!(conflicts, vec![Conflict { path: "b.txt".to_string(), reason: ConflictReason::ChangedBeforeRename }]);
            assert!(not_restored.contains(&"a.txt".to_string()), "not_restored must list unrestored op a.txt; got {not_restored:?}");
            assert!(cause.as_deref().is_some_and(|c| c.contains("rollback failed")), "cause must mention rollback failure; got {cause:?}");
        }
        other => panic!("expected Err(Unfinished), got {other:?}"),
    }

    let recs = plain_writer().recover(&data).unwrap();
    assert_eq!(recs.len(), 1);
    assert!(!recs[0].forward);
    assert_eq!(fs::read(root.join("a.txt")).unwrap(), b"old-a");
    assert_eq!(fs::read(root.join("b.txt")).unwrap(), b"user-edited-b");
    assert_no_tmp(&root);
}

// ======================= Item 3 (gap 5): created_dirs must be an op parent =======================

/// Item 3 (gap 5): `created_dirs` containing a user's unrelated empty directory (`emptykeep`) that
/// is not an ancestor of any op must be rejected by `recover` with `Err(Journal)` while keeping
/// `emptykeep` intact.
/// Mutation: removing `!op_parents.contains(dir)` from `validate_journal_names` must fail this test.
#[test]
fn recover_rejects_created_dirs_not_parent_of_any_op() {
    let root = test_dir("r4-cdir-r");
    let data = test_dir("r4-cdir-d");
    let src = test_dir("r4-cdir-s");
    fs::create_dir_all(root.join("emptykeep")).unwrap();
    let ha = write_file(&root, "a.txt", b"old-a");
    let (sa, na) = write_src(&src, "sa", b"new-a");
    let req = mk_req("r4_cdir", &root, vec![mk_modify("a.txt", ha, sa, na)]);

    let crash = writer(TestHooks { crash: Some(CrashPoint::AfterOp(0)), ..Default::default() }).apply(&data, &req);
    assert!(matches!(crash, Err(WritebackError::InjectedCrash(CrashPoint::AfterOp(0)))));

    let jdir = data.join("r4_cdir");
    let mut j = journal::read(&jdir).unwrap();
    j.state = JournalState::RollingBack;
    j.created_dirs = vec!["emptykeep".to_string()];
    journal::write(&jdir, &j).unwrap();

    let err = plain_writer().recover(&data).unwrap_err();
    assert!(matches!(err, WritebackError::Journal(_)), "expected Journal error, got {err:?}");
    assert!(root.join("emptykeep").is_dir(), "unrelated user directory emptykeep must remain intact");
}
