//! Acceptance tests from L5 review and L5-R2 regression/probe/gap tests.
use super::*;
use crate::local::journal::{self, JournalState, blob_id_bytes};
use crate::util::test_dir;
use std::collections::BTreeSet;
use std::fs;
use std::io;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

fn hashes_under(dir: &Path, out: &mut BTreeSet<String>) {
    let Ok(rd) = fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let p = e.path();
        let Ok(m) = fs::symlink_metadata(&p) else { continue };
        if m.is_dir() {
            hashes_under(&p, out);
        } else if m.is_file()
            && let Ok(b) = fs::read(&p)
        {
            out.insert(blob_id_bytes(&b));
        }
    }
}

fn is_final(s: JournalState) -> bool {
    matches!(s, JournalState::Applied | JournalState::RolledBack | JournalState::Recovered)
}

// ======================= 1. Hard-link unsupported refusal (L5-R2 ruling 1) =======================

// ACC 1a (expectation updated per L5-R2 ruling 1): no hard links -> Refused(HardLinksUnsupported),
// folder byte-for-byte unchanged, no .agentoffice-* leftovers.
#[test]
fn acc_fallback_m3_does_not_clobber_a_file_created_in_the_window() {
    let root = test_dir("acc-1a-r");
    let data = test_dir("acc-1a-d");
    let src = test_dir("acc-1a-s");
    let h0 = write_file(&root, "a.txt", b"old0");
    let (s0, n0) = write_src(&src, "s0", b"new0");
    let req = mk_req("acc_1a", &root, vec![mk_modify("a.txt", h0, s0, n0)]);
    let before = snapshot(&root);
    let hooks = TestHooks {
        no_hard_links: true,
        rename: TestRename::Unsupported,
        before_place: Some(Arc::new(|k, t: &Path| {
            if k == 0 && !t.exists() {
                fs::write(t, b"user").unwrap();
            }
        })),
        ..Default::default()
    };
    let out = writer(hooks).apply(&data, &req).unwrap();
    assert_eq!(
        out,
        Outcome::Refused(vec![Refusal {
            path: String::new(),
            reason: RefusalReason::HardLinksUnsupported { dir: String::new(), message: HARD_LINKS_UNSUPPORTED_MSG.to_string() },
        }])
    );
    assert_eq!(snapshot(&root), before);
    assert_no_tmp(&root);
    assert!(!data.join("acc_1a").exists());
}

// ACC 1b (expectation updated per L5-R2 ruling 1): Add on a volume without hard links -> Refused.
#[test]
fn acc_fallback_a2_does_not_clobber_a_file_created_in_the_window() {
    let root = test_dir("acc-1b-r");
    let data = test_dir("acc-1b-d");
    let src = test_dir("acc-1b-s");
    let (s0, n0) = write_src(&src, "s0", b"new0");
    let req = mk_req("acc_1b", &root, vec![mk_add("x.txt", s0, n0)]);
    let before = snapshot(&root);
    let hooks = TestHooks {
        no_hard_links: true,
        rename: TestRename::Unsupported,
        before_place: Some(Arc::new(|k, t: &Path| {
            if k == 0 && !t.exists() {
                fs::write(t, b"user").unwrap();
            }
        })),
        ..Default::default()
    };
    let out = writer(hooks).apply(&data, &req).unwrap();
    assert_eq!(
        out,
        Outcome::Refused(vec![Refusal {
            path: String::new(),
            reason: RefusalReason::HardLinksUnsupported { dir: String::new(), message: HARD_LINKS_UNSUPPORTED_MSG.to_string() },
        }])
    );
    assert_eq!(snapshot(&root), before);
    assert_no_tmp(&root);
    assert!(!data.join("acc_1b").exists());
}

// ACC 1c (expectation updated per L5-R2 ruling 1): M6 on a volume without hard links -> Refused.
#[test]
fn acc_fallback_m6_does_not_clobber_a_file_created_in_the_window() {
    let root = test_dir("acc-1c-r");
    let data = test_dir("acc-1c-d");
    let src = test_dir("acc-1c-s");
    let h0 = write_file(&root, "a.txt", b"old0");
    let (s0, n0) = write_src(&src, "s0", b"new0");
    let req = mk_req("acc_1c", &root, vec![mk_modify("a.txt", h0, s0, n0)]);
    let before = snapshot(&root);
    let place_calls = Arc::new(AtomicU32::new(0));
    let pc = Arc::clone(&place_calls);
    let hooks = TestHooks {
        no_hard_links: true,
        rename: TestRename::Unsupported,
        before_verify: Some(Arc::new(|k, o: &Path| {
            if k == 0 {
                let mut b = fs::read(o).unwrap();
                b.extend_from_slice(b"late");
                fs::write(o, b).unwrap();
            }
        })),
        before_place: Some(Arc::new(move |k, t: &Path| {
            if k == 0 && pc.fetch_add(1, Ordering::SeqCst) == 1 && !t.exists() {
                fs::write(t, b"user2").unwrap();
            }
        })),
        ..Default::default()
    };
    let out = writer(hooks).apply(&data, &req).unwrap();
    assert_eq!(
        out,
        Outcome::Refused(vec![Refusal {
            path: String::new(),
            reason: RefusalReason::HardLinksUnsupported { dir: String::new(), message: HARD_LINKS_UNSUPPORTED_MSG.to_string() },
        }])
    );
    assert_eq!(snapshot(&root), before);
    assert_no_tmp(&root);
    assert!(!data.join("acc_1c").exists());
}

// ======================= 2. IO error after the place =======================

// ACC 2: a non-busy IO error at M4 (after the new content is placed) must not leave a mixed
// folder behind a journal that says "rolled back".
#[test]
fn acc_io_error_after_place_does_not_leave_a_mixed_folder() {
    let root = test_dir("acc-2-r");
    let data = test_dir("acc-2-d");
    let src = test_dir("acc-2-s");
    let h0 = write_file(&root, "a.txt", b"old0");
    let h1 = write_file(&root, "b.txt", b"old1");
    let (s0, n0) = write_src(&src, "s0", b"new0");
    let (s1, n1) = write_src(&src, "s1", b"new1");
    let req = mk_req("acc_2", &root, vec![mk_modify("a.txt", h0, s0, n0), mk_modify("b.txt", h1, s1, n1)]);
    let calls = Arc::new(AtomicU32::new(0));
    let c = Arc::clone(&calls);
    let hooks = TestHooks {
        fail_attempt: Some(Arc::new(move |k, attempt| {
            // op 1: call 0 = rename(T, O), call 1 = hard_link(S, T), call 2 = remove(O) at M4.
            if k == 1 && attempt == 0 && c.fetch_add(1, Ordering::SeqCst) == 2 {
                return Some(io::Error::other("injected non-busy error"));
            }
            None
        })),
        ..Default::default()
    };
    let out = writer(hooks).apply(&data, &req);
    let j = journal::read(&data.join("acc_2")).unwrap();
    let _ = plain_writer().recover(&data);
    let a = fs::read(root.join("a.txt")).unwrap();
    let b = fs::read(root.join("b.txt")).unwrap();
    let all_old = a == b"old0" && b == b"old1";
    let all_new = a == b"new0" && b == b"new1";
    assert!(
        all_old || all_new,
        "mixed folder: a={:?} b={:?}; apply={out:?}; journal state after apply {:?} outcome {:?}",
        String::from_utf8_lossy(&a),
        String::from_utf8_lossy(&b),
        j.state,
        j.outcome
    );
    assert_no_tmp(&root);
}

// ======================= 3. recover forward -> restore with a stuck put-back =======================

// ACC 3: recover's forward pass hits busy on both the place and the put-back of O (P2): the
// moved-aside original must not be orphaned under a final journal.
#[test]
fn acc_recover_forward_busy_putback_does_not_orphan_the_original() {
    let root = test_dir("acc-3-r");
    let data = test_dir("acc-3-d");
    let src = test_dir("acc-3-s");
    let h0 = write_file(&root, "a.txt", b"old0");
    let h1 = write_file(&root, "b.txt", b"old1");
    let (s0, n0) = write_src(&src, "s0", b"new0");
    let (s1, n1) = write_src(&src, "s1", b"new1");
    let req = mk_req("acc_3", &root, vec![mk_modify("a.txt", h0, s0, n0), mk_modify("b.txt", h1, s1, n1)]);
    let crash = writer(TestHooks { crash: Some(CrashPoint::AfterOp(0)), ..Default::default() }).apply(&data, &req);
    assert!(matches!(crash, Err(WritebackError::InjectedCrash(_))));

    let calls = Arc::new(AtomicU32::new(0));
    let c = Arc::clone(&calls);
    let hooks = TestHooks {
        fail_attempt: Some(Arc::new(move |k, _attempt| {
            if k == 1 && c.fetch_add(1, Ordering::SeqCst) >= 1 {
                return Some(busy_error());
            }
            None
        })),
        ..Default::default()
    };
    let recs = writer(hooks).recover(&data).unwrap();
    let j = journal::read(&data.join("acc_3")).unwrap();
    let b_present = root.join("b.txt").exists();
    let flagged = recs.iter().any(|r| r.not_restored.contains(&"b.txt".to_string()));
    assert!(b_present || (flagged && !is_final(j.state)), "b.txt is gone, not flagged not_restored and journal is {:?}: {recs:?}", j.state);
}

// ======================= 4. Tampered journal temp name =======================

// ACC 6b: a tampered journal whose registered temp name is a user file must not remove that file.
#[test]
fn acc_tampered_temp_name_does_not_remove_a_user_file() {
    let root = test_dir("acc-6b-r");
    let data = test_dir("acc-6b-d");
    let src = test_dir("acc-6b-s");
    let h0 = write_file(&root, "a.txt", b"old0");
    write_file(&root, "precious.docx", b"precious");
    let (s0, n0) = write_src(&src, "s0", b"new0");
    let req = mk_req("acc_6b", &root, vec![mk_modify("a.txt", h0, s0, n0)]);
    let r = writer(TestHooks { crash: Some(CrashPoint::AfterJournal), ..Default::default() }).apply(&data, &req);
    assert!(matches!(r, Err(WritebackError::InjectedCrash(_))));
    let jdir = data.join("acc_6b");
    let mut j = journal::read(&jdir).unwrap();
    j.ops[0].tmp = "precious.docx".into();
    journal::write(&jdir, &j).unwrap();
    let res = plain_writer().recover(&data);
    assert!(matches!(res, Err(WritebackError::Journal(_))), "expected Journal error, got {res:?}");
    assert_eq!(
        fs::read(root.join("precious.docx")).ok().as_deref(),
        Some(&b"precious"[..]),
        "user file removed by a tampered journal; recover={res:?}"
    );
    assert_eq!(fs::read(root.join("a.txt")).unwrap(), b"old0");
}

// ======================= 5. Conflict cleanup keeps earlier replaced/<id> =======================

// ACC 8: a conflicting request must not delete versions saved earlier under the same replaced/<id>.
#[test]
fn acc_conflict_cleanup_keeps_previously_replaced_versions() {
    let root = test_dir("acc-8-r");
    let data = test_dir("acc-8-d");
    let src = test_dir("acc-8-s");
    let replaced = data.join("replaced");
    fs::create_dir_all(replaced.join("acc_8")).unwrap();
    fs::write(replaced.join("acc_8").join("earlier.txt"), b"saved-earlier").unwrap();
    write_file(&root, "a.txt", b"mine");
    let (s0, n0) = write_src(&src, "s0", b"new0");
    let mut ch = mk_modify("a.txt", blob_id_bytes(b"not-mine"), s0, n0);
    ch.keep_replaced = true;
    let mut req = mk_req("acc_8", &root, vec![ch]);
    req.replaced_dir = Some(replaced.clone());
    let out = plain_writer().apply(&data.join("journal"), &req);
    assert_eq!(
        out.unwrap(),
        Outcome::Refused(vec![Refusal { path: String::new(), reason: RefusalReason::BadRequest("replaced id already exists".into()) }])
    );
    assert_eq!(
        fs::read(replaced.join("acc_8").join("earlier.txt")).ok().as_deref(),
        Some(&b"saved-earlier"[..]),
        "earlier saved user version deleted"
    );
}

// ======================= 6. L5-R2 new tests: N1 window, Add rollback, probes, gaps =======================

// L5-R2 (a1): N1 put-back window when O is known old content -> user's new T is kept, O deleted (pre/ has copy).
#[test]
fn n1_putback_window_keeps_user_file_when_old_is_known() {
    let root = test_dir("r2-n1-old-r");
    let data = test_dir("r2-n1-old-d");
    let src = test_dir("r2-n1-old-s");
    let h0 = write_file(&root, "a.txt", b"old0");
    let (s0, n0) = write_src(&src, "s0", b"new0");
    let req = mk_req("r2_n1_old", &root, vec![mk_modify("a.txt", h0, s0, n0)]);
    let crash = writer(TestHooks { crash: Some(CrashPoint::AfterMovedAside(0)), ..Default::default() }).apply(&data, &req);
    assert!(matches!(crash, Err(WritebackError::InjectedCrash(_))));

    let hooks = TestHooks {
        before_place: Some(Arc::new(|k, t: &Path| {
            if k == 0 && !t.exists() {
                fs::write(t, b"user").unwrap();
            }
        })),
        ..Default::default()
    };
    let recs = writer(hooks).recover(&data).unwrap();
    assert_eq!(recs.len(), 1);
    assert_eq!(fs::read(root.join("a.txt")).unwrap(), b"user");
    assert_eq!(fs::read(data.join("r2_n1_old").join("pre").join("0")).unwrap(), b"old0");
    assert_no_tmp(&root);
    assert!(is_final(journal::read(&data.join("r2_n1_old")).unwrap().state));
}

// L5-R2 (a2): N1 put-back window when O is user's own version -> user's new T is kept, O rescued to rescued/.
#[test]
fn n1_putback_window_keeps_user_file_and_rescues_user_old() {
    let root = test_dir("r2-n1-usr-r");
    let data = test_dir("r2-n1-usr-d");
    let src = test_dir("r2-n1-usr-s");
    let h0 = write_file(&root, "a.txt", b"old0");
    let (s0, n0) = write_src(&src, "s0", b"new0");
    let req = mk_req("r2_n1_usr", &root, vec![mk_modify("a.txt", h0, s0, n0)]);
    let crash = writer(TestHooks {
        crash: Some(CrashPoint::AfterMovedAside(0)),
        before_move_aside: Some(Arc::new(|k, t: &Path| {
            if k == 0 {
                fs::write(t, b"user-old").unwrap();
            }
        })),
        ..Default::default()
    })
    .apply(&data, &req);
    assert!(matches!(crash, Err(WritebackError::InjectedCrash(_))));

    let hooks = TestHooks {
        before_place: Some(Arc::new(|k, t: &Path| {
            if k == 0 && !t.exists() {
                fs::write(t, b"user").unwrap();
            }
        })),
        ..Default::default()
    };
    let recs = writer(hooks).recover(&data).unwrap();
    assert_eq!(recs.len(), 1);
    assert_eq!(fs::read(root.join("a.txt")).unwrap(), b"user");
    let mut found = BTreeSet::new();
    hashes_under(&data.join("r2_n1_usr").join("rescued"), &mut found);
    assert!(found.contains(&blob_id_bytes(b"user-old")), "user's moved-aside version must be in rescued/");
    assert_no_tmp(&root);
    assert!(is_final(journal::read(&data.join("r2_n1_usr")).unwrap().state));
}

// L5-R2 (b): N1 put-back window with no_hard_links=true during recover never clobbers T and
// marks not_restored under non-final journal when O cannot be placed back.
#[test]
fn n1_putback_window_without_hard_links_does_not_clobber() {
    let root = test_dir("r2-n1-nhl-r");
    let data = test_dir("r2-n1-nhl-d");
    let src = test_dir("r2-n1-nhl-s");
    let h0 = write_file(&root, "a.txt", b"old0");
    let (s0, n0) = write_src(&src, "s0", b"new0");
    let req = mk_req("r2_n1_nhl", &root, vec![mk_modify("a.txt", h0, s0, n0)]);
    let crash = writer(TestHooks { crash: Some(CrashPoint::AfterMovedAside(0)), ..Default::default() }).apply(&data, &req);
    assert!(matches!(crash, Err(WritebackError::InjectedCrash(_))));

    let hooks = TestHooks {
        no_hard_links: true,
        before_place: Some(Arc::new(|k, t: &Path| {
            if k == 0 && !t.exists() {
                fs::write(t, b"user").unwrap();
            }
        })),
        ..Default::default()
    };
    let recs = writer(hooks).recover(&data).unwrap();
    assert_eq!(recs.len(), 1);
    assert_eq!(fs::read(root.join("a.txt")).unwrap(), b"user");
    assert!(recs[0].not_restored.contains(&"a.txt".to_string()));
    assert!(!is_final(journal::read(&data.join("r2_n1_nhl")).unwrap().state));
}

// L5-R2 (c): non-busy IO error after Add A2 (before A3 finishes) rolls back both ops cleanly.
#[test]
fn io_error_after_add_place_rolls_back_cleanly() {
    let root = test_dir("r2-add-io-r");
    let data = test_dir("r2-add-io-d");
    let src = test_dir("r2-add-io-s");
    let h0 = write_file(&root, "a.txt", b"old0");
    let (s0, n0) = write_src(&src, "s0", b"new0");
    let (s1, n1) = write_src(&src, "s1", b"new1");
    let req = mk_req("r2_add_io", &root, vec![mk_modify("a.txt", h0, s0, n0), mk_add("b.txt", s1, n1)]);
    let calls = Arc::new(AtomicU32::new(0));
    let c = Arc::clone(&calls);
    let hooks = TestHooks {
        fail_attempt: Some(Arc::new(move |k, attempt| {
            // op 1 (Add): call 0 = hard_link(S, T) at A2, call 1 = remove(S) at A3.
            if k == 1 && attempt == 0 && c.fetch_add(1, Ordering::SeqCst) == 1 {
                return Some(io::Error::other("injected A3 non-busy error"));
            }
            None
        })),
        ..Default::default()
    };
    let err = writer(hooks).apply(&data, &req).unwrap_err();
    assert!(matches!(err, WritebackError::Io { .. }));
    assert_eq!(fs::read(root.join("a.txt")).unwrap(), b"old0");
    assert!(!root.join("b.txt").exists(), "Add target must be removed on rollback");
    assert_no_tmp(&root);
    let j = journal::read(&data.join("r2_add_io")).unwrap();
    assert_eq!(j.state, JournalState::RolledBack);
}

// L5-R2 ruling 1.5(a): two ops in two dirs, only the second dir lacks hard links -> Refused, first dir untouched.
#[test]
fn probe_two_dirs_second_unsupported_refuses_and_touches_nothing() {
    let root = test_dir("r2-probe-2d-r");
    let data = test_dir("r2-probe-2d-d");
    let src = test_dir("r2-probe-2d-s");
    let h0 = write_file(&root, "a.txt", b"old0");
    let h1 = write_file(&root, "sub/b.txt", b"old1");
    let (s0, n0) = write_src(&src, "s0", b"new0");
    let (s1, n1) = write_src(&src, "s1", b"new1");
    let req = mk_req("r2_probe_2d", &root, vec![mk_modify("a.txt", h0, s0, n0), mk_modify("sub/b.txt", h1, s1, n1)]);
    let before = snapshot(&root);

    let hooks = TestHooks { no_hard_links_for: Some(Arc::new(|dir| dir == "sub")), rename: TestRename::Unsupported, ..Default::default() };
    let out = writer(hooks).apply(&data, &req).unwrap();
    assert_eq!(
        out,
        Outcome::Refused(vec![Refusal {
            path: "sub".to_string(),
            reason: RefusalReason::HardLinksUnsupported { dir: "sub".to_string(), message: HARD_LINKS_UNSUPPORTED_MSG.to_string() },
        }])
    );
    assert_eq!(snapshot(&root), before);
    assert_no_tmp(&root);
    assert!(!data.join("r2_probe_2d").exists());
}

// L5-R2 ruling 1.5(b): crash right after probe link is created -> recover cleans probes, user files untouched.
#[test]
fn probe_crash_after_link_is_cleaned_by_recover_without_changing_user_files() {
    let root = test_dir("r2-probe-crash-r");
    let data = test_dir("r2-probe-crash-d");
    let src = test_dir("r2-probe-crash-s");
    let h0 = write_file(&root, "a.txt", b"old0");
    let (s0, n0) = write_src(&src, "s0", b"new0");
    let req = mk_req("r2_probe_crash", &root, vec![mk_modify("a.txt", h0, s0, n0)]);
    let before = snapshot(&root);

    let crash = writer(TestHooks { crash: Some(CrashPoint::AfterProbeLinked(0)), ..Default::default() }).apply(&data, &req);
    assert!(matches!(crash, Err(WritebackError::InjectedCrash(CrashPoint::AfterProbeLinked(0)))));

    let recs = plain_writer().recover(&data).unwrap();
    assert_eq!(recs.len(), 1);
    assert!(!recs[0].forward);
    assert_eq!(recs[0].tmp_removed.len(), 2, "both probe src and dst must be removed: {:?}", recs[0].tmp_removed);
    assert_eq!(snapshot(&root), before);
    assert_no_tmp(&root);
    assert_eq!(journal::read(&data.join("r2_probe_crash")).unwrap().state, JournalState::Recovered);
}

// L5-R2 ruling 1.5(c): probe succeeds, then op k hits Unsupported on place -> rolls back to all old, RolledBack.
#[test]
fn hard_link_unsupported_mid_apply_rolls_back_to_all_old() {
    let root = test_dir("r2-mid-unsup-r");
    let data = test_dir("r2-mid-unsup-d");
    let src = test_dir("r2-mid-unsup-s");
    let h0 = write_file(&root, "a.txt", b"old0");
    let h1 = write_file(&root, "b.txt", b"old1");
    let (s0, n0) = write_src(&src, "s0", b"new0");
    let (s1, n1) = write_src(&src, "s1", b"new1");
    let req = mk_req("r2_mid_unsup", &root, vec![mk_modify("a.txt", h0, s0, n0), mk_modify("b.txt", h1, s1, n1)]);
    let calls = Arc::new(AtomicU32::new(0));
    let c = Arc::clone(&calls);
    let hooks = TestHooks {
        fail_attempt: Some(Arc::new(move |k, attempt| {
            // op 1: call 0 = rename(T, O), call 1 = hard_link(S, T) -> inject Unsupported.
            if k == 1 && attempt == 0 && c.fetch_add(1, Ordering::SeqCst) == 1 {
                return Some(io::Error::new(io::ErrorKind::Unsupported, "mid-apply hard link unsupported"));
            }
            None
        })),
        ..Default::default()
    };
    let err = writer(hooks).apply(&data, &req).unwrap_err();
    assert!(matches!(err, WritebackError::Io { .. }));
    assert_eq!(fs::read(root.join("a.txt")).unwrap(), b"old0");
    assert_eq!(fs::read(root.join("b.txt")).unwrap(), b"old1");
    assert_no_tmp(&root);
    assert_eq!(journal::read(&data.join("r2_mid_unsup")).unwrap().state, JournalState::RolledBack);
}

// L5-R2 ruling 1.5(d): a user file starting with `.agentoffice-` (not matching 32-hex rule) is never touched.
#[test]
fn user_file_with_agentoffice_prefix_not_matching_hex_is_untouched() {
    let root = test_dir("r2-user-prefix-r");
    let data = test_dir("r2-user-prefix-d");
    let src = test_dir("r2-user-prefix-s");
    let h0 = write_file(&root, "a.txt", b"old0");
    write_file(&root, ".agentoffice-notes.txt", b"keep-notes");
    write_file(&root, ".agentoffice-ZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZ.tmp", b"keep-upper");
    let (s0, n0) = write_src(&src, "s0", b"new0");
    let req = mk_req("r2_user_prefix", &root, vec![mk_modify("a.txt", h0, s0, n0)]);
    let crash = writer(TestHooks { crash: Some(CrashPoint::AfterProbeLinked(0)), ..Default::default() }).apply(&data, &req);
    assert!(matches!(crash, Err(WritebackError::InjectedCrash(_))));

    let recs = plain_writer().recover(&data).unwrap();
    assert_eq!(recs.len(), 1);
    assert_eq!(fs::read(root.join(".agentoffice-notes.txt")).unwrap(), b"keep-notes");
    assert_eq!(fs::read(root.join(".agentoffice-ZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZ.tmp")).unwrap(), b"keep-upper");
    assert_eq!(fs::read(root.join("a.txt")).unwrap(), b"old0");

    let req2 = mk_req(
        "r2_user_prefix_2",
        &root,
        vec![mk_modify("a.txt", blob_id_bytes(b"old0"), write_src(&src, "s1", b"new1").0, blob_id_bytes(b"new1"))],
    );
    let out = plain_writer().apply(&data, &req2).unwrap();
    assert!(matches!(out, Outcome::Applied(_)));
    assert_eq!(fs::read(root.join(".agentoffice-notes.txt")).unwrap(), b"keep-notes");
    assert_eq!(fs::read(root.join(".agentoffice-ZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZ.tmp")).unwrap(), b"keep-upper");
}

// L5-R2 gap M02: user saves "user3" right before M5 moves T aside -> T stays "user3", O is rescued.
#[test]
fn m5_user_save_before_revert_move_is_kept_and_old_is_rescued() {
    let root = test_dir("r2-m02-r");
    let data = test_dir("r2-m02-d");
    let src = test_dir("r2-m02-s");
    let h0 = write_file(&root, "a.txt", b"old0");
    let (s0, n0) = write_src(&src, "s0", b"new0");
    let req = mk_req("r2_m02", &root, vec![mk_modify("a.txt", h0, s0, n0)]);
    let hooks = TestHooks {
        before_move_aside: Some(Arc::new(|k, t: &Path| {
            if k == 0 {
                fs::write(t, b"user1").unwrap();
            }
        })),
        before_revert_move: Some(Arc::new(|k, t: &Path| {
            if k == 0 {
                let _ = fs::remove_file(t);
                fs::write(t, b"user3").unwrap();
            }
        })),
        ..Default::default()
    };
    let out = writer(hooks).apply(&data, &req).unwrap();
    assert!(matches!(out, Outcome::Conflicts(_)), "{out:?}");
    assert_eq!(fs::read(root.join("a.txt")).unwrap(), b"user3");
    let mut found = BTreeSet::new();
    hashes_under(&data.join("r2_m02").join("rescued"), &mut found);
    assert!(found.contains(&blob_id_bytes(b"user1")), "O (user1) must be rescued");
    assert_no_tmp(&root);
}

// L5-R2 gap M24: during rollback cleanup, when T exists (!= new) and O is a user version, O must be rescued before deletion.
#[test]
fn rollback_cleanup_rescues_user_old_when_target_exists() {
    let root = test_dir("r2-m24-r");
    let data = test_dir("r2-m24-d");
    let src = test_dir("r2-m24-s");
    let h0 = write_file(&root, "a.txt", b"old0");
    let h1 = write_file(&root, "b.txt", b"old1");
    let (s0, n0) = write_src(&src, "s0", b"new0");
    let (s1, n1) = write_src(&src, "s1", b"new1");
    let req = mk_req("r2_m24", &root, vec![mk_modify("a.txt", h0, s0, n0), mk_modify("b.txt", h1, s1, n1)]);
    let r2 = root.to_path_buf();
    let calls = Arc::new(AtomicU32::new(0));
    let c = Arc::clone(&calls);
    let hooks = TestHooks {
        before_move_aside: Some(Arc::new(|k, t: &Path| {
            if k == 1 {
                fs::write(t, b"userB").unwrap();
            }
        })),
        before_verify: Some(Arc::new(move |k, _o: &Path| {
            if k == 1 {
                let t = r2.join("b.txt");
                let _ = fs::remove_file(&t);
                fs::write(&t, b"userC").unwrap();
            }
        })),
        fail_attempt: Some(Arc::new(move |k, attempt| {
            // op 1: call 0 = rename(T, O), call 1 = hard_link(S, T), call 2 = M5 rename(T, rtmp).
            if k == 1 && attempt == 0 && c.fetch_add(1, Ordering::SeqCst) == 2 {
                return Some(io::Error::other("injected M5 IO error to enter rollback"));
            }
            None
        })),
        ..Default::default()
    };
    let err = writer(hooks).apply(&data, &req).unwrap_err();
    assert!(matches!(err, WritebackError::Io { .. }));
    assert_eq!(fs::read(root.join("a.txt")).unwrap(), b"old0");
    assert_eq!(fs::read(root.join("b.txt")).unwrap(), b"userC");
    let mut found = BTreeSet::new();
    hashes_under(&data.join("r2_m24").join("rescued"), &mut found);
    assert!(found.contains(&blob_id_bytes(b"userB")), "O (userB) must be rescued during rollback cleanup");
    assert_no_tmp(&root);
}

// L5-R2 gap M27: remove_registered_file rescues O when its content is neither old nor new (M7 path).
#[test]
fn m7_remove_registered_file_rescues_unknown_old_content() {
    let root = test_dir("r2-m27-r");
    let data = test_dir("r2-m27-d");
    let src = test_dir("r2-m27-s");
    let h0 = write_file(&root, "a.txt", b"old0");
    let (s0, n0) = write_src(&src, "s0", b"new0");
    let req = mk_req("r2_m27", &root, vec![mk_modify("a.txt", h0, s0, n0)]);
    let hooks = TestHooks {
        before_move_aside: Some(Arc::new(|k, t: &Path| {
            if k == 0 {
                fs::write(t, b"userA").unwrap();
            }
        })),
        before_place: Some(Arc::new(|k, t: &Path| {
            if k == 0 && !t.exists() {
                fs::write(t, b"userB").unwrap();
            }
        })),
        ..Default::default()
    };
    let out = writer(hooks).apply(&data, &req).unwrap();
    assert!(matches!(out, Outcome::Conflicts(_)), "{out:?}");
    assert_eq!(fs::read(root.join("a.txt")).unwrap(), b"userB");
    let mut found = BTreeSet::new();
    hashes_under(&data.join("r2_m27").join("rescued"), &mut found);
    assert!(found.contains(&blob_id_bytes(b"userA")), "userA in O must be rescued by remove_registered_file");
    assert_no_tmp(&root);
}
