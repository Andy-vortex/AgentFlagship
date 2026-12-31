use super::*;
use crate::local::journal::{self, JournalState, blob_id_bytes};
use crate::util::test_dir;
use std::fs;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

// ---------- Rule 5: Busy retries ----------

// L5 rule 5: busy rename retries 1 + busy_retries times then rolls back everything.
#[test]
fn busy_rename_retries_then_rolls_back() {
    let root = test_dir("w16-root");
    let data = test_dir("w16-data");
    let src_dir = test_dir("w16-src");

    let h0 = write_file(&root, "a.txt", b"old0");
    let h1 = write_file(&root, "b.txt", b"old1");
    let (s0, nh0) = write_src(&src_dir, "s0", b"new0");
    let (s1, nh1) = write_src(&src_dir, "s1", b"new1");

    let req = mk_req("wb_w16", &root, vec![mk_modify("a.txt", h0, s0, nh0), mk_modify("b.txt", h1, s1, nh1)]);
    let attempts = Arc::new(AtomicU32::new(0));
    let attempts_c = Arc::clone(&attempts);
    let hooks = TestHooks {
        fail_attempt: Some(Arc::new(move |k, _attempt| {
            if k == 1 {
                let n = attempts_c.fetch_add(1, Ordering::SeqCst) + 1;
                assert!(n <= 4, "busy retry exceeded 1 + busy_retries: {n}");
                Some(busy_error())
            } else {
                None
            }
        })),
        ..Default::default()
    };

    let out = writer(hooks).apply(&data, &req).unwrap();
    assert_eq!(attempts.load(Ordering::SeqCst), 4);
    assert_eq!(out, Outcome::Busy { busy: vec!["b.txt".into()], not_restored: vec![] });
    assert_eq!(fs::read(root.join("a.txt")).unwrap(), b"old0");
    assert_eq!(fs::read(root.join("b.txt")).unwrap(), b"old1");
    assert_no_tmp(&root);
    let j = journal::read(&data.join("wb_w16")).unwrap();
    assert_eq!(j.state, JournalState::RolledBack);
    assert_eq!(j.outcome.as_deref(), Some("busy"));
}

// L5 rule 5: Writer::new() uses Tuning::DEFAULT (200 ms, 3 retries, None).
#[test]
fn default_tuning_is_200ms_three_retries() {
    let w = Writer::new();
    assert_eq!(w.tuning, Tuning::DEFAULT);
    assert_eq!(Tuning::DEFAULT.busy_delay, Duration::from_millis(200));
    assert_eq!(Tuning::DEFAULT.busy_retries, 3);
    assert_eq!(Tuning::DEFAULT.ignore_case, None);
}

// L5 rule 5: two busy attempts followed by success completes the write-back.
#[test]
fn busy_twice_then_succeeds() {
    let root = test_dir("w18-root");
    let data = test_dir("w18-data");
    let src_dir = test_dir("w18-src");

    let h = write_file(&root, "a.txt", b"old");
    let (s, nh) = write_src(&src_dir, "s", b"new");
    let req = mk_req("wb_w18", &root, vec![mk_modify("a.txt", h, s, nh)]);
    let hooks =
        TestHooks { fail_attempt: Some(Arc::new(|_k, attempt| if attempt < 2 { Some(busy_error()) } else { None })), ..Default::default() };
    let out = writer(hooks).apply(&data, &req).unwrap();
    assert!(matches!(out, Outcome::Applied(_)));
    assert_eq!(fs::read(root.join("a.txt")).unwrap(), b"new");
    assert_no_tmp(&root);
}

// L5 rule 5: on Windows a real handle opened without FILE_SHARE_DELETE causes Busy and rollback.
#[cfg(windows)]
#[test]
fn windows_real_handle_without_share_delete_is_busy() {
    use std::os::windows::fs::OpenOptionsExt;

    let root = test_dir("w19-root");
    let data = test_dir("w19-data");
    let src_dir = test_dir("w19-src");

    let h0 = write_file(&root, "a.txt", b"old0");
    let h1 = write_file(&root, "b.txt", b"old1");
    let (s0, nh0) = write_src(&src_dir, "s0", b"new0");
    let (s1, nh1) = write_src(&src_dir, "s1", b"new1");

    let req1 = mk_req(
        "wb_w19_1",
        &root,
        vec![mk_modify("a.txt", h0.clone(), s0.clone(), nh0.clone()), mk_modify("b.txt", h1.clone(), s1.clone(), nh1.clone())],
    );

    {
        let _lock = fs::OpenOptions::new().read(true).share_mode(0x1 | 0x2).open(root.join("b.txt")).unwrap();
        let writer = plain_writer();
        let out = writer.apply(&data, &req1).unwrap();
        assert_eq!(out, Outcome::Busy { busy: vec!["b.txt".into()], not_restored: vec![] });
        assert_eq!(writer.refused(), Some(32), "a sharing violation");
        assert_eq!(fs::read(root.join("a.txt")).unwrap(), b"old0");
        assert_eq!(fs::read(root.join("b.txt")).unwrap(), b"old1");
        assert_no_tmp(&root);
    }

    let req2 = mk_req("wb_w19_2", &root, vec![mk_modify("a.txt", h0, s0, nh0), mk_modify("b.txt", h1, s1, nh1)]);
    let out2 = plain_writer().apply(&data, &req2).unwrap();
    assert!(matches!(out2, Outcome::Applied(_)));
    assert_eq!(fs::read(root.join("a.txt")).unwrap(), b"new0");
    assert_eq!(fs::read(root.join("b.txt")).unwrap(), b"new1");
}

// L5 rule 5: busy during rollback leaves the journal RollingBack so recover can finish later.
#[test]
fn busy_during_rollback_leaves_the_journal_for_recover() {
    let root = test_dir("w20-root");
    let data = test_dir("w20-data");
    let src_dir = test_dir("w20-src");

    let h0 = write_file(&root, "a.txt", b"old0");
    let h1 = write_file(&root, "b.txt", b"old1");
    let h2 = write_file(&root, "c.txt", b"old2");
    let (s0, nh0) = write_src(&src_dir, "s0", b"new0");
    let (s1, nh1) = write_src(&src_dir, "s1", b"new1");
    let (s2, nh2) = write_src(&src_dir, "s2", b"new2");

    let req =
        mk_req("wb_w20", &root, vec![mk_modify("a.txt", h0, s0, nh0), mk_modify("b.txt", h1, s1, nh1), mk_modify("c.txt", h2, s2, nh2)]);
    let hit_k2 = Arc::new(AtomicU32::new(0));
    let hit_k2_c = Arc::clone(&hit_k2);
    let hooks = TestHooks {
        fail_attempt: Some(Arc::new(move |k, _attempt| {
            if k == 2 {
                hit_k2_c.store(1, Ordering::SeqCst);
                Some(busy_error())
            } else if k == 0 && hit_k2_c.load(Ordering::SeqCst) == 1 {
                Some(busy_error())
            } else {
                None
            }
        })),
        ..Default::default()
    };

    // L5-R3 ruling A: non-final journal (RollingBack) must return Err(WritebackError::Unfinished).
    let err = writer(hooks).apply(&data, &req).unwrap_err();
    match err {
        WritebackError::Unfinished { conflicts, cause, not_restored, .. } => {
            assert!(conflicts.is_empty(), "unexpected conflicts: {conflicts:?}");
            assert!(cause.as_deref().is_some_and(|c| c.contains("busy: c.txt")), "expected busy: c.txt in cause, got {cause:?}");
            assert_eq!(not_restored, vec!["a.txt".to_string()]);
        }
        other => panic!("expected Unfinished, got {other:?}"),
    }
    assert_eq!(journal::read(&data.join("wb_w20")).unwrap().state, JournalState::RollingBack);
    assert_eq!(fs::read(root.join("a.txt")).unwrap(), b"new0");
    assert_eq!(fs::read(root.join("b.txt")).unwrap(), b"old1");
    assert_eq!(fs::read(root.join("c.txt")).unwrap(), b"old2");

    let recs = plain_writer().recover(&data).unwrap();
    assert_eq!(recs.len(), 1);
    assert!(!recs[0].forward);
    assert_eq!(fs::read(root.join("a.txt")).unwrap(), b"old0");
    assert_eq!(fs::read(root.join("b.txt")).unwrap(), b"old1");
    assert_eq!(fs::read(root.join("c.txt")).unwrap(), b"old2");
    assert_no_tmp(&root);
}

// ---------- Rule 6: Path safety ----------

// L5 rule 6: every unsafe path spelling is refused before touching disk or creating a journal.
#[test]
fn unsafe_paths_are_refused_before_anything() {
    let root = test_dir("w21-root");
    let data = test_dir("w21-data");
    let src_dir = test_dir("w21-src");
    let (s, nh) = write_src(&src_dir, "s", b"payload");
    let before = snapshot(&root);

    let cases = [
        "/abs",
        "C:/x",
        "\\\\srv\\x",
        "a/../b",
        "a//b",
        "./a",
        "a\\b",
        "a:b",
        "a./b",
        "a /b",
        "con",
        "docs/NUL.txt",
        "Com1.md",
        "lpt9",
        "CONOUT$",
        "COM\u{00b9}",
        ".git/config",
        "sub/.GIT/x",
        ".agentoffice-x.tmp",
        "x\0y",
        "",
    ];
    for (idx, bad) in cases.iter().enumerate() {
        let id = format!("wb_w21_{idx}");
        let req = mk_req(&id, &root, vec![mk_add(bad, s.clone(), nh.clone())]);
        let out = plain_writer().apply(&data, &req).unwrap();
        assert_eq!(
            out,
            Outcome::Refused(vec![Refusal { path: (*bad).to_string(), reason: RefusalReason::UnsafePath }]),
            "case {idx} ({bad:?}) must be refused as UnsafePath"
        );
        assert_eq!(snapshot(&root), before);
        assert!(!data.join(&id).exists());
    }
}

// L5 rule 6: sensitive filenames are refused unless explicitly listed in allow_sensitive.
#[test]
fn sensitive_names_need_an_explicit_allow() {
    let root = test_dir("w22-root");
    let data = test_dir("w22-data");
    let src_dir = test_dir("w22-src");
    let (s, nh) = write_src(&src_dir, "s", b"KEY=1\n");

    let req1 = mk_req("wb_w22_1", &root, vec![mk_add(".env", s.clone(), nh.clone())]);
    assert_eq!(
        plain_writer().apply(&data, &req1).unwrap(),
        Outcome::Refused(vec![Refusal { path: ".env".into(), reason: RefusalReason::Sensitive }])
    );
    assert!(!root.join(".env").exists());

    let mut req2 = mk_req("wb_w22_2", &root, vec![mk_add(".env", s, nh)]);
    req2.allow_sensitive.insert(".env".into());
    assert!(matches!(plain_writer().apply(&data, &req2).unwrap(), Outcome::Applied(_)));
    assert_eq!(fs::read(root.join(".env")).unwrap(), b"KEY=1\n");
}

// L5 rule 6: a target that is a symlink or Windows junction is refused as Link.
#[test]
fn a_target_that_is_a_link_is_refused() {
    let root = test_dir("w23-root");
    let data = test_dir("w23-data");
    let outside = test_dir("w23-outside");
    let src_dir = test_dir("w23-src");

    let h_out = write_file(&outside, "t.txt", b"outside-secret");
    let (s, nh) = write_src(&src_dir, "s", b"overwrite");
    let target = root.join("link_target");

    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(outside.join("t.txt"), &target).unwrap();
    }
    #[cfg(windows)]
    {
        if let Err(e) = std::os::windows::fs::symlink_file(outside.join("t.txt"), &target) {
            if e.raw_os_error() == Some(1314) {
                make_junction(&target, &outside);
            } else {
                panic!("symlink_file failed unexpectedly: {e}");
            }
        }
    }

    let req = mk_req("wb_w23", &root, vec![mk_modify("link_target", h_out, s, nh)]);
    let out = plain_writer().apply(&data, &req).unwrap();
    assert_eq!(out, Outcome::Refused(vec![Refusal { path: "link_target".into(), reason: RefusalReason::Link }]));
    assert_eq!(fs::read(outside.join("t.txt")).unwrap(), b"outside-secret");
    assert!(fs::symlink_metadata(&target).unwrap().file_type().is_symlink());
}

// L5 rule 6: a parent symlink or junction pointing outside the root is refused.
#[test]
fn a_parent_link_or_junction_pointing_outside_is_refused() {
    let root = test_dir("w24-root");
    let data = test_dir("w24-data");
    let outside = test_dir("w24-outside");
    let src_dir = test_dir("w24-src");

    make_dir_link(&root.join("p"), &outside);
    let (s, nh) = write_src(&src_dir, "s", b"escape");
    let req = mk_req("wb_w24", &root, vec![mk_add("p/new.txt", s, nh)]);
    let out = plain_writer().apply(&data, &req).unwrap();
    match out {
        Outcome::Refused(ref rs) => {
            assert_eq!(rs.len(), 1);
            assert!(matches!(rs[0].reason, RefusalReason::Link | RefusalReason::OutsideRoot), "got {rs:?}");
        }
        other => panic!("expected Refused, got {other:?}"),
    }
    assert!(!outside.join("new.txt").exists());
}

// L5 rule 6: swapping a parent directory for a link/junction mid-apply is caught and rolled back.
#[test]
fn a_parent_swapped_for_a_junction_mid_apply_is_caught() {
    let root = test_dir("w25-root");
    let data = test_dir("w25-data");
    let outside = test_dir("w25-outside");
    let src_dir = test_dir("w25-src");

    let h0 = write_file(&root, "a.txt", b"old0");
    fs::create_dir(root.join("p")).unwrap();
    let (s0, nh0) = write_src(&src_dir, "s0", b"new0");
    let (s1, nh1) = write_src(&src_dir, "s1", b"escape");

    let req = mk_req("wb_w25", &root, vec![mk_modify("a.txt", h0, s0, nh0), mk_add("p/new.txt", s1, nh1)]);
    let root_c = root.to_path_buf();
    let out_c = outside.to_path_buf();
    let swapped = Arc::new(AtomicU32::new(0));
    let swapped_c = Arc::clone(&swapped);
    let hooks = TestHooks {
        before_move_aside: Some(Arc::new(move |k, _t| {
            if k == 0 && swapped_c.fetch_add(1, Ordering::SeqCst) == 0 {
                fs::rename(root_c.join("p"), root_c.join("p_moved")).unwrap();
                make_dir_link(&root_c.join("p"), &out_c);
            }
        })),
        ..Default::default()
    };

    let res = writer(hooks).apply(&data, &req);
    assert!(!matches!(res, Ok(Outcome::Applied(_))), "must not apply through swapped parent: {res:?}");
    assert!(fs::read_dir(&outside).unwrap().next().is_none());
    assert_eq!(fs::read(root.join("a.txt")).unwrap(), b"old0");
}

// L5 rule 6: verify Windows directory junctions report is_symlink() == true in std.
#[cfg(windows)]
#[test]
fn junctions_report_as_links_on_windows() {
    let root = test_dir("w26-root");
    let target = test_dir("w26-target");
    let junc = root.join("j");
    make_junction(&junc, &target);
    assert!(fs::symlink_metadata(&junc).unwrap().file_type().is_symlink());
}

// L5 rule 6: MODE_LINK and MODE_SUBMODULE refuse the entire request, writing nothing.
#[test]
fn link_and_submodule_modes_refuse_the_whole_request() {
    let root = test_dir("w27-root");
    let data = test_dir("w27-data");
    let src_dir = test_dir("w27-src");
    let (s0, nh0) = write_src(&src_dir, "s0", b"ok");
    let (s1, nh1) = write_src(&src_dir, "s1", b"link-body");

    let mut link_op = mk_add("sym", s1.clone(), nh1.clone());
    link_op.new_mode = Some(MODE_LINK);
    let req1 = mk_req("wb_w27_link", &root, vec![mk_add("good.txt", s0.clone(), nh0.clone()), link_op]);
    let out1 = plain_writer().apply(&data, &req1).unwrap();
    assert_eq!(out1, Outcome::Refused(vec![Refusal { path: "sym".into(), reason: RefusalReason::SymlinkMode }]));
    assert!(!root.join("good.txt").exists());

    let mut sub_op = mk_add("sub", s1, nh1);
    sub_op.new_mode = Some(MODE_SUBMODULE);
    let req2 = mk_req("wb_w27_sub", &root, vec![mk_add("good.txt", s0, nh0), sub_op]);
    let out2 = plain_writer().apply(&data, &req2).unwrap();
    assert_eq!(out2, Outcome::Refused(vec![Refusal { path: "sub".into(), reason: RefusalReason::Submodule }]));
    assert!(!root.join("good.txt").exists());
}

// L5 rule 6: source file hash mismatch refuses the request before touching disk.
#[test]
fn source_hash_mismatch_refuses() {
    let root = test_dir("w28-root");
    let data = test_dir("w28-data");
    let src_dir = test_dir("w28-src");
    let (s, _real_nh) = write_src(&src_dir, "s", b"actual-bytes");
    let wrong_nh = blob_id_bytes(b"different-bytes");

    let req = mk_req("wb_w28", &root, vec![mk_add("a.txt", s, wrong_nh)]);
    let out = plain_writer().apply(&data, &req).unwrap();
    assert_eq!(out, Outcome::Refused(vec![Refusal { path: "a.txt".into(), reason: RefusalReason::SourceMismatch }]));
    assert!(!root.join("a.txt").exists());
}

// L5 rule 6: duplicate paths and invalid field combinations or request ids are refused.
#[test]
fn duplicates_and_bad_field_combinations_are_refused() {
    let root = test_dir("w29-root");
    let data = test_dir("w29-data");
    let src_dir = test_dir("w29-src");
    let (s, nh) = write_src(&src_dir, "s", b"data");

    // Duplicate path.
    let req_dup = mk_req("wb_w29_dup", &root, vec![mk_add("a.txt", s.clone(), nh.clone()), mk_add("a.txt", s.clone(), nh.clone())]);
    let out_dup = plain_writer().apply(&data, &req_dup).unwrap();
    assert!(matches!(out_dup, Outcome::Refused(ref rs) if rs.iter().any(|r| r.reason == RefusalReason::Duplicate)));

    // Add with old_hash.
    let mut bad_add = mk_add("b.txt", s.clone(), nh.clone());
    bad_add.old_hash = Some(nh.clone());
    let out_add = plain_writer().apply(&data, &mk_req("wb_w29_add", &root, vec![bad_add])).unwrap();
    assert!(matches!(out_add, Outcome::Refused(ref rs) if rs.iter().any(|r| matches!(r.reason, RefusalReason::BadRequest(_)))));

    // Delete with new_source.
    let mut bad_del = mk_delete("c.txt", nh.clone());
    bad_del.new_source = Some(s.clone());
    let out_del = plain_writer().apply(&data, &mk_req("wb_w29_del", &root, vec![bad_del])).unwrap();
    assert!(matches!(out_del, Outcome::Refused(ref rs) if rs.iter().any(|r| matches!(r.reason, RefusalReason::BadRequest(_)))));

    // Invalid id "../x".
    let out_id = plain_writer().apply(&data, &mk_req("../x", &root, vec![mk_add("d.txt", s, nh)])).unwrap();
    assert!(matches!(out_id, Outcome::Refused(ref rs) if rs.iter().any(|r| matches!(r.reason, RefusalReason::BadRequest(_)))));
}

// L9CK2R2 #4: `Writer::look` returns `Conflicts([])` on clean requests without touching disk or
// probing hard links, and returns the exact same `Conflict` list as `apply` when conflicts exist.
#[test]
fn look_matches_apply_conflicts_and_never_touches_user_folder() {
    let root = test_dir("l9ck2r2-look-root");
    let data = test_dir("l9ck2r2-look-data");
    let src_dir = test_dir("l9ck2r2-look-src");
    let replaced = test_dir("l9ck2r2-look-replaced");

    let h_a = write_file(&root, "a.txt", b"old-a");
    let h_b = write_file(&root, "b.txt", b"old-b");
    let h_d = write_file(&root, "d.txt", b"old-d");
    let (s_a, nh_a) = write_src(&src_dir, "sa", b"new-a");
    let (s_c, nh_c) = write_src(&src_dir, "sc", b"new-c");
    let (s_d, nh_d) = write_src(&src_dir, "sd", b"new-d");

    // Part A: clean request -> Conflicts([]), no probes, no disk changes, journal & replaced clean.
    let mut mod_a = mk_modify("a.txt", h_a.clone(), s_a.clone(), nh_a.clone());
    mod_a.keep_replaced = true;
    let mut clean_req = mk_req("wb_look_clean", &root, vec![mod_a, mk_modify("d.txt", h_d.clone(), s_d.clone(), nh_d.clone())]);
    clean_req.replaced_dir = Some(replaced.clone());

    let snap_before = snapshot(&root);
    let root_mtime_before = fs::metadata(&root).unwrap().modified().unwrap();
    let hooks = TestHooks {
        before_probe_link: Some(Arc::new(|dir, dst| panic!("look must never probe hard links: {dir} {dst:?}"))),
        ..Default::default()
    };
    let out_clean = writer(hooks).look_only(&data, &clean_req).unwrap();
    assert_eq!(out_clean, Outcome::Conflicts(Vec::new()));
    assert_eq!(snapshot(&root), snap_before);
    assert_eq!(fs::metadata(&root).unwrap().modified().unwrap(), root_mtime_before);
    assert_no_tmp(&root);
    assert!(!data.join("wb_look_clean").exists(), "look journal dir must be cleaned up");
    assert!(!replaced.join("wb_look_clean").exists(), "look must not write replaced backup");

    // Part B: conflicts -> `look` and `apply` return the exact same list on the same fixture.
    fs::write(root.join("a.txt"), b"user-edited-a").unwrap();
    fs::remove_file(root.join("b.txt")).unwrap();
    fs::write(root.join("c.txt"), b"user-created-c").unwrap();
    let changes =
        vec![mk_modify("a.txt", h_a, s_a, nh_a), mk_delete("b.txt", h_b), mk_add("c.txt", s_c, nh_c), mk_modify("d.txt", h_d, s_d, nh_d)];
    let snap_conflict = snapshot(&root);
    let out_look = plain_writer().look_only(&data, &mk_req("wb_look_cmp", &root, changes.clone())).unwrap();
    assert_eq!(snapshot(&root), snap_conflict);
    assert!(!data.join("wb_look_cmp").exists());
    let out_apply = plain_writer().apply(&data, &mk_req("wb_apply_cmp", &root, changes)).unwrap();
    assert_eq!(out_look, out_apply);
    assert!(matches!(out_look, Outcome::Conflicts(ref list) if list.len() == 3), "{out_look:?}");
}

// L9CK2R3 #1: a `look_only` staging dir killed mid-way (non-empty `pre/`, no `journal.json`) must
// carry `journal.discarded` from creation so `is_leftover_journal_dir` / `recover_each` discards it
// cleanly without producing any `UNREADABLE` fate.
#[test]
fn look_only_mid_crash_leaves_discardable_dir_cleaned_by_recovery() {
    let root = test_dir("l9ck2r3-mid-root");
    let data = test_dir("l9ck2r3-mid-data");
    let src_dir = test_dir("l9ck2r3-mid-src");

    // Part A: unmarked dir with non-empty `pre/` and no `journal.json` is NOT considered leftover.
    let unmarked = data.join("wb_unmarked-look");
    fs::create_dir_all(unmarked.join("pre")).unwrap();
    fs::write(unmarked.join("pre/0"), b"old").unwrap();
    assert!(!crate::local::writeback::is_leftover_journal_dir(&unmarked));
    let res_unmarked = plain_writer().recover_each(&data, |_| true).unwrap();
    assert_eq!(res_unmarked.len(), 1);
    assert_eq!(res_unmarked[0].0, "wb_unmarked-look");
    assert!(matches!(res_unmarked[0].1, Err(WritebackError::Journal(ref why)) if why == crate::local::writeback::UNREADABLE));
    assert!(unmarked.exists(), "unmarked dir must not be silently deleted");
    fs::remove_dir_all(&unmarked).unwrap();

    // Part B: marked dir (`journal.discarded` + non-empty `pre/`, no `journal.json`) IS leftover
    // and is deleted by `recover_each` with no entry in the result.
    let marked = data.join("wb_marked-look");
    fs::create_dir_all(marked.join("pre")).unwrap();
    fs::write(marked.join("pre/0"), b"old").unwrap();
    fs::write(marked.join("journal.discarded"), b"").unwrap();
    assert!(crate::local::writeback::is_leftover_journal_dir(&marked));
    let res_marked = plain_writer().recover_each(&data, |_| true).unwrap();
    assert!(res_marked.is_empty(), "marked look dir must produce no recovery entry: {res_marked:?}");
    assert!(!marked.exists(), "marked look dir must be removed by recover_each");

    // Part C: real `look_only` killed right after capturing `pre/0` must have written
    // `journal.discarded` already, so recovery deletes it with no fate.
    let h_a = write_file(&root, "a.txt", b"old-a");
    let (s_a, nh_a) = write_src(&src_dir, "sa", b"new-a");
    let req = mk_req("wb_mid-look", &root, vec![mk_modify("a.txt", h_a, s_a, nh_a)]);
    let hooks = TestHooks { crash_after_pre: true, ..Default::default() };
    let crashed = writer(hooks).look_only(&data, &req);
    assert!(matches!(crashed, Err(WritebackError::Journal(_))), "{crashed:?}");

    let mid = data.join("wb_mid-look");
    assert!(mid.join("pre/0").is_file(), "pre/0 should exist at crash point");
    assert!(!mid.join("journal.json").exists(), "look_only must never write journal.json");
    assert!(mid.join("journal.discarded").is_file(), "look_only must write journal.discarded before capturing pre-images");
    assert!(crate::local::writeback::is_leftover_journal_dir(&mid));

    let res_mid = plain_writer().recover_each(&data, |_| true).unwrap();
    assert!(res_mid.is_empty(), "crashed look_only dir must produce no recovery entry: {res_mid:?}");
    assert!(!mid.exists(), "crashed look_only dir must be removed by recover_each");
}
