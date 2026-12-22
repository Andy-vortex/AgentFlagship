use super::*;
use crate::local::journal::{self, JournalState, OpStatus, Phase, blob_id_bytes, blob_id_file};
use crate::util::test_dir;
use std::fs;
use std::io;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

// ---------- Rule 1: Journal on disk first ----------

// L5 rule 1: journal and all pre/new images are on disk before the first user file is touched.
#[test]
fn journal_is_on_disk_before_the_first_user_file_changes() {
    let root = test_dir("w1-root");
    let data = test_dir("w1-data");
    let src_dir = test_dir("w1-src");

    let h0 = write_file(&root, "a.txt", b"old0");
    let h1 = write_file(&root, "b.txt", b"old1");
    let h2 = write_file(&root, "c.txt", b"old2");
    let before_snap = snapshot(&root);

    let (s0, nh0) = write_src(&src_dir, "s0", b"new0");
    let (s1, nh1) = write_src(&src_dir, "s1", b"new1");
    let (s2, nh2) = write_src(&src_dir, "s2", b"new2");

    let req = mk_req(
        "wb_w1",
        &root,
        vec![
            mk_modify("a.txt", h0.clone(), s0, nh0.clone()),
            mk_modify("b.txt", h1.clone(), s1, nh1.clone()),
            mk_modify("c.txt", h2.clone(), s2, nh2.clone()),
        ],
    );

    let jdir = data.join("wb_w1");
    let root_clone = root.to_path_buf();
    let before_clone = before_snap.clone();
    let checked = Arc::new(Mutex::new(false));
    let checked_c = Arc::clone(&checked);
    let expected_old = [h0, h1, h2];
    let expected_new = [nh0, nh1, nh2];

    let hooks = TestHooks {
        before_move_aside: Some(Arc::new(move |k, _t| {
            if k != 0 {
                return;
            }
            let j = journal::read(&jdir).expect("journal must already exist");
            assert_eq!(j.state, JournalState::Prepared);
            assert_eq!(j.ops.len(), 3);
            for (i, op) in j.ops.iter().enumerate() {
                assert_ne!(op.tmp, op.old);
                assert_ne!(op.tmp, op.rtmp);
                assert_ne!(op.old, op.rtmp);
                let pre = jdir.join(op.pre.as_ref().unwrap());
                let post = jdir.join(op.post.as_ref().unwrap());
                assert_eq!(blob_id_file(&pre).unwrap().unwrap(), expected_old[i]);
                assert_eq!(blob_id_file(&post).unwrap().unwrap(), expected_new[i]);
            }
            let mut cur = snapshot(&root_clone);
            cur.remove(&j.ops[0].tmp);
            assert_eq!(cur, before_clone);
            *checked_c.lock().unwrap() = true;
        })),
        ..Default::default()
    };

    let res = writer(hooks).apply(&data, &req).unwrap();
    assert!(matches!(res, Outcome::Applied(_)));
    assert!(*checked.lock().unwrap());
    assert_no_tmp(&root);
}

// L5 rule 1: crashing right after writing the journal leaves the user folder completely untouched.
#[test]
fn crash_after_journal_leaves_the_user_folder_untouched() {
    let root = test_dir("w2-root");
    let data = test_dir("w2-data");
    let src_dir = test_dir("w2-src");

    let hm = write_file(&root, "m.txt", b"oldm");
    let hd = write_file(&root, "d.txt", b"oldd");
    let before = snapshot(&root);

    let (sa, nha) = write_src(&src_dir, "sa", b"newa");
    let (sm, nhm) = write_src(&src_dir, "sm", b"newm");

    let req = mk_req("wb_w2", &root, vec![mk_add("a.txt", sa, nha), mk_modify("m.txt", hm, sm, nhm), mk_delete("d.txt", hd)]);
    let hooks = TestHooks { crash: Some(CrashPoint::AfterJournal), ..Default::default() };
    let err = writer(hooks).apply(&data, &req).unwrap_err();
    assert!(matches!(err, WritebackError::InjectedCrash(CrashPoint::AfterJournal)));
    assert_eq!(snapshot(&root), before);
    assert_no_tmp(&root);
    assert_eq!(journal::read(&data.join("wb_w2")).unwrap().state, JournalState::Prepared);
}

// ---------- Rule 2: Full comparison up front ----------

// L5 rule 2: a single mismatch aborts before any file is written and removes the journal dir.
#[test]
fn any_mismatch_writes_nothing() {
    let root = test_dir("w3-root");
    let data = test_dir("w3-data");
    let src_dir = test_dir("w3-src");

    let h0 = write_file(&root, "f0.txt", b"old0");
    let h1 = write_file(&root, "f1.txt", b"old1");
    let h2 = write_file(&root, "f2.txt", b"old2");
    // User modifies f2 before apply.
    write_file(&root, "f2.txt", b"user-changed");
    let before = snapshot(&root);

    let (s0, nh0) = write_src(&src_dir, "s0", b"new0");
    let (s1, nh1) = write_src(&src_dir, "s1", b"new1");
    let (s2, nh2) = write_src(&src_dir, "s2", b"new2");

    let req =
        mk_req("wb_w3", &root, vec![mk_modify("f0.txt", h0, s0, nh0), mk_modify("f1.txt", h1, s1, nh1), mk_modify("f2.txt", h2, s2, nh2)]);
    let out = plain_writer().apply(&data, &req).unwrap();
    assert_eq!(out, Outcome::Conflicts(vec![Conflict { path: "f2.txt".into(), reason: ConflictReason::Changed }]));
    assert_eq!(snapshot(&root), before);
    assert_no_tmp(&root);
    assert!(!data.join("wb_w3").exists());
}

// L5 rule 2: conflicts list every mismatched path in request order.
#[test]
fn conflicts_list_every_mismatch() {
    let root = test_dir("w4-root");
    let data = test_dir("w4-data");
    let src_dir = test_dir("w4-src");

    let h0 = write_file(&root, "f0.txt", b"old0");
    let h1 = write_file(&root, "f1.txt", b"old1");
    let h2 = write_file(&root, "f2.txt", b"old2");
    write_file(&root, "f0.txt", b"changed0");
    write_file(&root, "f2.txt", b"changed2");

    let (s0, nh0) = write_src(&src_dir, "s0", b"new0");
    let (s1, nh1) = write_src(&src_dir, "s1", b"new1");
    let (s2, nh2) = write_src(&src_dir, "s2", b"new2");

    let req =
        mk_req("wb_w4", &root, vec![mk_modify("f0.txt", h0, s0, nh0), mk_modify("f1.txt", h1, s1, nh1), mk_modify("f2.txt", h2, s2, nh2)]);
    let out = plain_writer().apply(&data, &req).unwrap();
    assert_eq!(
        out,
        Outcome::Conflicts(vec![
            Conflict { path: "f0.txt".into(), reason: ConflictReason::Changed },
            Conflict { path: "f2.txt".into(), reason: ConflictReason::Changed },
        ])
    );
}

// L5 rule 2: Add onto existing file and Modify/Delete/Chmod on missing files all report conflicts.
#[test]
fn add_onto_an_existing_file_and_missing_targets_conflict() {
    let root = test_dir("w5-root");
    let data = test_dir("w5-data");
    let src_dir = test_dir("w5-src");

    write_file(&root, "exist.txt", b"already");
    let before = snapshot(&root);
    let (sa, nha) = write_src(&src_dir, "sa", b"newa");
    let (sm, nhm) = write_src(&src_dir, "sm", b"newm");
    let dummy = blob_id_bytes(b"old");

    let req = mk_req(
        "wb_w5",
        &root,
        vec![
            mk_add("exist.txt", sa, nha),
            mk_modify("miss_m.txt", dummy.clone(), sm, nhm),
            mk_delete("miss_d.txt", dummy.clone()),
            mk_chmod("miss_c.txt", dummy, MODE_FILE, MODE_EXEC),
        ],
    );
    let out = plain_writer().apply(&data, &req).unwrap();
    assert_eq!(
        out,
        Outcome::Conflicts(vec![
            Conflict { path: "exist.txt".into(), reason: ConflictReason::AlreadyExists },
            Conflict { path: "miss_m.txt".into(), reason: ConflictReason::Missing },
            Conflict { path: "miss_d.txt".into(), reason: ConflictReason::Missing },
            Conflict { path: "miss_c.txt".into(), reason: ConflictReason::Missing },
        ])
    );
    assert_eq!(snapshot(&root), before);
}

// L5 rule 2: read-only target is reported as a ReadOnly conflict without modification.
#[test]
fn read_only_target_is_a_conflict() {
    let root = test_dir("w6-root");
    let data = test_dir("w6-data");
    let src_dir = test_dir("w6-src");

    let h = write_file(&root, "ro.txt", b"locked");
    let target = root.join("ro.txt");
    let mut perms = fs::metadata(&target).unwrap().permissions();
    perms.set_readonly(true);
    fs::set_permissions(&target, perms).unwrap();

    let (s, nh) = write_src(&src_dir, "s", b"new");
    let req = mk_req("wb_w6", &root, vec![mk_modify("ro.txt", h, s, nh)]);
    let out = plain_writer().apply(&data, &req).unwrap();

    let still_ro = fs::metadata(&target).unwrap().permissions().readonly();
    let content = fs::read(&target).unwrap();

    // Restore write permission so TestDir Drop can clean up on Windows.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&target, fs::Permissions::from_mode(0o644)).unwrap();
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let out = std::process::Command::new("attrib")
            .args(["-R"])
            .arg(&target)
            .creation_flags(0x0800_0000)
            .output()
            .expect("attrib -R must run");
        assert!(out.status.success());
    }

    assert_eq!(out, Outcome::Conflicts(vec![Conflict { path: "ro.txt".into(), reason: ConflictReason::ReadOnly }]));
    assert!(still_ro);
    assert_eq!(content, b"locked");
}

// L5 rule 2: hard-linked targets conflict on POSIX; on Windows (where std cannot read link count)
// the target gets new bytes while the other link keeps the old bytes.
#[test]
fn hard_linked_targets() {
    let root = test_dir("w6b-root");
    let data = test_dir("w6b-data");
    let src_dir = test_dir("w6b-src");

    let h = write_file(&root, "h.txt", b"shared-old");
    fs::hard_link(root.join("h.txt"), root.join("h2.txt")).unwrap();
    let (s, nh) = write_src(&src_dir, "s", b"new-content");
    let req = mk_req("wb_w6b", &root, vec![mk_modify("h.txt", h, s, nh)]);
    let out = plain_writer().apply(&data, &req).unwrap();

    #[cfg(unix)]
    {
        assert_eq!(out, Outcome::Conflicts(vec![Conflict { path: "h.txt".into(), reason: ConflictReason::HardLinked }]));
        assert_eq!(fs::read(root.join("h.txt")).unwrap(), b"shared-old");
        assert_eq!(fs::read(root.join("h2.txt")).unwrap(), b"shared-old");
    }
    #[cfg(windows)]
    {
        assert!(matches!(out, Outcome::Applied(_)));
        assert_eq!(fs::read(root.join("h.txt")).unwrap(), b"new-content");
        assert_eq!(fs::read(root.join("h2.txt")).unwrap(), b"shared-old");
    }
}

// ---------- Rule 3: Structural conflicts ----------

// L5 rule 3: missing parent directory absent from new_dirs is a ParentMissing conflict.
#[test]
fn parent_removed_by_the_user_is_a_conflict() {
    let root = test_dir("w7-root");
    let data = test_dir("w7-data");
    let src_dir = test_dir("w7-src");

    let (s, nh) = write_src(&src_dir, "s", b"hello");
    let req = mk_req("wb_w7", &root, vec![mk_add("a/b/new.txt", s, nh)]);
    let out = plain_writer().apply(&data, &req).unwrap();
    assert_eq!(out, Outcome::Conflicts(vec![Conflict { path: "a/b/new.txt".into(), reason: ConflictReason::ParentMissing("a".into()) }]));
    assert!(!root.join("a").exists());
}

// L5 rule 3: parent path that is a file is a ParentIsFile conflict.
#[test]
fn parent_replaced_by_a_file_is_a_conflict() {
    let root = test_dir("w8-root");
    let data = test_dir("w8-data");
    let src_dir = test_dir("w8-src");

    write_file(&root, "a", b"i am a file");
    let (s, nh) = write_src(&src_dir, "s", b"hello");
    let req = mk_req("wb_w8", &root, vec![mk_add("a/new.txt", s, nh)]);
    let out = plain_writer().apply(&data, &req).unwrap();
    assert_eq!(out, Outcome::Conflicts(vec![Conflict { path: "a/new.txt".into(), reason: ConflictReason::ParentIsFile("a".into()) }]));
    // The same one folder deeper: what is asked for lies two steps below the file.
    let (s, nh) = write_src(&src_dir, "s2", b"hello");
    let mut req = mk_req("wb_w8_deep", &root, vec![mk_add("a/b/new.txt", s, nh)]);
    req.new_dirs = ["a/b".to_string()].into();
    let out = plain_writer().apply(&data, &req).unwrap();
    assert_eq!(out, Outcome::Conflicts(vec![Conflict { path: "a/b/new.txt".into(), reason: ConflictReason::ParentIsFile("a".into()) }]));
    assert_eq!(blob_id_file(&root.join("a/b/new.txt")).unwrap(), None, "nothing is below a file");
    assert_eq!(fs::read(root.join("a")).unwrap(), b"i am a file");
}

// L5 rule 3: directories listed in new_dirs are created and recorded in created_dirs.
#[test]
fn new_dirs_are_created_and_recorded() {
    let root = test_dir("w9-root");
    let data = test_dir("w9-data");
    let src_dir = test_dir("w9-src");

    let (s, nh) = write_src(&src_dir, "s", b"nested");
    let mut req = mk_req("wb_w9", &root, vec![mk_add("n1/n2/f.txt", s, nh)]);
    req.new_dirs.insert("n1".into());
    req.new_dirs.insert("n1/n2".into());

    let out = plain_writer().apply(&data, &req).unwrap();
    assert!(matches!(out, Outcome::Applied(_)));
    assert_eq!(fs::read(root.join("n1/n2/f.txt")).unwrap(), b"nested");
    let j = journal::read(&data.join("wb_w9")).unwrap();
    assert_eq!(j.created_dirs, vec!["n1".to_string(), "n1/n2".to_string()]);
}

// ---------- Rule 4: Per-op move-aside-and-verify ----------

// L5 rule 4: temp and old files sit beside the target during apply and are gone afterwards.
#[test]
fn temp_file_sits_beside_the_target_and_is_gone_after() {
    let root = test_dir("w10-root");
    let data = test_dir("w10-data");
    let src_dir = test_dir("w10-src");

    let h = write_file(&root, "d/x.txt", b"old-x");
    let (s, nh) = write_src(&src_dir, "s", b"new-x");
    let req = mk_req("wb_w10", &root, vec![mk_modify("d/x.txt", h, s, nh)]);

    let d_dir = root.join("d");
    let jdir = data.join("wb_w10");
    let seen_before_move = Arc::new(Mutex::new(false));
    let seen_before_verify = Arc::new(Mutex::new(false));

    let d1 = d_dir.clone();
    let j1 = jdir.clone();
    let s1 = Arc::clone(&seen_before_move);
    let d2 = d_dir.clone();
    let j2 = jdir.clone();
    let s2 = Arc::clone(&seen_before_verify);

    let hooks = TestHooks {
        before_move_aside: Some(Arc::new(move |_k, _t| {
            let j = journal::read(&j1).unwrap();
            let mut names: Vec<String> =
                fs::read_dir(&d1).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
            names.sort();
            let mut expected = vec!["x.txt".to_string(), j.ops[0].tmp.clone()];
            expected.sort();
            assert_eq!(names, expected);
            assert_eq!(fs::read(d1.join(&j.ops[0].tmp)).unwrap(), b"new-x");
            *s1.lock().unwrap() = true;
        })),
        before_verify: Some(Arc::new(move |_k, _o| {
            let j = journal::read(&j2).unwrap();
            let mut names: Vec<String> =
                fs::read_dir(&d2).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
            names.sort();
            // After hard_link placement (M3), tmp is still linked until M4 removes it.
            let mut expected = vec!["x.txt".to_string(), j.ops[0].old.clone(), j.ops[0].tmp.clone()];
            expected.sort();
            assert_eq!(names, expected);
            assert_eq!(fs::read(d2.join("x.txt")).unwrap(), b"new-x");
            assert_eq!(fs::read(d2.join(&j.ops[0].old)).unwrap(), b"old-x");
            *s2.lock().unwrap() = true;
        })),
        ..Default::default()
    };

    let out = writer(hooks).apply(&data, &req).unwrap();
    assert!(matches!(out, Outcome::Applied(_)));
    assert!(*seen_before_move.lock().unwrap());
    assert!(*seen_before_verify.lock().unwrap());
    assert_no_tmp(&root);
    assert_eq!(fs::read(root.join("d/x.txt")).unwrap(), b"new-x");
}

// L5 rule 4: a user save between compare and move-aside is preserved and earlier ops roll back.
#[test]
fn a_user_save_between_compare_and_move_aside_is_kept() {
    let root = test_dir("w11-root");
    let data = test_dir("w11-data");
    let src_dir = test_dir("w11-src");

    let h0 = write_file(&root, "a.txt", b"old0");
    let h1 = write_file(&root, "b.txt", b"old1");
    let h2 = write_file(&root, "c.txt", b"old2");
    let (s0, nh0) = write_src(&src_dir, "s0", b"new0");
    let (s1, nh1) = write_src(&src_dir, "s1", b"new1");
    let (s2, nh2) = write_src(&src_dir, "s2", b"new2");

    let req =
        mk_req("wb_w11", &root, vec![mk_modify("a.txt", h0, s0, nh0), mk_modify("b.txt", h1, s1, nh1), mk_modify("c.txt", h2, s2, nh2)]);

    let hooks = TestHooks {
        before_move_aside: Some(Arc::new(|k, t| {
            if k == 1 {
                fs::write(t, b"user").unwrap();
            }
        })),
        ..Default::default()
    };

    let out = writer(hooks).apply(&data, &req).unwrap();
    assert_eq!(out, Outcome::Conflicts(vec![Conflict { path: "b.txt".into(), reason: ConflictReason::ChangedBeforeRename }]));
    assert_eq!(fs::read(root.join("a.txt")).unwrap(), b"old0");
    assert_eq!(fs::read(root.join("b.txt")).unwrap(), b"user");
    assert_eq!(fs::read(root.join("c.txt")).unwrap(), b"old2");
    assert_no_tmp(&root);
    let j = journal::read(&data.join("wb_w11")).unwrap();
    assert_eq!(j.state, JournalState::RolledBack);
    assert_eq!(j.ops[1].phase, Phase::M6);
}

// L5 rule 4: a user save right before a Delete is preserved and earlier ops roll back.
#[test]
fn a_user_save_before_a_delete_is_kept() {
    let root = test_dir("w12-root");
    let data = test_dir("w12-data");
    let src_dir = test_dir("w12-src");

    let h0 = write_file(&root, "a.txt", b"old0");
    let h1 = write_file(&root, "del.txt", b"old1");
    let (s0, nh0) = write_src(&src_dir, "s0", b"new0");

    let req = mk_req("wb_w12", &root, vec![mk_modify("a.txt", h0, s0, nh0), mk_delete("del.txt", h1)]);
    let hooks = TestHooks {
        before_move_aside: Some(Arc::new(|k, t| {
            if k == 1 {
                fs::write(t, b"user").unwrap();
            }
        })),
        ..Default::default()
    };

    let out = writer(hooks).apply(&data, &req).unwrap();
    assert_eq!(out, Outcome::Conflicts(vec![Conflict { path: "del.txt".into(), reason: ConflictReason::ChangedBeforeRename }]));
    assert_eq!(fs::read(root.join("a.txt")).unwrap(), b"old0");
    assert_eq!(fs::read(root.join("del.txt")).unwrap(), b"user");
    assert_no_tmp(&root);
    let j = journal::read(&data.join("wb_w12")).unwrap();
    assert_eq!(j.ops[1].phase, Phase::D3);
}

// L5 rule 4: rollback removes only empty directories created in this write-back.
#[test]
fn rollback_removes_only_empty_dirs_created_now() {
    let root = test_dir("w13-root");
    let data = test_dir("w13-data");
    let src_dir = test_dir("w13-src");

    fs::create_dir(root.join("keep")).unwrap();
    let h1 = write_file(&root, "m.txt", b"oldm");
    let (s0, nh0) = write_src(&src_dir, "s0", b"newa");
    let (s1, nh1) = write_src(&src_dir, "s1", b"newm");

    let mut req = mk_req("wb_w13", &root, vec![mk_add("n/a.txt", s0, nh0), mk_modify("m.txt", h1, s1, nh1)]);
    req.new_dirs.insert("n".into());

    let root_c = root.to_path_buf();
    let hooks = TestHooks {
        before_move_aside: Some(Arc::new(move |k, t| {
            if k == 1 {
                fs::write(root_c.join("n/user.txt"), b"keep-me").unwrap();
                fs::write(t, b"user-m").unwrap();
            }
        })),
        ..Default::default()
    };

    let out = writer(hooks).apply(&data, &req).unwrap();
    assert!(matches!(out, Outcome::Conflicts(_)));
    assert!(!root.join("n/a.txt").exists());
    assert_eq!(fs::read(root.join("n/user.txt")).unwrap(), b"keep-me");
    assert!(root.join("n").is_dir());
    assert!(root.join("keep").is_dir());
}

// L5 rule 4: POSIX preserves mode bits on Modify, sets exec on Add/Chmod.
#[cfg(unix)]
#[test]
fn posix_exec_bit_and_permissions() {
    use std::os::unix::fs::PermissionsExt;
    let root = test_dir("w14-root");
    let data = test_dir("w14-data");
    let src_dir = test_dir("w14-src");

    let hm = write_file(&root, "mod.txt", b"oldm");
    fs::set_permissions(root.join("mod.txt"), fs::Permissions::from_mode(0o640)).unwrap();
    let hc = write_file(&root, "ch.sh", b"echo hi");
    fs::set_permissions(root.join("ch.sh"), fs::Permissions::from_mode(0o644)).unwrap();

    let (sa, nha) = write_src(&src_dir, "sa", b"#!/bin/sh\n");
    let (sm, nhm) = write_src(&src_dir, "sm", b"newm");

    let mut add_exec = mk_add("run.sh", sa, nha);
    add_exec.new_mode = Some(MODE_EXEC);
    let req = mk_req("wb_w14", &root, vec![add_exec, mk_modify("mod.txt", hm, sm, nhm), mk_chmod("ch.sh", hc, MODE_FILE, MODE_EXEC)]);
    let out = plain_writer().apply(&data, &req).unwrap();
    assert!(matches!(out, Outcome::Applied(_)));
    assert_ne!(fs::metadata(root.join("run.sh")).unwrap().permissions().mode() & 0o111, 0);
    assert_eq!(fs::metadata(root.join("mod.txt")).unwrap().permissions().mode() & 0o777, 0o640);
    assert_eq!(fs::metadata(root.join("ch.sh")).unwrap().permissions().mode() & 0o777, 0o755);
    assert_eq!(fs::read(root.join("ch.sh")).unwrap(), b"echo hi");
}

// L5 rule 4: Windows treats mode changes as no-op and writes content cleanly.
#[cfg(windows)]
#[test]
fn windows_modes_are_content_only() {
    let root = test_dir("w14w-root");
    let data = test_dir("w14w-data");
    let src_dir = test_dir("w14w-src");

    let hm = write_file(&root, "mod.txt", b"oldm");
    let hc = write_file(&root, "ch.sh", b"echo hi");
    let (sa, nha) = write_src(&src_dir, "sa", b"#!/bin/sh\n");
    let (sm, nhm) = write_src(&src_dir, "sm", b"newm");

    let mut add_exec = mk_add("run.sh", sa, nha);
    add_exec.new_mode = Some(MODE_EXEC);
    let req = mk_req("wb_w14w", &root, vec![add_exec, mk_modify("mod.txt", hm, sm, nhm), mk_chmod("ch.sh", hc, MODE_FILE, MODE_EXEC)]);
    let out = plain_writer().apply(&data, &req).unwrap();
    assert!(matches!(out, Outcome::Applied(_)));
    assert_eq!(fs::read(root.join("run.sh")).unwrap(), b"#!/bin/sh\n");
    assert_eq!(fs::read(root.join("mod.txt")).unwrap(), b"newm");
    assert_eq!(fs::read(root.join("ch.sh")).unwrap(), b"echo hi");
    assert!(!fs::metadata(root.join("ch.sh")).unwrap().permissions().readonly());
    let j = journal::read(&data.join("wb_w14w")).unwrap();
    assert_eq!(j.ops[2].status, OpStatus::Done);
}

// L5 rule 4: written and restored files on Windows do not have FILE_ATTRIBUTE_HIDDEN set.
#[cfg(windows)]
#[test]
fn written_files_are_not_hidden() {
    use std::os::windows::fs::MetadataExt;
    const FILE_ATTRIBUTE_HIDDEN: u32 = 0x2;

    let root = test_dir("w15-root");
    let data = test_dir("w15-data");
    let src_dir = test_dir("w15-src");

    let hm = write_file(&root, "m.txt", b"oldm");
    let (sm, nhm) = write_src(&src_dir, "sm", b"newm");
    let (sa, nha) = write_src(&src_dir, "sa", b"newa");
    let req = mk_req("wb_w15_ok", &root, vec![mk_modify("m.txt", hm, sm, nhm), mk_add("a.txt", sa, nha)]);
    assert!(matches!(plain_writer().apply(&data, &req).unwrap(), Outcome::Applied(_)));
    assert_eq!(fs::metadata(root.join("m.txt")).unwrap().file_attributes() & FILE_ATTRIBUTE_HIDDEN, 0);
    assert_eq!(fs::metadata(root.join("a.txt")).unwrap().file_attributes() & FILE_ATTRIBUTE_HIDDEN, 0);

    // Second group: rollback path.
    let h0 = write_file(&root, "r0.txt", b"old0");
    let h1 = write_file(&root, "r1.txt", b"old1");
    let (s0, nh0) = write_src(&src_dir, "sr0", b"new0");
    let (s1, nh1) = write_src(&src_dir, "sr1", b"new1");
    let req2 = mk_req("wb_w15_rb", &root, vec![mk_modify("r0.txt", h0, s0, nh0), mk_modify("r1.txt", h1, s1, nh1)]);
    let hooks = TestHooks {
        before_move_aside: Some(Arc::new(|k, t| {
            if k == 1 {
                fs::write(t, b"user").unwrap();
            }
        })),
        ..Default::default()
    };
    assert!(matches!(writer(hooks).apply(&data, &req2).unwrap(), Outcome::Conflicts(_)));
    assert_eq!(fs::metadata(root.join("r0.txt")).unwrap().file_attributes() & FILE_ATTRIBUTE_HIDDEN, 0);
    assert_eq!(fs::metadata(root.join("r1.txt")).unwrap().file_attributes() & FILE_ATTRIBUTE_HIDDEN, 0);
}

// L5 rule 4: a program writing into the moved-aside file O before verify is caught and preserved.
#[test]
fn a_program_writing_into_the_moved_aside_file_is_caught() {
    let root = test_dir("w15b-root");
    let data = test_dir("w15b-data");
    let src_dir = test_dir("w15b-src");

    let h0 = write_file(&root, "a.txt", b"old0");
    let h1 = write_file(&root, "b.txt", b"old1");
    let (s0, nh0) = write_src(&src_dir, "s0", b"new0");
    let (s1, nh1) = write_src(&src_dir, "s1", b"new1");

    let req = mk_req("wb_w15b", &root, vec![mk_modify("a.txt", h0, s0, nh0), mk_modify("b.txt", h1, s1, nh1)]);
    let hooks = TestHooks {
        before_verify: Some(Arc::new(|k, o| {
            if k == 1 {
                let mut content = fs::read(o).unwrap();
                content.extend_from_slice(b"late");
                fs::write(o, content).unwrap();
            }
        })),
        ..Default::default()
    };
    let out = writer(hooks).apply(&data, &req).unwrap();
    assert_eq!(out, Outcome::Conflicts(vec![Conflict { path: "b.txt".into(), reason: ConflictReason::ChangedBeforeRename }]));
    assert_eq!(fs::read(root.join("a.txt")).unwrap(), b"old0");
    assert_eq!(fs::read(root.join("b.txt")).unwrap(), b"old1late");
    assert_no_tmp(&root);
}

// L5 rule 4: Add uses place_no_clobber and never overwrites a file created in the race window.
#[test]
fn an_add_does_not_overwrite_a_file_created_in_the_window() {
    let root = test_dir("w15c-root");
    let data = test_dir("w15c-data");
    let src_dir = test_dir("w15c-src");

    let (s, nh) = write_src(&src_dir, "s", b"new");
    let req = mk_req("wb_w15c", &root, vec![mk_add("x.txt", s, nh)]);
    let hooks = TestHooks {
        before_place: Some(Arc::new(|_k, t| {
            fs::write(t, b"user").unwrap();
        })),
        ..Default::default()
    };
    let out = writer(hooks).apply(&data, &req).unwrap();
    assert_eq!(out, Outcome::Conflicts(vec![Conflict { path: "x.txt".into(), reason: ConflictReason::ChangedBeforeRename }]));
    assert_eq!(fs::read(root.join("x.txt")).unwrap(), b"user");
    let j = journal::read(&data.join("wb_w15c")).unwrap();
    assert_eq!(j.ops[0].phase, Phase::A4);
    assert_no_tmp(&root);
}

// L5 rule 4: a file created between move-aside and place is kept (M7) and earlier ops roll back.
#[test]
fn a_file_created_between_move_aside_and_place_is_kept() {
    let root = test_dir("w15d-root");
    let data = test_dir("w15d-data");
    let src_dir = test_dir("w15d-src");

    let h0 = write_file(&root, "a.txt", b"old0");
    let h1 = write_file(&root, "b.txt", b"old1");
    let h2 = write_file(&root, "c.txt", b"old2");
    let (s0, nh0) = write_src(&src_dir, "s0", b"new0");
    let (s1, nh1) = write_src(&src_dir, "s1", b"new1");
    let (s2, nh2) = write_src(&src_dir, "s2", b"new2");

    let req =
        mk_req("wb_w15d", &root, vec![mk_modify("a.txt", h0, s0, nh0), mk_modify("b.txt", h1, s1, nh1), mk_modify("c.txt", h2, s2, nh2)]);
    let hooks = TestHooks {
        before_place: Some(Arc::new(|k, t| {
            if k == 1 {
                fs::write(t, b"user").unwrap();
            }
        })),
        ..Default::default()
    };
    let out = writer(hooks).apply(&data, &req).unwrap();
    assert_eq!(out, Outcome::Conflicts(vec![Conflict { path: "b.txt".into(), reason: ConflictReason::ChangedBeforeRename }]));
    assert_eq!(fs::read(root.join("a.txt")).unwrap(), b"old0");
    assert_eq!(fs::read(root.join("b.txt")).unwrap(), b"user");
    assert_eq!(fs::read(root.join("c.txt")).unwrap(), b"old2");
    let j = journal::read(&data.join("wb_w15d")).unwrap();
    assert_eq!(j.ops[1].phase, Phase::M7);
    assert!(j.ops[1].rescued.is_empty());
    assert!(!data.join("wb_w15d/rescued").exists());
    assert_no_tmp(&root);
}

// L5 rule 4: a file created while putting back O in M6 is kept and O is copied to rescued/.
#[test]
fn a_file_created_while_putting_back_a_modify_is_kept() {
    let root = test_dir("w15e-root");
    let data = test_dir("w15e-data");
    let src_dir = test_dir("w15e-src");

    let h0 = write_file(&root, "a.txt", b"old0");
    let h1 = write_file(&root, "b.txt", b"old1");
    let (s0, nh0) = write_src(&src_dir, "s0", b"new0");
    let (s1, nh1) = write_src(&src_dir, "s1", b"new1");

    let req = mk_req("wb_w15e", &root, vec![mk_modify("a.txt", h0, s0, nh0), mk_modify("b.txt", h1, s1, nh1)]);
    let place_hits_k1 = Arc::new(AtomicU32::new(0));
    let place_hits_c = Arc::clone(&place_hits_k1);

    let hooks = TestHooks {
        before_verify: Some(Arc::new(|k, o| {
            if k == 1 {
                let mut content = fs::read(o).unwrap();
                content.extend_from_slice(b"late");
                fs::write(o, content).unwrap();
            }
        })),
        before_place: Some(Arc::new(move |k, t| {
            if k == 1 {
                let n = place_hits_c.fetch_add(1, Ordering::SeqCst);
                if n == 1 {
                    // Second place on k=1 is M6 putting O back into T.
                    fs::write(t, b"user2").unwrap();
                }
            }
        })),
        ..Default::default()
    };

    let out = writer(hooks).apply(&data, &req).unwrap();
    assert!(matches!(out, Outcome::Conflicts(_)));
    assert_eq!(fs::read(root.join("a.txt")).unwrap(), b"old0");
    assert_eq!(fs::read(root.join("b.txt")).unwrap(), b"user2");
    let j = journal::read(&data.join("wb_w15e")).unwrap();
    assert_eq!(j.ops[1].rescued.len(), 1);
    let rescued_bytes = fs::read(data.join("wb_w15e").join(&j.ops[1].rescued[0])).unwrap();
    assert_eq!(rescued_bytes, b"old1late");
    assert_no_tmp(&root);
}

// L5 rule 4: a file created while putting back O in D3 is kept and O is copied to rescued/.
#[test]
fn a_file_created_while_putting_back_a_delete_is_kept() {
    let root = test_dir("w15f-root");
    let data = test_dir("w15f-data");
    let src_dir = test_dir("w15f-src");

    let h0 = write_file(&root, "a.txt", b"old0");
    let h1 = write_file(&root, "d.txt", b"old1");
    let (s0, nh0) = write_src(&src_dir, "s0", b"new0");

    let req = mk_req("wb_w15f", &root, vec![mk_modify("a.txt", h0, s0, nh0), mk_delete("d.txt", h1)]);
    let hooks = TestHooks {
        before_verify: Some(Arc::new(|k, o| {
            if k == 1 {
                let mut content = fs::read(o).unwrap();
                content.extend_from_slice(b"late");
                fs::write(o, content).unwrap();
            }
        })),
        before_place: Some(Arc::new(|k, t| {
            if k == 1 {
                fs::write(t, b"user2").unwrap();
            }
        })),
        ..Default::default()
    };

    let out = writer(hooks).apply(&data, &req).unwrap();
    assert!(matches!(out, Outcome::Conflicts(_)));
    assert_eq!(fs::read(root.join("a.txt")).unwrap(), b"old0");
    assert_eq!(fs::read(root.join("d.txt")).unwrap(), b"user2");
    let j = journal::read(&data.join("wb_w15f")).unwrap();
    assert_eq!(j.ops[1].rescued.len(), 1);
    let rescued_bytes = fs::read(data.join("wb_w15f").join(&j.ops[1].rescued[0])).unwrap();
    assert_eq!(rescued_bytes, b"old1late");
    assert_no_tmp(&root);
}

// L5 rule 4: a file created during rollback restore of an earlier op is kept (Kept).
#[test]
fn a_file_created_during_a_restore_is_kept() {
    let root = test_dir("w15g-root");
    let data = test_dir("w15g-data");
    let src_dir = test_dir("w15g-src");

    let h0 = write_file(&root, "a.txt", b"old0");
    let h1 = write_file(&root, "b.txt", b"old1");
    let (s0, nh0) = write_src(&src_dir, "s0", b"new0");
    let (s1, nh1) = write_src(&src_dir, "s1", b"new1");

    let req = mk_req("wb_w15g", &root, vec![mk_modify("a.txt", h0, s0, nh0), mk_modify("b.txt", h1, s1, nh1)]);
    let place_hits_k0 = Arc::new(AtomicU32::new(0));
    let place_hits_c = Arc::clone(&place_hits_k0);

    let hooks = TestHooks {
        before_move_aside: Some(Arc::new(|k, t| {
            if k == 1 {
                fs::write(t, b"user").unwrap();
            }
        })),
        before_place: Some(Arc::new(move |k, t| {
            if k == 0 {
                let n = place_hits_c.fetch_add(1, Ordering::SeqCst);
                if n == 1 {
                    // Second place on k=0 is during restore (rtmp -> T).
                    fs::write(t, b"user3").unwrap();
                }
            }
        })),
        ..Default::default()
    };

    let out = writer(hooks).apply(&data, &req).unwrap();
    assert!(matches!(out, Outcome::Conflicts(_)));
    assert_eq!(fs::read(root.join("a.txt")).unwrap(), b"user3");
    assert_eq!(fs::read(root.join("b.txt")).unwrap(), b"user");
    let j = journal::read(&data.join("wb_w15g")).unwrap();
    assert_eq!(j.ops[0].status, OpStatus::Kept);
    assert_no_tmp(&root);
}

// L5-R2 ruling 1: when hard links are unsupported, apply refuses before touching any user file.
#[test]
fn without_hard_links_place_falls_back_to_rename_and_says_so() {
    let root = test_dir("w15h-root");
    let data = test_dir("w15h-data");
    let src_dir = test_dir("w15h-src");

    let hm = write_file(&root, "m.txt", b"oldm");
    let (sa, nha) = write_src(&src_dir, "sa", b"newa");
    let (sm, nhm) = write_src(&src_dir, "sm", b"newm");
    let req = mk_req("wb_w15h_1", &root, vec![mk_add("a.txt", sa, nha), mk_modify("m.txt", hm, sm, nhm)]);
    let before = snapshot(&root);

    let hooks = TestHooks { no_hard_links: true, rename: TestRename::Unsupported, ..Default::default() };
    let out = writer(hooks).apply(&data, &req).unwrap();
    assert_eq!(
        out,
        Outcome::Refused(vec![Refusal {
            path: String::new(),
            reason: RefusalReason::HardLinksUnsupported { dir: String::new(), message: HARD_LINKS_UNSUPPORTED_MSG.to_string() },
        }])
    );
    assert_eq!(snapshot(&root), before);
    assert!(!data.join("wb_w15h_1").exists());
    assert_no_tmp(&root);

    // Second round: permission error (not unsupported) on hard_link must roll back as Io error.
    let hm2 = write_file(&root, "m2.txt", b"oldm2");
    let (sa2, nha2) = write_src(&src_dir, "sa2", b"newa2");
    let (sm2, nhm2) = write_src(&src_dir, "sm2", b"newm2");
    let req2 = mk_req("wb_w15h_2", &root, vec![mk_modify("m2.txt", hm2, sm2, nhm2), mk_add("a2.txt", sa2, nha2)]);
    let k1_hits = Arc::new(AtomicU32::new(0));
    let k1_hits_c = Arc::clone(&k1_hits);
    let hooks2 = TestHooks {
        fail_attempt: Some(Arc::new(move |k, _attempt| {
            if k == 1 && k1_hits_c.fetch_add(1, Ordering::SeqCst) == 0 {
                Some(io::Error::new(io::ErrorKind::PermissionDenied, "injected permission error"))
            } else {
                None
            }
        })),
        ..Default::default()
    };
    let err = writer(hooks2).apply(&data, &req2).unwrap_err();
    assert!(matches!(err, WritebackError::Io { .. }));
    assert!(!root.join("a2.txt").exists());
    assert_eq!(fs::read(root.join("m2.txt")).unwrap(), b"oldm2");
    assert_no_tmp(&root);
}
