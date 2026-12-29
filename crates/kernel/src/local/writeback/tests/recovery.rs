use super::*;
use crate::local::evidence_tests::refuse_writes;
use crate::local::journal::{self, JournalState, blob_id_file};
use crate::util::test_dir;
use std::fs;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

// ---------- Rule 7: Crash recovery ----------

// L5 rule 7: crashing mid-write with no user edits completes forward on recover.
#[test]
fn recover_after_a_crash_mid_write_completes_forward() {
    let root = test_dir("w30-root");
    let data = test_dir("w30-data");
    let src_dir = test_dir("w30-src");

    let h0 = write_file(&root, "a.txt", b"old0");
    let h1 = write_file(&root, "b.txt", b"old1");
    let h2 = write_file(&root, "c.txt", b"old2");
    let (s0, nh0) = write_src(&src_dir, "s0", b"new0");
    let (s1, nh1) = write_src(&src_dir, "s1", b"new1");
    let (s2, nh2) = write_src(&src_dir, "s2", b"new2");

    let req =
        mk_req("wb_w30", &root, vec![mk_modify("a.txt", h0, s0, nh0), mk_modify("b.txt", h1, s1, nh1), mk_modify("c.txt", h2, s2, nh2)]);
    let hooks = TestHooks { crash: Some(CrashPoint::AfterOp(0)), ..Default::default() };
    assert!(matches!(writer(hooks).apply(&data, &req), Err(WritebackError::InjectedCrash(CrashPoint::AfterOp(0)))));

    let recs = plain_writer().recover(&data).unwrap();
    assert_eq!(recs.len(), 1);
    assert!(recs[0].forward);
    assert_eq!(recs[0].completed, vec!["b.txt".to_string(), "c.txt".to_string()]);
    assert_eq!(fs::read(root.join("a.txt")).unwrap(), b"new0");
    assert_eq!(fs::read(root.join("b.txt")).unwrap(), b"new1");
    assert_eq!(fs::read(root.join("c.txt")).unwrap(), b"new2");
    assert_no_tmp(&root);
    let j = journal::read(&data.join("wb_w30")).unwrap();
    assert_eq!(j.state, JournalState::Recovered);
    assert_eq!(j.outcome.as_deref(), Some("forward"));
}

// L5 rule 7: crash after move-aside before place recovers cleanly (both forward and restore).
#[test]
fn recover_after_moved_aside_before_placed() {
    // Round 1: no user edit -> completes forward.
    {
        let root = test_dir("w30a-1-root");
        let data = test_dir("w30a-1-data");
        let src_dir = test_dir("w30a-1-src");

        let h0 = write_file(&root, "a.txt", b"old0");
        let h1 = write_file(&root, "b.txt", b"old1");
        let (s0, nh0) = write_src(&src_dir, "s0", b"new0");
        let (s1, nh1) = write_src(&src_dir, "s1", b"new1");
        let req = mk_req("wb_w30a_1", &root, vec![mk_modify("a.txt", h0, s0, nh0), mk_modify("b.txt", h1, s1, nh1)]);
        let hooks = TestHooks { crash: Some(CrashPoint::AfterMovedAside(1)), ..Default::default() };
        assert!(matches!(writer(hooks).apply(&data, &req), Err(WritebackError::InjectedCrash(_))));

        let recs = plain_writer().recover(&data).unwrap();
        assert_eq!(recs.len(), 1);
        assert!(recs[0].forward);
        assert_eq!(fs::read(root.join("a.txt")).unwrap(), b"new0");
        assert_eq!(fs::read(root.join("b.txt")).unwrap(), b"new1");
        assert_no_tmp(&root);
    }

    // Round 2: user edits op 0 after crash -> restore (op 0 kept, op 1 restored from O).
    {
        let root = test_dir("w30a-2-root");
        let data = test_dir("w30a-2-data");
        let src_dir = test_dir("w30a-2-src");

        let h0 = write_file(&root, "a.txt", b"old0");
        let h1 = write_file(&root, "b.txt", b"old1");
        let (s0, nh0) = write_src(&src_dir, "s0", b"new0");
        let (s1, nh1) = write_src(&src_dir, "s1", b"new1");
        let req = mk_req("wb_w30a_2", &root, vec![mk_modify("a.txt", h0, s0, nh0), mk_modify("b.txt", h1, s1, nh1)]);
        let hooks = TestHooks { crash: Some(CrashPoint::AfterMovedAside(1)), ..Default::default() };
        assert!(matches!(writer(hooks).apply(&data, &req), Err(WritebackError::InjectedCrash(_))));

        fs::write(root.join("a.txt"), b"user").unwrap();
        let recs = plain_writer().recover(&data).unwrap();
        assert_eq!(recs.len(), 1);
        assert!(!recs[0].forward);
        assert_eq!(fs::read(root.join("a.txt")).unwrap(), b"user");
        assert_eq!(fs::read(root.join("b.txt")).unwrap(), b"old1");
        assert_no_tmp(&root);
    }
}

// L5 rule 7: crash after placed before verified removes O & S when O==old, or rescues O when T!=new and O==other (N3b).
#[test]
fn recover_after_placed_before_verified() {
    // Round 1: O == old -> forward completes, O and S removed.
    {
        let root = test_dir("w30b-1-root");
        let data = test_dir("w30b-1-data");
        let src_dir = test_dir("w30b-1-src");

        let h0 = write_file(&root, "a.txt", b"old0");
        let h1 = write_file(&root, "b.txt", b"old1");
        let (s0, nh0) = write_src(&src_dir, "s0", b"new0");
        let (s1, nh1) = write_src(&src_dir, "s1", b"new1");
        let req = mk_req("wb_w30b_1", &root, vec![mk_modify("a.txt", h0, s0, nh0), mk_modify("b.txt", h1, s1, nh1)]);
        let hooks = TestHooks { crash: Some(CrashPoint::AfterPlaced(1)), ..Default::default() };
        assert!(matches!(writer(hooks).apply(&data, &req), Err(WritebackError::InjectedCrash(_))));

        let recs = plain_writer().recover(&data).unwrap();
        assert_eq!(recs.len(), 1);
        assert!(recs[0].forward);
        assert_eq!(fs::read(root.join("a.txt")).unwrap(), b"new0");
        assert_eq!(fs::read(root.join("b.txt")).unwrap(), b"new1");
        assert_no_tmp(&root);
    }

    // Round 2 (N3b): T is also modified by user after crash while O holds an earlier user version -> O rescued.
    {
        let root = test_dir("w30b-2-root");
        let data = test_dir("w30b-2-data");
        let src_dir = test_dir("w30b-2-src");

        let h0 = write_file(&root, "a.txt", b"old0");
        let h1 = write_file(&root, "b.txt", b"old1");
        let (s0, nh0) = write_src(&src_dir, "s0", b"new0");
        let (s1, nh1) = write_src(&src_dir, "s1", b"new1");
        let req = mk_req("wb_w30b_2", &root, vec![mk_modify("a.txt", h0, s0, nh0), mk_modify("b.txt", h1, s1, nh1)]);
        let hooks = TestHooks { crash: Some(CrashPoint::AfterPlaced(1)), ..Default::default() };
        assert!(matches!(writer(hooks).apply(&data, &req), Err(WritebackError::InjectedCrash(_))));

        let j = journal::read(&data.join("wb_w30b_2")).unwrap();
        fs::write(root.join(&j.ops[1].old), b"user-earlier").unwrap();
        fs::write(root.join("b.txt"), b"user-later").unwrap();

        let recs = plain_writer().recover(&data).unwrap();
        assert_eq!(recs.len(), 1);
        assert!(!recs[0].forward);
        assert_eq!(fs::read(root.join("a.txt")).unwrap(), b"old0");
        assert_eq!(fs::read(root.join("b.txt")).unwrap(), b"user-later");
        assert!(!recs[0].rescued.is_empty());
        let rescued_bytes = fs::read(data.join("wb_w30b_2").join(&recs[0].rescued[0])).unwrap();
        assert_eq!(rescued_bytes, b"user-earlier");
        assert_no_tmp(&root);
    }
}

// L5 rule 7: crash inside revert (T absent, O == user) puts O back to T and restores earlier ops.
#[test]
fn recover_after_a_crash_inside_the_revert() {
    let root = test_dir("w30c-root");
    let data = test_dir("w30c-data");
    let src_dir = test_dir("w30c-src");

    let h0 = write_file(&root, "a.txt", b"old0");
    let h1 = write_file(&root, "b.txt", b"old1");
    let (s0, nh0) = write_src(&src_dir, "s0", b"new0");
    let (s1, nh1) = write_src(&src_dir, "s1", b"new1");

    let req = mk_req("wb_w30c", &root, vec![mk_modify("a.txt", h0, s0, nh0), mk_modify("b.txt", h1, s1, nh1)]);
    let hooks = TestHooks {
        crash: Some(CrashPoint::InRevert(1)),
        before_move_aside: Some(Arc::new(|k, t| {
            if k == 1 {
                fs::write(t, b"user").unwrap();
            }
        })),
        ..Default::default()
    };
    assert!(matches!(writer(hooks).apply(&data, &req), Err(WritebackError::InjectedCrash(CrashPoint::InRevert(1)))));

    let recs = plain_writer().recover(&data).unwrap();
    assert_eq!(recs.len(), 1);
    assert!(!recs[0].forward);
    assert_eq!(fs::read(root.join("a.txt")).unwrap(), b"old0");
    assert_eq!(fs::read(root.join("b.txt")).unwrap(), b"user");
    assert!(recs[0].kept_user.contains(&"b.txt".to_string()));
    assert_no_tmp(&root);
    let j = journal::read(&data.join("wb_w30c")).unwrap();
    assert_eq!(j.state, JournalState::Recovered);
    assert_eq!(j.outcome.as_deref(), Some("restored"));
}

// L5 rule 7: crash after Add linked S to T removes S and leaves T intact on recover.
#[test]
fn recover_after_an_add_was_linked_but_temp_not_removed() {
    let root = test_dir("w30d-root");
    let data = test_dir("w30d-data");
    let src_dir = test_dir("w30d-src");

    let (s, nh) = write_src(&src_dir, "s", b"brand-new");
    let req = mk_req("wb_w30d", &root, vec![mk_add("x.txt", s, nh)]);
    let hooks = TestHooks { crash: Some(CrashPoint::AfterPlaced(0)), ..Default::default() };
    assert!(matches!(writer(hooks).apply(&data, &req), Err(WritebackError::InjectedCrash(CrashPoint::AfterPlaced(0)))));

    let recs = plain_writer().recover(&data).unwrap();
    assert_eq!(recs.len(), 1);
    assert!(recs[0].forward);
    assert_eq!(fs::read(root.join("x.txt")).unwrap(), b"brand-new");
    assert_no_tmp(&root);
}

// L5 rule 7: recover with a user edit on an unwritten file restores written ops and keeps user's edit.
#[test]
fn recover_with_a_user_edit_restores_ours_and_keeps_theirs() {
    let root = test_dir("w31-root");
    let data = test_dir("w31-data");
    let src_dir = test_dir("w31-src");

    let h0 = write_file(&root, "a.txt", b"old0");
    let h1 = write_file(&root, "b.txt", b"old1");
    let h2 = write_file(&root, "c.txt", b"old2");
    let (s0, nh0) = write_src(&src_dir, "s0", b"new0");
    let (s1, nh1) = write_src(&src_dir, "s1", b"new1");
    let (s2, nh2) = write_src(&src_dir, "s2", b"new2");

    let req =
        mk_req("wb_w31", &root, vec![mk_modify("a.txt", h0, s0, nh0), mk_modify("b.txt", h1, s1, nh1), mk_modify("c.txt", h2, s2, nh2)]);
    let hooks = TestHooks { crash: Some(CrashPoint::AfterOp(1)), ..Default::default() };
    assert!(matches!(writer(hooks).apply(&data, &req), Err(WritebackError::InjectedCrash(_))));

    fs::write(root.join("c.txt"), b"user").unwrap();
    let recs = plain_writer().recover(&data).unwrap();
    assert_eq!(recs.len(), 1);
    assert!(!recs[0].forward);
    assert_eq!(recs[0].kept_user, vec!["c.txt".to_string()]);
    assert!(recs[0].restored.contains(&"a.txt".to_string()));
    assert!(recs[0].restored.contains(&"b.txt".to_string()));
    assert_eq!(fs::read(root.join("a.txt")).unwrap(), b"old0");
    assert_eq!(fs::read(root.join("b.txt")).unwrap(), b"old1");
    assert_eq!(fs::read(root.join("c.txt")).unwrap(), b"user");
    assert_no_tmp(&root);
}

// L5 rule 7: recover keeps a user edit made to an already-written file and restores the other written ones.
#[test]
fn recover_keeps_a_user_edit_on_an_already_written_file() {
    let root = test_dir("w32-root");
    let data = test_dir("w32-data");
    let src_dir = test_dir("w32-src");

    let h0 = write_file(&root, "a.txt", b"old0");
    let h1 = write_file(&root, "b.txt", b"old1");
    let h2 = write_file(&root, "c.txt", b"old2");
    let (s0, nh0) = write_src(&src_dir, "s0", b"new0");
    let (s1, nh1) = write_src(&src_dir, "s1", b"new1");
    let (s2, nh2) = write_src(&src_dir, "s2", b"new2");

    let req =
        mk_req("wb_w32", &root, vec![mk_modify("a.txt", h0, s0, nh0), mk_modify("b.txt", h1, s1, nh1), mk_modify("c.txt", h2, s2, nh2)]);
    let hooks = TestHooks { crash: Some(CrashPoint::AfterOp(1)), ..Default::default() };
    assert!(matches!(writer(hooks).apply(&data, &req), Err(WritebackError::InjectedCrash(_))));

    fs::write(root.join("a.txt"), b"user").unwrap();
    let recs = plain_writer().recover(&data).unwrap();
    assert_eq!(recs.len(), 1);
    assert!(!recs[0].forward);
    assert_eq!(fs::read(root.join("a.txt")).unwrap(), b"user");
    assert_eq!(fs::read(root.join("b.txt")).unwrap(), b"old1");
    assert_eq!(fs::read(root.join("c.txt")).unwrap(), b"old2");
    assert_no_tmp(&root);
}

// L5 rule 7: recover deletes only temp files registered in the journal, never user files with the same prefix.
#[test]
fn recover_deletes_only_registered_temp_files() {
    let root = test_dir("w33-root");
    let data = test_dir("w33-data");
    let src_dir = test_dir("w33-src");

    let h0 = write_file(&root, "a.txt", b"old0");
    let h1 = write_file(&root, "b.txt", b"old1");
    let (s0, nh0) = write_src(&src_dir, "s0", b"new0");
    let (s1, nh1) = write_src(&src_dir, "s1", b"new1");

    let req = mk_req("wb_w33", &root, vec![mk_modify("a.txt", h0, s0, nh0), mk_modify("b.txt", h1, s1, nh1)]);
    let hooks = TestHooks { crash: Some(CrashPoint::AfterStaged(1)), ..Default::default() };
    assert!(matches!(writer(hooks).apply(&data, &req), Err(WritebackError::InjectedCrash(_))));

    let j = journal::read(&data.join("wb_w33")).unwrap();
    let reg_tmp = root.join(&j.ops[1].tmp);
    assert!(reg_tmp.exists());

    fs::write(root.join(".agentoffice-user.tmp"), b"user-tmp-1").unwrap();
    fs::write(root.join(".agentoffice-0000.tmp"), b"user-tmp-2").unwrap();

    let recs = plain_writer().recover(&data).unwrap();
    assert_eq!(recs.len(), 1);
    assert!(!reg_tmp.exists());
    assert_eq!(fs::read(root.join(".agentoffice-user.tmp")).unwrap(), b"user-tmp-1");
    assert_eq!(fs::read(root.join(".agentoffice-0000.tmp")).unwrap(), b"user-tmp-2");
}

// L5 rule 7: recover continues an interrupted RollingBack journal and never goes forward.
#[test]
fn recover_continues_an_interrupted_rollback() {
    let root = test_dir("w34-root");
    let data = test_dir("w34-data");
    let src_dir = test_dir("w34-src");

    let h0 = write_file(&root, "a.txt", b"old0");
    let h1 = write_file(&root, "b.txt", b"old1");
    let h2 = write_file(&root, "c.txt", b"old2");
    let (s0, nh0) = write_src(&src_dir, "s0", b"new0");
    let (s1, nh1) = write_src(&src_dir, "s1", b"new1");
    let (s2, nh2) = write_src(&src_dir, "s2", b"new2");

    let req =
        mk_req("wb_w34", &root, vec![mk_modify("a.txt", h0, s0, nh0), mk_modify("b.txt", h1, s1, nh1), mk_modify("c.txt", h2, s2, nh2)]);
    let hooks = TestHooks {
        crash: Some(CrashPoint::InRollbackAfter(1)),
        fail_attempt: Some(Arc::new(|k, _| if k == 2 { Some(busy_error()) } else { None })),
        ..Default::default()
    };
    assert!(matches!(writer(hooks).apply(&data, &req), Err(WritebackError::InjectedCrash(CrashPoint::InRollbackAfter(1)))));

    let recs = plain_writer().recover(&data).unwrap();
    assert_eq!(recs.len(), 1);
    assert!(!recs[0].forward);
    assert_eq!(fs::read(root.join("a.txt")).unwrap(), b"old0");
    assert_eq!(fs::read(root.join("b.txt")).unwrap(), b"old1");
    assert_eq!(fs::read(root.join("c.txt")).unwrap(), b"old2");
    assert_no_tmp(&root);
}

// L5 rule 7: recover is idempotent and skips journals already in final states.
#[test]
fn recover_is_idempotent_and_skips_final_journals() {
    let root = test_dir("w35-root");
    let data = test_dir("w35-data");
    let src_dir = test_dir("w35-src");

    // One completed (Applied) write-back.
    let (sa, nha) = write_src(&src_dir, "sa", b"applied");
    let req_ok = mk_req("wb_w35_ok", &root, vec![mk_add("done.txt", sa, nha)]);
    assert!(matches!(plain_writer().apply(&data, &req_ok).unwrap(), Outcome::Applied(_)));
    let applied_before = fs::read(data.join("wb_w35_ok/journal.json")).unwrap();

    // One crashed write-back.
    let hm = write_file(&root, "m.txt", b"oldm");
    let (sm, nhm) = write_src(&src_dir, "sm", b"newm");
    let req_crash = mk_req("wb_w35_crash", &root, vec![mk_modify("m.txt", hm, sm, nhm)]);
    let hooks = TestHooks { crash: Some(CrashPoint::AfterOp(0)), ..Default::default() };
    assert!(matches!(writer(hooks).apply(&data, &req_crash), Err(WritebackError::InjectedCrash(_))));

    let first = plain_writer().recover(&data).unwrap();
    assert_eq!(first.len(), 1);
    let snap_after_first = snapshot(&root);

    let second = plain_writer().recover(&data).unwrap();
    assert!(second.is_empty());
    assert_eq!(snapshot(&root), snap_after_first);
    assert_eq!(fs::read(data.join("wb_w35_ok/journal.json")).unwrap(), applied_before);
}

// ---------- Plan Supplement P3: Three additional recovery & busy tests ----------

// L5 rule 7 (P3a): N3a (T == new, S == T, O == user) restores O back to T on recover, not rescued.
#[test]
fn recover_n3a_restores_user_version_when_crashed_after_placed() {
    let root = test_dir("p3a-root");
    let data = test_dir("p3a-data");
    let src_dir = test_dir("p3a-src");

    let h0 = write_file(&root, "a.txt", b"old0");
    let h1 = write_file(&root, "b.txt", b"old1");
    let (s0, nh0) = write_src(&src_dir, "s0", b"new0");
    let (s1, nh1) = write_src(&src_dir, "s1", b"new1");

    let req = mk_req("wb_p3a", &root, vec![mk_modify("a.txt", h0, s0, nh0), mk_modify("b.txt", h1, s1, nh1)]);
    let hooks = TestHooks {
        crash: Some(CrashPoint::AfterPlaced(1)),
        before_move_aside: Some(Arc::new(|k, t| {
            if k == 1 {
                fs::write(t, b"user-race-save").unwrap();
            }
        })),
        ..Default::default()
    };
    assert!(matches!(writer(hooks).apply(&data, &req), Err(WritebackError::InjectedCrash(CrashPoint::AfterPlaced(1)))));

    let recs = plain_writer().recover(&data).unwrap();
    assert_eq!(recs.len(), 1);
    assert!(!recs[0].forward);
    assert_eq!(fs::read(root.join("a.txt")).unwrap(), b"old0");
    assert_eq!(fs::read(root.join("b.txt")).unwrap(), b"user-race-save");
    assert!(recs[0].kept_user.contains(&"b.txt".to_string()));
    assert!(recs[0].rescued.is_empty());
    assert_no_tmp(&root);
}

// L5 rule 7 (P3b): when M6 linked O to T and crashed before removing O, recover removes O without rescuing.
#[test]
fn recover_o_same_file_as_t_removes_old_without_rescuing() {
    let root = test_dir("p3b-root");
    let data = test_dir("p3b-data");
    let src_dir = test_dir("p3b-src");

    let h0 = write_file(&root, "a.txt", b"old0");
    let h1 = write_file(&root, "b.txt", b"old1");
    let (s0, nh0) = write_src(&src_dir, "s0", b"new0");
    let (s1, nh1) = write_src(&src_dir, "s1", b"new1");

    let req = mk_req("wb_p3b", &root, vec![mk_modify("a.txt", h0, s0, nh0), mk_modify("b.txt", h1, s1, nh1)]);
    let hooks = TestHooks {
        crash: Some(CrashPoint::InRevert(1)),
        before_move_aside: Some(Arc::new(|k, t| {
            if k == 1 {
                fs::write(t, b"user-linked").unwrap();
            }
        })),
        ..Default::default()
    };
    assert!(matches!(writer(hooks).apply(&data, &req), Err(WritebackError::InjectedCrash(CrashPoint::InRevert(1)))));

    // Simulate M6 hard_link(O, T) completed, crashed right before removing O.
    let j = journal::read(&data.join("wb_p3b")).unwrap();
    fs::hard_link(root.join(&j.ops[1].old), root.join("b.txt")).unwrap();

    let recs = plain_writer().recover(&data).unwrap();
    assert_eq!(recs.len(), 1);
    assert!(!recs[0].forward);
    assert_eq!(fs::read(root.join("a.txt")).unwrap(), b"old0");
    assert_eq!(fs::read(root.join("b.txt")).unwrap(), b"user-linked");
    assert!(recs[0].rescued.is_empty());
    assert_no_tmp(&root);
}

// L5 rule 5 & 7 (P3c): busy on M3 place and subsequent O->T put-back leaves O intact for recover.
#[test]
fn busy_on_m3_and_putback_keeps_old_file_for_recover() {
    let root = test_dir("p3c-root");
    let data = test_dir("p3c-data");
    let src_dir = test_dir("p3c-src");

    let h0 = write_file(&root, "a.txt", b"old0");
    let h1 = write_file(&root, "b.txt", b"old1");
    let (s0, nh0) = write_src(&src_dir, "s0", b"new0");
    let (s1, nh1) = write_src(&src_dir, "s1", b"new1");

    let req = mk_req("wb_p3c", &root, vec![mk_modify("a.txt", h0, s0, nh0), mk_modify("b.txt", h1.clone(), s1, nh1)]);
    let k1_calls = Arc::new(AtomicU32::new(0));
    let k1_calls_c = Arc::clone(&k1_calls);
    let hooks = TestHooks {
        fail_attempt: Some(Arc::new(move |k, _attempt| {
            if k == 1 {
                let n = k1_calls_c.fetch_add(1, Ordering::SeqCst);
                // Call 0 is M2 rename(T, O) -> let it succeed; all subsequent attempts (M3 place and O->T putback) are busy.
                if n >= 1 {
                    return Some(busy_error());
                }
            }
            None
        })),
        ..Default::default()
    };

    // L5-R3 ruling A: non-final journal (RollingBack) must return Err(WritebackError::Unfinished).
    let err = writer(hooks).apply(&data, &req).unwrap_err();
    match err {
        WritebackError::Unfinished { conflicts, cause, not_restored, .. } => {
            assert!(conflicts.is_empty(), "unexpected conflicts: {conflicts:?}");
            assert!(cause.as_deref().is_some_and(|c| c.contains("busy: b.txt")), "expected busy: b.txt in cause, got {cause:?}");
            assert_eq!(not_restored, vec!["b.txt".to_string()]);
        }
        other => panic!("expected Unfinished, got {other:?}"),
    }
    let j = journal::read(&data.join("wb_p3c")).unwrap();
    assert_eq!(j.state, JournalState::RollingBack);
    assert!(!root.join("b.txt").exists());
    let old_path = root.join(&j.ops[1].old);
    assert!(old_path.exists());
    assert_eq!(blob_id_file(&old_path).unwrap().as_deref(), Some(h1.as_str()));

    let recs = plain_writer().recover(&data).unwrap();
    assert_eq!(recs.len(), 1);
    assert!(!recs[0].forward);
    assert_eq!(fs::read(root.join("a.txt")).unwrap(), b"old0");
    assert_eq!(fs::read(root.join("b.txt")).unwrap(), b"old1");
    assert!(!old_path.exists());
    assert_no_tmp(&root);
}

// A file changed since it was planned is not touched at all, not even for the moment it takes to look
// at it aside.
#[test]
fn a_changed_file_is_never_moved_aside() {
    let (root, data, src_dir) = (test_dir("w61-root"), test_dir("w61-data"), test_dir("w61-src"));
    let h0 = write_file(&root, "a.txt", b"old0");
    let h1 = write_file(&root, "b.txt", b"old1");
    let h2 = write_file(&root, "c.txt", b"old2");
    let (s0, nh0) = write_src(&src_dir, "s0", b"new0");
    let (s1, nh1) = write_src(&src_dir, "s1", b"new1");
    for (id, second) in [("wb_w61a", mk_modify("b.txt", h1.clone(), s1, nh1)), ("wb_w61b", mk_delete("b.txt", h1))] {
        fs::write(root.join("b.txt"), b"old1").unwrap();
        let moved = Arc::new(AtomicU32::new(0));
        let (user, seen) = (root.join("b.txt"), moved.clone());
        let hooks = TestHooks {
            before_verify: Some(Arc::new(move |k, _| {
                if k == 0 {
                    fs::write(&user, b"the user's").unwrap();
                } else {
                    seen.fetch_add(1, Ordering::SeqCst);
                }
            })),
            ..Default::default()
        };
        let req = mk_req(id, &root, vec![mk_modify("a.txt", h0.clone(), s0.clone(), nh0.clone()), second, mk_delete("c.txt", h2.clone())]);
        let ended = writer(hooks).apply(&data, &req).unwrap();
        assert!(matches!(&ended, Outcome::Conflicts(found) if found.len() == 1 && found[0].path == "b.txt"), "{ended:?}");
        assert_eq!(moved.load(Ordering::SeqCst), 0, "{id}: moved aside to look at it");
        assert_eq!(fs::read(root.join("a.txt")).unwrap(), b"old0");
        assert_eq!(fs::read(root.join("b.txt")).unwrap(), b"the user's");
        assert_eq!(fs::read(root.join("c.txt")).unwrap(), b"old2");
        assert_no_tmp(&root);
    }
}

// One changed file ends the whole write-back: nothing more is written, not even to be put back again.
#[test]
fn a_cut_off_write_back_is_not_carried_on_over_a_changed_file() {
    let (root, data, src_dir) = (test_dir("w62-root"), test_dir("w62-data"), test_dir("w62-src"));
    let h0 = write_file(&root, "a.txt", b"old0");
    let h1 = write_file(&root, "b.txt", b"old1");
    let (s0, nh0) = write_src(&src_dir, "s0", b"new0");
    let (s1, nh1) = write_src(&src_dir, "s1", b"new1");
    let req = mk_req("wb_w62", &root, vec![mk_modify("a.txt", h0, s0, nh0), mk_modify("b.txt", h1, s1, nh1)]);
    let hooks = TestHooks { crash: Some(CrashPoint::AfterJournal), ..Default::default() };
    writer(hooks).apply(&data, &req).unwrap_err();
    fs::write(root.join("b.txt"), b"the user's").unwrap();

    let placed = Arc::new(AtomicU32::new(0));
    let seen = placed.clone();
    let hooks = TestHooks {
        before_place: Some(Arc::new(move |_, _| {
            seen.fetch_add(1, Ordering::SeqCst);
        })),
        ..Default::default()
    };
    let recs = writer(hooks).recover(&data).unwrap();
    assert_eq!((recs.len(), recs[0].forward), (1, false));
    assert_eq!(placed.load(Ordering::SeqCst), 0, "went on writing");
    assert_eq!(fs::read(root.join("a.txt")).unwrap(), b"old0");
    assert_eq!(fs::read(root.join("b.txt")).unwrap(), b"the user's");
    assert_no_tmp(&root);
}

// The folder goes away in the middle of a recovery (a disk pulled out, a link put in its place): its
// files are not taken for deleted ones, and what stands there now is not touched.
#[test]
fn a_folder_that_goes_away_in_the_middle_of_a_recovery_is_waited_for() {
    for linked in [false, true] {
        let base = test_dir("w63-base");
        let (root, away, other) = (base.join("root"), base.join("away"), base.join("other"));
        fs::create_dir(&root).unwrap();
        fs::create_dir(&other).unwrap();
        let (data, src_dir) = (test_dir("w63-data"), test_dir("w63-src"));
        let h0 = write_file(&root, "a.txt", b"old0");
        let h1 = write_file(&root, "b.txt", b"old1");
        let (s0, nh0) = write_src(&src_dir, "s0", b"new0");
        let (s1, nh1) = write_src(&src_dir, "s1", b"new1");
        write_file(&other, "a.txt", b"new0");
        write_file(&other, "b.txt", b"new1");
        let not_ours = snapshot(&other);
        let req = mk_req("wb_w63", &root, vec![mk_modify("a.txt", h0, s0, nh0), mk_modify("b.txt", h1, s1, nh1)]);
        let hooks = TestHooks { crash: Some(CrashPoint::BeforeFinish), ..Default::default() };
        writer(hooks).apply(&data, &req).unwrap_err();

        // Both are looked at twice; the last look is at the first file, once the second is put back.
        let looks = AtomicU32::new(0);
        let (from, to, there) = (root.clone(), away.clone(), other.clone());
        let hooks = TestHooks {
            before_look: Some(Arc::new(move |_, _| {
                if looks.fetch_add(1, Ordering::SeqCst) == 3 {
                    fs::rename(&from, &to).unwrap();
                    if linked {
                        make_dir_link(&from, &there);
                    }
                }
            })),
            ..Default::default()
        };
        let each = writer(hooks).only_at(&root).recover_each(&data, |_| false).unwrap();
        assert!(away.exists(), "never went away");
        assert!(!matches!(&each[0].1, Ok(done) if done.not_restored.is_empty()), "{linked}: said to be over");
        assert_eq!(snapshot(&other), not_ours, "{linked}: another folder was changed");
        assert_eq!((fs::read(away.join("a.txt")).unwrap(), fs::read(away.join("b.txt")).unwrap()), (b"new0".to_vec(), b"old1".to_vec()));
        assert!(journal::read(&data.join("wb_w63")).unwrap().is_open(), "{linked}");

        if linked {
            fs::remove_dir(&root).or_else(|_| fs::remove_file(&root)).unwrap();
        }
        fs::rename(&away, &root).unwrap();
        let each = plain_writer().only_at(&root).recover_each(&data, |_| false).unwrap();
        assert!(each[0].1.as_ref().unwrap().kept_user.is_empty(), "{linked}: taken for the user's");
        assert_eq!((fs::read(root.join("a.txt")).unwrap(), fs::read(root.join("b.txt")).unwrap()), (b"old0".to_vec(), b"old1".to_vec()));
        assert!(!journal::read(&data.join("wb_w63")).unwrap().is_open());
        assert_no_tmp(&root);
    }
}

// The same while a write-back gives way in the kernel that began it.
#[test]
fn a_folder_that_goes_away_while_a_write_back_gives_way_is_waited_for() {
    let base = test_dir("w64-base");
    let (root, away) = (base.join("root"), base.join("away"));
    fs::create_dir(&root).unwrap();
    let (data, src_dir) = (test_dir("w64-data"), test_dir("w64-src"));
    let h0 = write_file(&root, "a.txt", b"old0");
    let h1 = write_file(&root, "b.txt", b"old1");
    let (s0, nh0) = write_src(&src_dir, "s0", b"new0");
    let (s1, nh1) = write_src(&src_dir, "s1", b"new1");
    let req = mk_req("wb_w64", &root, vec![mk_modify("a.txt", h0, s0, nh0), mk_modify("b.txt", h1, s1, nh1)]);
    let (users, from, to) = (root.join("b.txt"), root.clone(), away.clone());
    let hooks = TestHooks {
        before_verify: Some(Arc::new(move |k, _| {
            if k == 0 {
                fs::write(&users, b"the user's").unwrap();
            }
        })),
        // The first file is looked at last, to be put back.
        before_look: Some(Arc::new(move |k, _| {
            if k == 0 {
                fs::rename(&from, &to).unwrap();
            }
        })),
        ..Default::default()
    };
    let ended = writer(hooks).only_at(&root).apply(&data, &req);
    assert!(
        matches!(&ended, Err(WritebackError::Unfinished { not_restored, .. }) if not_restored.contains(&"a.txt".to_string())),
        "{ended:?}"
    );
    assert!(journal::read(&data.join("wb_w64")).unwrap().is_open());
    fs::rename(&away, &root).unwrap();
    plain_writer().only_at(&root).recover_each(&data, |_| false).unwrap();
    assert_eq!(fs::read(root.join("a.txt")).unwrap(), b"old0", "taken for deleted by the user");
    assert_eq!(fs::read(root.join("b.txt")).unwrap(), b"the user's");
    assert_no_tmp(&root);
}

// The user's program wrote in the second file while it was set aside, and it could not be given its name again, only
// this once. While nobody knows yet whether the write-back goes on or back it stops there: going on would take that
// file away as one that is done, and write the third one.
#[test]
fn a_file_that_could_not_be_put_in_order_stops_it_before_the_direction_is_chosen() {
    // As a file in use, and as a disk that fails.
    for code in if cfg!(windows) { [5, 1117] } else { [16, 5] } {
        let (root, data, src_dir) = (test_dir("w65-root"), test_dir("w65-data"), test_dir("w65-src"));
        let changes = ["a.txt", "b.txt", "c.txt"].map(|rel| {
            let old = write_file(&root, rel, format!("old {rel}").as_bytes());
            let (src, new) = write_src(&src_dir, rel, format!("new {rel}").as_bytes());
            mk_modify(rel, old, src, new)
        });
        let req = mk_req("wb_w65", &root, changes.to_vec());
        let hooks = TestHooks { crash: Some(CrashPoint::AfterPlaced(1)), ..Default::default() };
        writer(hooks).apply(&data, &req).unwrap_err();
        let aside = root.join(&journal::read(&data.join("wb_w65")).unwrap().ops[1].old);
        fs::write(&aside, "the user's").unwrap();

        let tries = AtomicU32::new(0);
        let hooks = TestHooks {
            // The first thing that is done to it, however often it is tried.
            fail_attempt: Some(Arc::new(move |k, attempt| {
                let first = k == 1 && tries.fetch_add(1, Ordering::SeqCst) == attempt;
                first.then(|| io::Error::from_raw_os_error(code))
            })),
            ..Default::default()
        };
        let each = writer(hooks).recover_each(&data, |_| true).unwrap();
        assert!(!matches!(&each[0].1, Ok(done) if done.not_restored != ["b.txt"]), "{code}: {each:?}");
        let now = ["a.txt", "b.txt", "c.txt"].map(|rel| fs::read_to_string(root.join(rel)).unwrap());
        assert_eq!(now, ["new a.txt", "new b.txt", "old c.txt"], "{code}: went on");
        let journal = journal::read(&data.join("wb_w65")).unwrap();
        assert_eq!(journal.state, journal::JournalState::Prepared, "{code}");
        assert_eq!(fs::read_to_string(&aside).unwrap(), "the user's", "{code}");

        let recs = plain_writer().recover(&data).unwrap();
        assert!(!recs[0].forward && recs[0].kept_user == ["b.txt"], "{code}: {recs:?}");
        let now = ["a.txt", "b.txt", "c.txt"].map(|rel| fs::read_to_string(root.join(rel)).unwrap());
        assert_eq!(now, ["old a.txt", "the user's", "old c.txt"], "{code}");
        assert_no_tmp(&root);
    }
}

// The last of the three cannot be taken back, and from then on the journal cannot be written either. Nothing is done to
// the others: what is not on record nobody could put in order after the next stop.
#[test]
fn a_recovery_goes_on_to_the_next_file_only_while_the_journal_can_be_written() {
    let (root, data, src_dir) = (test_dir("w66-root"), test_dir("w66-data"), test_dir("w66-src"));
    let changes = ["a.txt", "b.txt", "c.txt"].map(|rel| {
        let old = write_file(&root, rel, format!("old {rel}").as_bytes());
        let (src, new) = write_src(&src_dir, rel, format!("new {rel}").as_bytes());
        mk_modify(rel, old, src, new)
    });
    let req = mk_req("wb_w66", &root, changes.to_vec());
    writer(TestHooks { crash: Some(CrashPoint::AfterOp(2)), ..Default::default() }).apply(&data, &req).unwrap_err();
    let (full, broken) = if cfg!(windows) { (112, 1117) } else { (28, 5) };
    let name = data.file_name().unwrap().to_string_lossy().into_owned();
    let (of, worked_on) = (name.clone(), Arc::new(std::sync::Mutex::new(Vec::new())));
    let seen = Arc::clone(&worked_on);
    let hooks = TestHooks {
        before_op: Some(Arc::new(move |k, _| seen.lock().unwrap().push(k))),
        fail_attempt: Some(Arc::new(move |k, _| {
            (k == 2).then(|| {
                refuse_writes(&of, 0, usize::MAX, full);
                io::Error::from_raw_os_error(broken)
            })
        })),
        ..Default::default()
    };
    let each = writer(hooks).recover_each(&data, |_| false).unwrap();
    refuse_writes(&name, 0, 0, full);
    assert!(each[0].1.is_err(), "{each:?}");
    assert_eq!(*worked_on.lock().unwrap(), [2], "went on without a journal");
    let now = ["a.txt", "b.txt"].map(|rel| fs::read_to_string(root.join(rel)).unwrap());
    assert_eq!(now, ["new a.txt", "new b.txt"]);

    let recs = plain_writer().recover(&data).unwrap();
    assert!(recs[0].not_restored.is_empty(), "{recs:?}");
    let now = ["a.txt", "b.txt", "c.txt"].map(|rel| fs::read_to_string(root.join(rel)).unwrap());
    assert_eq!(now, ["old a.txt", "old b.txt", "old c.txt"]);
    assert_no_tmp(&root);
}
